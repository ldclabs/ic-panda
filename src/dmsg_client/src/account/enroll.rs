//! Unified single-approval device enrollment (`dmsg-device-enroll/1`), quota
//! preflight, `@handle` / `AccountId` join-target resolution, and non-intrusive
//! background join polling.

use super::*;
use crate::{
    client::{Slot, WORKSPACE},
    device_meta::{clean_device_label, clean_device_platform},
    hold::Session,
    store::Store,
    succession::Side,
    wallet::rotate::Successor as SuccessorKey,
    workspace::{META, Meta, Workspace},
};
use dmsg_protocol::{
    DeviceInputExt, approval_key_id, approval_key_message, device_enroll_message, normalize_handle,
    successor_device_message, verify_p256,
};
use dmsg_types::{
    billing::PlanId,
    user::{ApprovalKeyInput, Capability, DeviceInput, PendingAuthBinding, VaultWriteState},
    wallet::MemberId,
};
use serde_json::{Value as Json, json};

/// Wire format identifier for unified single-approval device enrollment packets.
pub const DEVICE_ENROLL: &str = "dmsg-device-enroll/1";

/// Maximum encoded base64url / CBOR byte size of an [`EnrollPacket`].
pub const MAX_ENROLL_TOKEN: usize = 8192;

const ACTIVE_JOIN_KEY: &str = "active-join";
const QUOTA_QUERY_TIMEOUT: Duration = Duration::from_secs(3);

/// Maximum base64url characters that fit a Version-40-L 8-bit QR code.
const QR_MAX_TEXT_LEN: usize = 2953;

/// Compact wire encoding of a P-256 raw wallet cosigner key inside an
/// [`EnrollPacket`], omitting fixed `Account` member and empty WebAuthn fields
/// so a full PQ + approval-key + cosigner request fits a single QR code.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollCosigner {
    /// SEC1 compressed P-256 public key (33 bytes).
    #[serde(rename = "k")]
    pub public_key: serde_bytes::ByteBuf,
    /// Whether backed by a non-exportable platform keystore.
    #[serde(rename = "h")]
    pub hardware: bool,
    /// Local display label.
    #[serde(rename = "l")]
    pub label: String,
    /// Raw 64-byte P-256 ECDSA possession signature over `possession_digest`.
    #[serde(rename = "s")]
    pub signature: dmsg_types::P256Signature,
}

impl EnrollCosigner {
    /// Compress a validated [`SuccessorKey`] for `account`.
    pub fn from_successor(account: AccountId, successor: &SuccessorKey) -> Result<Self> {
        use dmsg_types::wallet::{CosignerEnvelope, CosignerKind};
        ensure(
            successor.input.member == MemberId::Account(account)
                && successor.input.kind == CosignerKind::P256
                && successor.input.envelope == CosignerEnvelope::Raw
                && successor.possession.authenticator_data.is_none()
                && successor.possession.client_data_json.is_none(),
            Error::UnsupportedProtocol,
        )?;
        let sig: [u8; 64] = successor
            .possession
            .signature
            .as_slice()
            .try_into()
            .map_err(|_| Error::IntegrityFailed)?;
        Ok(Self {
            public_key: successor.input.public_key.clone(),
            hardware: successor.input.hardware,
            label: successor.input.label.clone(),
            signature: dmsg_types::P256Signature::new(sig),
        })
    }

    /// Expand back into a full wallet [`SuccessorKey`] for `account`.
    #[must_use]
    pub fn to_successor(&self, account: AccountId) -> SuccessorKey {
        use dmsg_types::wallet::{CosignerEnvelope, CosignerInput, CosignerKind, CosignerSig};
        SuccessorKey {
            input: CosignerInput {
                member: MemberId::Account(account),
                kind: CosignerKind::P256,
                public_key: self.public_key.clone(),
                envelope: CosignerEnvelope::Raw,
                hardware: self.hardware,
                label: self.label.clone(),
            },
            possession: CosignerSig {
                cosigner: 0,
                digest_index: 0,
                signature: serde_bytes::ByteBuf::from(self.signature.as_slice().to_vec()),
                authenticator_data: None,
                client_data_json: None,
            },
        }
    }
}

/// Optional classic signature allowing an upgraded client to fall back cleanly
/// when talking to a pre-upgrade `dmsg_user` canister that lacks `EnrollDevice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyEnrollFallback {
    /// Account version signed in `proof`.
    pub expected_version: u64,
    /// Classic `dmsg/add-device/v1` or `dmsg/add-successor/v1` proof of the
    /// packet's `device`.
    pub proof: Ed25519Signature,
    /// Optional predecessor bound by `dmsg/add-successor/v1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub predecessor: Option<Hash>,
}

/// Self-contained enrollment proposal produced by a joining or replacement device.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EnrollPacket {
    /// Always [`DEVICE_ENROLL`].
    pub format: String,
    /// Authoritative user home canister.
    pub home: Principal,
    /// Target dMsg account ID.
    pub account: AccountId,
    /// Replay-protected operation request ID.
    pub request_id: Hash,
    /// Exclusive request deadline in Unix milliseconds.
    pub expires_at: u64,
    /// Joining device's keys and default proposed role/capabilities.
    pub device: DeviceInput,
    /// Version- and role-independent Ed25519 proof over [`device_enroll_message`].
    pub proof: Ed25519Signature,
    /// Optional X-Wing KEM public key and Ed25519 possession proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pq_kem: Option<PairingPqKem>,
    /// Optional P-256 hardware approval key and possession proof.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub approval_key: Option<ApprovalKeyInput>,
    /// Optional multisig wallet cosigner key for planned device succession.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cosigner: Option<EnrollCosigner>,
    /// Optional login Principal + challenge to bind in the same approval.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_auth: Option<PendingAuthBinding>,
    /// Optional active device proposed for replacement.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaces: Option<Hash>,
    /// Optional proposed human-readable device name (off-chain only; synced E2EE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional proposed platform summary (off-chain only; synced E2EE).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Optional classic fallback proof for unupgraded `dmsg_user` homes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub legacy_fallback: Option<LegacyEnrollFallback>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct ActiveJoinRecord {
    pub(crate) home: Principal,
    pub(crate) account: AccountId,
    pub(crate) handle: Option<String>,
    pub(crate) principal: Principal,
    pub(crate) nonce: Option<Hash>,
    pub(crate) replaces: Option<Hash>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) approval_key: Option<ApprovalKeyInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) cosigner: Option<SuccessorKey>,
    pub(crate) device_id: Hash,
    pub(crate) token: String,
    pub(crate) code: String,
    pub(crate) expires_at: u64,
}

/// Deterministic 8-hex (`XXXX XXXX`) visual comparison code for an [`EnrollPacket`].
#[must_use]
pub fn enroll_comparison_code(
    home: Principal,
    account: &AccountId,
    request_id: Hash,
    device_id: Hash,
    principal: Option<Principal>,
) -> String {
    let hash = digest(
        "dmsg/device-enroll-comparison/v1",
        &(home, account, request_id, device_id, principal),
    );
    let code = hex::encode_upper(&hash.as_slice()[..4]);
    format!("{} {}", &code[..4], &code[4..])
}

pub(crate) type PendingPqProof = Option<(String, Vec<u8>)>;

/// This device's workspace of `account`, while another one is selected.
fn account_workspace_with(
    c: &Client,
    account: AccountId,
    writable: bool,
) -> Result<Option<Workspace>> {
    let slot = Slot::Account(account);
    if c.slot == slot {
        return Ok(None);
    }
    let path = c.slot_dir(&slot).join(WORKSPACE);
    if !path.try_exists().map_err(crate::storage)? {
        return Ok(None);
    }
    let store = if writable {
        Store::open(&path)?
    } else {
        Store::read_only(&path)?
    };
    let meta: Meta = store.meta(META)?.ok_or(Error::IntegrityFailed)?;
    ensure(
        meta.environment == c.workspace.meta.environment,
        Error::IntegrityFailed,
    )?;
    Ok(Some(Workspace { store, meta }))
}

/// The workspace an earlier login left waiting to join `account`. Its device
/// joins, not the one of the login's own workspace.
pub(crate) fn waiting_workspace(c: &Client, account: AccountId) -> Result<Option<Workspace>> {
    Ok(account_workspace_with(c, account, false)?.filter(Workspace::provisional))
}

/// Writable handle to [`waiting_workspace`] when enrolling keys into it.
pub(crate) fn waiting_workspace_mut(c: &Client, account: AccountId) -> Result<Option<Workspace>> {
    Ok(account_workspace_with(c, account, true)?.filter(Workspace::provisional))
}

/// Whether this installation already is a device of the account through another
/// login. Joining again with this one would enroll a second device for it,
/// unless its own request was approved and only has to settle.
pub(crate) fn joined_here(c: &Client, security: &Security) -> Result<bool> {
    let account = security.snapshot.account_id;
    let Some(workspace) = account_workspace_with(c, account, false)? else {
        return Ok(false);
    };
    Ok(!workspace.provisional()
        || security.active(&workspace.meta.device_id).is_ok()
            && c.pending_binding_nonce(&account)?.is_none())
}

/// Whether `home` takes `AccountCommand::EnrollDevice`, read once per session.
/// Homes released before it add the device and bind its login one by one.
///
/// # Errors
/// Returns `Error::Unavailable` when the home's interface cannot be read.
pub(crate) async fn enrolls_devices<H: Hold>(h: &H, home: Principal) -> Result<bool> {
    let known = h.with(|c| Ok(c.enroll_homes.get(&home).copied())).await?;
    if let Some(known) = known {
        return Ok(known);
    }
    let takes = h.reader().await?.declares(home, "EnrollDevice").await?;
    h.with(|c| {
        c.enroll_homes.insert(home, takes);
        Ok(takes)
    })
    .await
}

impl EnrollPacket {
    /// Visual 8-hex comparison code (`XXXX XXXX`) shown on both devices.
    #[must_use]
    pub fn comparison_code(&self) -> String {
        enroll_comparison_code(
            self.home,
            &self.account,
            self.request_id,
            self.device.device_id,
            self.pending_auth.as_ref().map(|a| a.principal),
        )
    }

    /// Encode this packet as a canonical base64url token.
    pub fn encode_token(&self) -> Result<String> {
        let encoded = b64(&canonical(self));
        ensure(encoded.len() <= MAX_ENROLL_TOKEN, Error::QuotaExceeded)?;
        Ok(encoded)
    }

    pub(crate) fn decode_checked(
        token: &str,
        expected_home: Principal,
        expected_account: &AccountId,
        now: Option<u64>,
    ) -> Result<(Self, PendingPqProof)> {
        ensure(token.len() <= MAX_ENROLL_TOKEN, Error::QuotaExceeded)?;
        let packet: Self = decode(&unb64(token)?, MAX_ENROLL_TOKEN)?;
        ensure(
            packet.format == DEVICE_ENROLL
                && packet.home == expected_home
                && packet.account == *expected_account,
            Error::IntegrityFailed,
        )?;
        if let Some(now) = now {
            ensure(
                packet.expires_at > now && packet.expires_at <= now + 300_000,
                Error::Expired,
            )?;
        }
        packet.device.validate()?;
        let _ = clean_device_label(packet.label.as_deref())?;
        let _ = clean_device_platform(packet.platform.as_deref())?;
        let pq_kem = verify_pairing_pq_kem(
            packet.home,
            &packet.account,
            &packet.device,
            packet.pq_kem.as_ref(),
        )?;
        let pq_digest = pq_kem
            .as_ref()
            .map(|(suite, key)| pq_kem_key_digest(suite, key));
        let hw_id = match &packet.approval_key {
            Some(key) => {
                let id = approval_key_id(&key.public_key)?;
                verify_p256(
                    &key.public_key,
                    approval_key_message(
                        packet.home,
                        &packet.account,
                        packet.device.device_id,
                        &key.public_key,
                    )
                    .as_slice(),
                    &key.proof,
                )?;
                Some(id)
            }
            None => None,
        };
        if let Some(cosigner) = &packet.cosigner {
            cosigner
                .to_successor(packet.account)
                .check(&MemberId::Account(packet.account))?;
        }
        if let Some(auth) = &packet.pending_auth {
            dmsg_protocol::authenticated(auth.principal)?;
            dmsg_protocol::nonzero(auth.nonce.as_slice())?;
        }
        let msg = device_enroll_message(
            packet.home,
            &packet.account,
            packet.device.device_id,
            packet.device.signing_pub,
            packet.device.hpke_pub,
            pq_digest,
            hw_id,
            packet.pending_auth.as_ref(),
            packet.request_id,
        );
        verify(
            &packet.device.signing_pub,
            msg.as_slice(),
            packet.proof.as_slice(),
        )?;
        if let Some(legacy) = &packet.legacy_fallback {
            let legacy_msg = match legacy.predecessor {
                Some(pred) => successor_device_message(
                    packet.home,
                    &packet.account,
                    &packet.device,
                    legacy.expected_version,
                    packet.request_id,
                    pred,
                ),
                None => digest(
                    "dmsg/add-device/v1",
                    &(
                        packet.home,
                        &packet.account,
                        &packet.device,
                        legacy.expected_version,
                        packet.request_id,
                    ),
                ),
            };
            verify(
                &packet.device.signing_pub,
                legacy_msg.as_slice(),
                legacy.proof.as_slice(),
            )?;
        }
        Ok((packet, pq_kem))
    }
}

impl Client {
    /// Construct and sign an [`EnrollPacket`] using either a provisional target
    /// workspace for `account` or the currently open provisional workspace.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn create_enroll_packet(
        &mut self,
        home: Principal,
        account: AccountId,
        expected_version: u64,
        role: ControllerRole,
        capabilities: Option<Vec<Capability>>,
        include_pq_kem: bool,
        approval_key: Option<ApprovalKeyInput>,
        cosigner: Option<SuccessorKey>,
        pending_auth: Option<PendingAuthBinding>,
        replaces: Option<Hash>,
        expires_at: u64,
    ) -> Result<(EnrollPacket, String)> {
        let mut target = waiting_workspace_mut(self, account)?;
        let mut temp_keys = target
            .as_ref()
            .map(Workspace::unlock_provisional)
            .transpose()?;
        let pq_pub = if include_pq_kem {
            match (&mut target, &mut temp_keys) {
                (Some(ws), Some(keys)) => Some(ws.ensure_pq_key(keys)?),
                _ => Some(self.ensure_local_pq_key()?),
            }
        } else {
            None
        };
        let workspace = target.as_ref().unwrap_or(&self.workspace);
        let signing = zeroize::Zeroizing::new(match &temp_keys {
            Some(keys) => *keys.signing,
            None => *self.keys()?.signing,
        });
        let mut device = workspace.device_input(role);
        if let Some(mut caps) = capabilities {
            caps.retain(Capability::is_grantable);
            device.capabilities = caps;
        }
        device.validate()?;

        let request_id = Hash::new(random_id());
        let (pq_kem, pq_digest) = match pq_pub {
            Some(pub_bytes) => {
                let proof = Ed25519Signature::new(sign(
                    &signing,
                    pairing_pq_kem_message(
                        home,
                        &account,
                        device.device_id,
                        XWING_SUITE,
                        &pub_bytes,
                    )
                    .as_slice(),
                ));
                let digest = pq_kem_key_digest(XWING_SUITE, &pub_bytes);
                (
                    Some(PairingPqKem {
                        suite: XWING_SUITE.into(),
                        public_key: pub_bytes.to_vec(),
                        proof,
                    }),
                    Some(digest),
                )
            }
            None => (None, None),
        };
        let hw_id = approval_key
            .as_ref()
            .map(|k| approval_key_id(&k.public_key))
            .transpose()?;
        let pop_msg = device_enroll_message(
            home,
            &account,
            device.device_id,
            device.signing_pub,
            device.hpke_pub,
            pq_digest,
            hw_id,
            pending_auth.as_ref(),
            request_id,
        );
        let proof = Ed25519Signature::new(sign(&signing, pop_msg.as_slice()));
        let legacy_fallback = (approval_key.is_none() && cosigner.is_none()).then(|| {
            let legacy_msg = match replaces {
                Some(pred) => successor_device_message(
                    home,
                    &account,
                    &device,
                    expected_version,
                    request_id,
                    pred,
                ),
                None => digest(
                    "dmsg/add-device/v1",
                    &(home, &account, &device, expected_version, request_id),
                ),
            };
            LegacyEnrollFallback {
                expected_version,
                proof: Ed25519Signature::new(sign(&signing, legacy_msg.as_slice())),
                predecessor: replaces,
            }
        });
        let compact_cosigner = cosigner
            .as_ref()
            .map(|c| EnrollCosigner::from_successor(account, c))
            .transpose()?;
        let hint = self.local_device_hint();
        let mut packet = EnrollPacket {
            format: DEVICE_ENROLL.into(),
            home,
            account,
            request_id,
            expires_at,
            device,
            proof,
            pq_kem,
            approval_key,
            cosigner: compact_cosigner,
            pending_auth,
            replaces,
            label: hint.label,
            platform: hint.platform,
            legacy_fallback,
        };
        let mut token = packet.encode_token()?;
        // Optional display hints never push a valid packet past QR capacity.
        if token.len() > QR_MAX_TEXT_LEN && packet.platform.is_some() {
            packet.platform = None;
            token = packet.encode_token()?;
        }
        if token.len() > QR_MAX_TEXT_LEN && packet.label.is_some() {
            packet.label = None;
            token = packet.encode_token()?;
        }
        Ok((packet, token))
    }

    pub(crate) fn inspect_enroll_at(&self, token: &str, now: u64) -> Result<PairingRequest> {
        let account = self.account()?;
        let (packet, pq_kem) =
            EnrollPacket::decode_checked(token, account.home, &account.id, Some(now))?;
        Ok(PairingRequest::from_enroll(packet, pq_kem))
    }

    pub(crate) fn extract_enroll_packet(&self, token: &str) -> Result<Option<EnrollPacket>> {
        let account = self.account()?;
        let Ok(raw) = unb64(token) else {
            return Ok(None);
        };
        if raw.len() > MAX_ENROLL_TOKEN {
            return Ok(None);
        }
        #[derive(Deserialize)]
        struct Header {
            format: String,
        }
        let Ok(header) = cbor2::from_slice::<Header>(&raw) else {
            return Ok(None);
        };
        if header.format != DEVICE_ENROLL {
            return Ok(None);
        }
        let (packet, _) = EnrollPacket::decode_checked(token, account.home, &account.id, None)?;
        Ok(Some(packet))
    }

    pub(crate) fn load_active_join(&self) -> Result<Option<ActiveJoinRecord>> {
        let Ok(keys) = self.keys() else {
            return Ok(None);
        };
        self.workspace.private(keys, ACTIVE_JOIN_KEY)
    }

    pub(crate) fn save_active_join(&self, record: &ActiveJoinRecord) -> Result<()> {
        self.workspace
            .put_private(self.keys()?, ACTIVE_JOIN_KEY, record)
    }

    /// Drain any pending join records on the currently selected workspace and
    /// create this device's `Side::Successor` handover task when the replaced
    /// device approved its own replacement.
    pub(crate) fn settle_joined_handover(
        &self,
        security: &Security,
        extra_tokens: impl IntoIterator<Item = String>,
    ) -> Result<()> {
        let account = security.snapshot.account_id;
        let local = [
            crate::pairing::sent_enrollment(self, &account)?,
            self.load_active_join()?
                .filter(|join| join.account == account)
                .map(|join| join.token),
        ];
        crate::pairing::clear_saved_invitation(self)?;
        self.workspace.delete_private(ACTIVE_JOIN_KEY)?;
        self.forget_binding_nonce(&account)?;
        for token in extra_tokens.into_iter().chain(local.into_iter().flatten()) {
            if self.continue_handover(security, &token)? {
                break;
            }
        }
        Ok(())
    }

    /// Continue in the workspace of the account that approved this device: the
    /// login's own workspace moves there, unless one already waits. Returns
    /// whether unlocking it asks for presence.
    fn enter_joined(&mut self, security: &Security) -> Result<bool> {
        let account = security.snapshot.account_id;
        let requests: Vec<String> = [
            crate::pairing::sent_enrollment(self, &account)?,
            self.load_active_join()?
                .filter(|join| join.account == account)
                .map(|join| join.token),
        ]
        .into_iter()
        .flatten()
        .collect();
        crate::pairing::clear_saved_invitation(self)?;
        self.workspace.delete_private(ACTIVE_JOIN_KEY)?;
        self.forget_binding_nonce(&account)?;
        self.select(Slot::Account(account))?;
        if self.workspace.provisional() && self.keys.is_none() {
            self.keys = Some(self.workspace.unlock_provisional()?);
        }
        self.located = Some((security.snapshot.home_user, account));
        self.observe(&account, security)?;
        self.settle_joined_handover(security, requests)?;
        self.join_needs_interactive_presence()
    }

    /// A device that approved its own replacement only starts the handover.
    /// This device finishes it, and revokes the other one. Returns whether
    /// that device approved `token` so.
    fn continue_handover(&self, security: &Security, token: &str) -> Result<bool> {
        let snapshot = &security.snapshot;
        let (packet, _) =
            EnrollPacket::decode_checked(token, snapshot.home_user, &snapshot.account_id, None)?;
        let sponsor = security
            .device(&packet.device.device_id)
            .and_then(|device| device.added_by);
        match packet.replaces {
            Some(old) if sponsor == Some(old) && security.active(&old).is_ok() => {
                self.ensure_enroll_succession_task(Side::Successor, &packet, token, old)?;
                Ok(true)
            }
            _ => Ok(false),
        }
    }
}

/// Compute active device quota and replaceable active devices for `(home, account)`.
/// Degrades gracefully if the commerce canister is unreachable (e.g. local mocks).
pub async fn account_device_quota<H: Hold>(
    h: &H,
    home: Principal,
    account: &AccountId,
    security: &Security,
) -> Json {
    let active_devices: Vec<_> = security
        .devices
        .iter()
        .filter(|(_, d)| d.revoked_at.is_none())
        .collect();
    let active_count = active_devices.len();
    let root_admin_count = active_devices
        .iter()
        .filter(|(_, d)| {
            d.input.role == ControllerRole::Administrator
                && d.input.capabilities.contains(&Capability::RootManage)
                && d.input.capabilities.contains(&Capability::VaultUnlock)
        })
        .count();
    let (own_id, meta_map) = h
        .with(|c| Ok((c.workspace.meta.device_id, c.device_meta_map())))
        .await
        .unwrap_or_else(|_| (Hash::new([0; 32]), BTreeMap::new()));

    let plan: Option<PlanId> = match h.reader().await {
        Ok(ic) => tokio::time::timeout(
            QUOTA_QUERY_TIMEOUT,
            crate::commerce::certified_account_plan(&ic, home, account),
        )
        .await
        .ok()
        .and_then(Result::ok),
        Err(_) => None,
    };
    let device_limit = plan.as_ref().map(PlanId::device_limit);
    let quota_full = device_limit.is_some_and(|limit| active_count >= limit);

    let mut replaceable: Vec<_> = active_devices
        .into_iter()
        .map(|(id, d)| {
            let current = *id == own_id;
            let meta = meta_map.get(id);
            let is_root_admin = d.input.role == ControllerRole::Administrator
                && d.input.capabilities.contains(&Capability::RootManage)
                && d.input.capabilities.contains(&Capability::VaultUnlock);
            (
                current,
                d.added_at,
                json!({
                    "device_id": hex::encode(**id),
                    "role": format!("{:?}", d.input.role),
                    "capabilities": d.input.capabilities.iter().map(|c| format!("{c:?}")).collect::<Vec<_>>(),
                    "added_at": d.added_at,
                    "current": current,
                    "label": meta.and_then(|m| m.label.clone()),
                    "platform": meta.and_then(|m| m.platform.clone()),
                    "is_last_admin": is_root_admin && root_admin_count <= 1,
                }),
            )
        })
        .collect();
    // Prefer other devices before the currently held device, oldest first.
    replaceable.sort_by_key(|(current, added_at, _)| (*current, *added_at));

    json!({
        "plan": plan.map(|p| format!("{p:?}")),
        "device_count": active_count,
        "device_limit": device_limit,
        "quota_full": quota_full,
        "replaceable_devices": replaceable.into_iter().map(|(_, _, v)| v).collect::<Vec<_>>(),
    })
}

/// Compute active device quota and replaceable active devices for the unlocked workspace.
pub async fn current_account_device_quota<H: Hold>(h: &H) -> Result<Json> {
    let h = crate::hold::Unlocked::new(h).await?;
    let security = super::refreshed_security(&h).await?;
    Ok(account_device_quota(
        &h,
        security.snapshot.home_user,
        &security.snapshot.account_id,
        &security,
    )
    .await)
}

async fn locate_account_security(
    ic: &Ic,
    homes: &[Principal],
    account: &AccountId,
) -> Result<(Principal, Security)> {
    let checks = futures_util::future::join_all(homes.iter().map(|home| async move {
        match fetch_security(ic, *home, account).await {
            Ok(sec) => Some(Ok((*home, sec))),
            Err(Error::NotFound) => None,
            Err(err) => Some(Err(err)),
        }
    }))
    .await;
    let mut first_err = None;
    for item in checks.into_iter().flatten() {
        match item {
            Ok(found) => return Ok(found),
            Err(err) => {
                if first_err.is_none() {
                    first_err = Some(err);
                }
            }
        }
    }
    Err(first_err.unwrap_or(Error::NotFound))
}

async fn resolve_target_inner<H: Hold>(
    h: &H,
    query: Option<&str>,
) -> Result<(
    Principal,
    AccountId,
    Security,
    Option<String>,
    Vec<Principal>,
)> {
    let ic = h.reader().await?;
    let (handle_canister, pins, located) = h
        .with(|c| {
            let existing = c
                .located
                .or_else(|| c.workspace.meta.account.as_ref().map(|a| (a.home, a.id)));
            Ok((c.config.handle, c.config.user_homes.clone(), existing))
        })
        .await?;
    let homes = user_homes(&ic, handle_canister, &pins).await?;
    let trimmed = query.map(str::trim).filter(|s| !s.is_empty());
    let Some(raw) = trimmed else {
        let (home, account) =
            located.ok_or_else(|| Error::InvalidInput("account ID or @handle required".into()))?;
        let security = fetch_security(&ic, home, &account).await?;
        return Ok((home, account, security, None, homes.user_homes));
    };
    if !raw.starts_with('@')
        && let Ok(account_id) = raw.parse::<AccountId>()
    {
        let (home, security) = locate_account_security(&ic, &homes.user_homes, &account_id).await?;
        return Ok((home, account_id, security, None, homes.user_homes));
    }
    let canonical_handle = normalize_handle(raw.trim_start_matches('@'))?;
    let mut records = crate::handle::certified_records(
        &ic,
        handle_canister,
        std::slice::from_ref(&canonical_handle),
    )
    .await?;
    let record = records.pop().flatten().ok_or(Error::NotFound)?;
    let visible = record.display_handle.unwrap_or(record.handle);
    let (home, security) =
        locate_account_security(&ic, &homes.user_homes, &record.owner_account).await?;
    Ok((
        home,
        record.owner_account,
        security,
        Some(visible),
        homes.user_homes,
    ))
}

/// Resolve a 20-character `AccountId` or `@handle` (or the current login's
/// located account when `query` is omitted) and return certified quota and
/// replaceable active devices. Works with or without a bound login.
pub async fn resolve_join_target<H: Hold>(h: &H, query: Option<&str>) -> Result<Json> {
    let (home, account, security, handle, _) = resolve_target_inner(h, query).await?;
    let quota = account_device_quota(h, home, &account, &security).await;
    Ok(json!({
        "account": account.to_string(),
        "home": home.to_text(),
        "handle": handle,
        "device_count": quota["device_count"],
        "device_limit": quota["device_limit"],
        "plan": quota["plan"],
        "quota_full": quota["quota_full"],
        "replaceable_devices": quota["replaceable_devices"],
    }))
}

async fn account_has_wallets<H: Hold>(h: &H, account: AccountId) -> bool {
    let Ok(Some(hub)) = h.with(|c| Ok(c.config.wallet.hub)).await else {
        return false;
    };
    let Ok(ic) = h.reader().await else {
        return false;
    };
    tokio::time::timeout(
        QUOTA_QUERY_TIMEOUT,
        ic.query::<_, Vec<dmsg_types::wallet::WalletRecord>>(
            hub,
            "list_wallets_of",
            (MemberId::Account(account),),
        ),
    )
    .await
    .ok()
    .and_then(Result::ok)
    .is_some_and(|records| !records.is_empty())
}

/// Prepare optional hardware approval and wallet cosigner keys when an enrollment
/// request proposes replacing an administrator device capable of self-handover.
pub(crate) async fn prepare_handover_keys_for_enroll<H: Hold>(
    h: &H,
    home: Principal,
    account: AccountId,
    security: &Security,
    replaces: Option<Hash>,
    need_approval_key: bool,
    reused: Option<(Option<ApprovalKeyInput>, Option<SuccessorKey>)>,
) -> Result<(Option<ApprovalKeyInput>, Option<SuccessorKey>)> {
    let is_admin_replacement = replaces
        .and_then(|target| security.active(&target).ok())
        .is_some_and(|dev| {
            dev.input.role == ControllerRole::Administrator
                && dev.input.capabilities.contains(&Capability::RootManage)
        });
    if !is_admin_replacement {
        return Ok((None, None));
    }
    let (cached_approval, cached_cosigner) = reused.unwrap_or((None, None));
    let approval_key = match cached_approval {
        Some(existing) => Some(existing),
        None if need_approval_key => {
            crate::approval_key::successor_key_for_enroll(
                h,
                home,
                account,
                &security.snapshot.issuer,
            )
            .await?
        }
        None => None,
    };
    let cosigner = match cached_cosigner {
        Some(existing) => Some(existing),
        None if account_has_wallets(h, account).await => {
            crate::wallet::rotate::successor_for_enroll(h, account).await?
        }
        None => None,
    };
    Ok((approval_key, cosigner))
}

/// Generate (or reuse an unexpired) single-approval active join QR/token for
/// `target` (`@handle`, 20-character `AccountId`, or omitted when the signed-in
/// Passkey already belongs to the target account), optionally proposing to
/// replace `replaces`.
pub async fn active_join_request<H: Hold>(
    h: &H,
    target: Option<&str>,
    replaces: Option<Hash>,
) -> Result<Json> {
    h.ensure_login().await?;
    let session = Session::new(h).await?;
    let (home, account, security, handle, all_homes) =
        resolve_target_inner(&session, target).await?;
    let (ic, principal, generation) = session
        .with(|c| {
            ensure(c.workspace.provisional(), Error::Forbidden)?;
            if c.keys.is_none() {
                c.keys = Some(c.workspace.unlock_provisional()?);
            }
            let login = c.session()?;
            Ok((login.ic.clone(), login.principal, c.session_generation))
        })
        .await?;
    let found = find_account(&ic, &all_homes).await?;
    if let Some((found_home, found_account)) = found
        && (found_home, found_account) != (home, account)
    {
        return Ok(json!({
            "stage": "other_account",
            "account": account.to_string(),
            "current_account": found_account.to_string(),
            "principal": principal.to_text(),
            "handle": handle,
        }));
    }
    if let Some(target_replace) = replaces {
        security.active(&target_replace)?;
    }
    let need_binding = found.is_none();
    let (joined_here, already_active, target_device_id) = session
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            let target = waiting_workspace(c, account)?;
            let device_id = target.as_ref().unwrap_or(&c.workspace).meta.device_id;
            Ok((
                need_binding && joined_here(c, &security)?,
                security.active(&device_id).is_ok(),
                device_id,
            ))
        })
        .await?;
    if joined_here {
        return Ok(json!({
            "stage": "linked_login_required",
            "account": account.to_string(),
            "principal": principal.to_text(),
            "handle": handle,
        }));
    }
    if already_active {
        return poll_join_progress(&session, Some(account)).await;
    }
    let quota = account_device_quota(&session, home, &account, &security).await;

    let now = now_ms();
    let (cached_unexpired, reused_keys) = session
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            c.observe(&account, &security)?;
            if found == Some((home, account)) {
                c.located = Some((home, account));
            }
            let Some(existing) = c.load_active_join()? else {
                return Ok((None, None));
            };
            if existing.home == home
                && existing.account == account
                && existing.principal == principal
                && existing.nonce.is_some() == need_binding
                && existing.replaces == replaces
                && existing.expires_at > now.saturating_add(45_000)
            {
                return Ok((Some(existing), None));
            }
            let reused = (existing.home == home
                && existing.account == account
                && existing.device_id == target_device_id
                && existing.replaces == replaces)
                .then_some((existing.approval_key, existing.cosigner));
            Ok((None, reused))
        })
        .await?;
    let record = if let Some(existing) = cached_unexpired {
        existing
    } else {
        let need_approval_key = if !need_binding && replaces.is_some() {
            matches!(
                ic.query::<_, Result<dmsg_types::user::AccountInfo>>(home, "get_account", (&account,))
                    .await,
                Ok(Ok(info)) if !info.hardware_policy.is_empty()
            )
        } else {
            false
        };
        let (approval_key, cosigner) = prepare_handover_keys_for_enroll(
            &session,
            home,
            account,
            &security,
            replaces,
            need_approval_key,
            reused_keys,
        )
        .await?;
        let now = now_ms();
        session
            .with(|c| {
                ensure(c.session_generation == generation, Error::Locked)?;
                let nonce = need_binding
                    .then(|| c.binding_nonce(home, &account))
                    .transpose()?;
                let pending_auth = nonce.map(|nonce| PendingAuthBinding { principal, nonce });
                let expires_at = now + APPROVAL_MS;
                let (packet, token) = c.create_enroll_packet(
                    home,
                    account,
                    security.snapshot.account_version,
                    ControllerRole::Administrator,
                    None,
                    // An account that keeps PQ keys only opens its root to devices with one.
                    security.pq.is_some(),
                    approval_key.clone(),
                    cosigner.clone(),
                    pending_auth,
                    replaces,
                    expires_at,
                )?;
                let code = packet.comparison_code();
                let saved = ActiveJoinRecord {
                    home,
                    account,
                    handle: handle.clone(),
                    principal,
                    nonce,
                    replaces,
                    approval_key,
                    cosigner,
                    device_id: packet.device.device_id,
                    token,
                    code,
                    expires_at,
                };
                c.save_active_join(&saved)?;
                Ok(saved)
            })
            .await?
    };

    Ok(json!({
        "stage": "waiting_approval",
        "token": record.token,
        "code": record.code,
        "device_id": hex::encode(*record.device_id),
        "account": record.account.to_string(),
        "home": record.home.to_text(),
        "handle": record.handle,
        "principal": record.principal.to_text(),
        "replaces": record.replaces.map(|r| hex::encode(*r)),
        "expires_at": record.expires_at,
        "quota": quota,
    }))
}

/// Poll whether a pending active-join or invitation enrollment has been approved
/// and its content root is ready, automatically accepting any queued login
/// binding without triggering an unprompted OS biometric dialog in the background.
pub async fn poll_join_progress<H: Hold>(h: &H, account_hint: Option<AccountId>) -> Result<Json> {
    let (generation, login, handle_canister, pins, active_join, saved_invite, located) = h
        .with(|c| {
            if c.workspace.provisional() && c.keys.is_none() {
                c.keys = c.workspace.unlock_provisional().ok();
            }
            Ok((
                c.session_generation,
                c.session().ok().map(|l| (l.ic.clone(), l.principal)),
                c.config.handle,
                c.config.user_homes.clone(),
                c.load_active_join().ok().flatten(),
                crate::pairing::saved_invitation_detail(c).ok().flatten(),
                c.located
                    .or_else(|| c.workspace.meta.account.as_ref().map(|a| (a.home, a.id))),
            ))
        })
        .await?;
    let reader = match &login {
        Some((ic, _)) => ic.clone(),
        None => h.reader().await?,
    };

    // A request for another account may still be kept here.
    let polled = |account: &AccountId| account_hint.is_none_or(|hint| hint == *account);
    let (home, account, legacy_invite_token) =
        if let Some(invite) = saved_invite.filter(|invite| polled(&invite.account)) {
            (invite.home, invite.account, invite.legacy_two_step_token)
        } else if let Some(join) = active_join.filter(|join| polled(&join.account)) {
            (join.home, join.account, None)
        } else if let Some((home, account)) = located.filter(|(_, account)| polled(account)) {
            (home, account, None)
        } else if let Some(account) = account_hint {
            let homes = user_homes(&reader, handle_canister, &pins).await?;
            let (home, _) = locate_account_security(&reader, &homes.user_homes, &account).await?;
            (home, account, None)
        } else {
            return Err(Error::NotFound);
        };

    let security = fetch_security(&reader, home, &account).await?;
    let device_id = h
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            let waiting = waiting_workspace(c, account)?;
            Ok(waiting.as_ref().unwrap_or(&c.workspace).meta.device_id)
        })
        .await?;
    let mut view = json!({
        "stage": "waiting_approval",
        "account": account.to_string(),
        "device_id": hex::encode(*device_id),
    });
    if security.active(&device_id).is_err() {
        if let (Some(token), Some((_, principal))) = (legacy_invite_token, login) {
            return crate::pairing::account_invitation(h, &token, Some(&principal.to_text()), true)
                .await;
        }
        return Ok(view);
    }
    let Some(needs_presence) = settle_join(h, generation, &security).await? else {
        view["stage"] = json!("waiting_root");
        return Ok(view);
    };
    view["stage"] = json!("ready_to_unlock");
    view["home"] = json!(home.to_text());
    view["needs_presence"] = json!(needs_presence);
    view["auto_unlock"] = json!(!needs_presence);
    Ok(view)
}

/// Finish a join an administrator approved: once the content root is ready for
/// this device, bind the login that asked, then continue in the account's
/// workspace. Returns whether unlocking it asks for presence, or `None` while
/// the root is not ready.
pub(crate) async fn settle_join<H: Hold>(
    h: &H,
    generation: u64,
    security: &Security,
) -> Result<Option<bool>> {
    if security.snapshot.vault_write_state == VaultWriteState::RekeyRequired {
        return Ok(None);
    }
    let (home, account) = (security.snapshot.home_user, security.snapshot.account_id);
    let (login, nonce, handle_canister, pins) = h
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            Ok((
                c.session().ok().map(|l| l.ic.clone()),
                c.pending_binding_nonce(&account)?,
                c.config.handle,
                c.config.user_homes.clone(),
            ))
        })
        .await?;
    if let Some(nonce) = nonce {
        let ic = login.ok_or(Error::AuthRequired)?;
        let homes = user_homes(&ic, handle_canister, &pins).await?.user_homes;
        if find_account(&ic, &homes).await? != Some((home, account)) {
            let accepted: Result<()> = ic
                .update(home, "accept_auth_binding", (&account, nonce))
                .await?;
            match accepted {
                // A repeated acceptance finds nothing pending: the login is bound already.
                Err(Error::NotFound) => ensure(
                    find_account(&ic, &homes).await? == Some((home, account)),
                    Error::NotFound,
                )?,
                accepted => accepted?,
            }
        }
    }
    h.with(|c| {
        ensure(c.session_generation == generation, Error::Locked)?;
        if c.session().is_ok() {
            c.enter_joined(security)
        } else {
            c.observe(&account, security)?;
            c.join_needs_interactive_presence()
        }
    })
    .await
    .map(Some)
}
