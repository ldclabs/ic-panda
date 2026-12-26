//! Unified single-approval device enrollment (`dmsg-device-enroll/1`), quota
//! preflight, `@handle` / `AccountId` join-target resolution, and non-intrusive
//! background join polling.

use super::*;
use crate::{
    client::{Slot, WORKSPACE},
    device_meta::{clean_device_label, clean_device_platform},
    hold::Session,
    store::Store,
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

/// Optional classic signature allowing an upgraded client to fall back cleanly
/// when talking to a pre-upgrade `dmsg_user` canister that lacks `EnrollDevice`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LegacyEnrollFallback {
    /// Account version signed in `proof`.
    pub expected_version: u64,
    /// Exact `DeviceInput` signed in `proof`.
    pub device: DeviceInput,
    /// Classic `dmsg/add-device/v1` or `dmsg/add-successor/v1` proof.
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
    pub cosigner: Option<SuccessorKey>,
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

/// Deterministic 8-hex (`XXXX XXXX`) visual comparison code for any legacy request token.
#[must_use]
pub fn token_comparison_code(token: &str) -> String {
    let hash = digest("dmsg/token-comparison/v1", &token.trim());
    let code = hex::encode_upper(&hash.as_slice()[..4]);
    format!("{} {}", &code[..4], &code[4..])
}

pub(crate) type PendingPqProof = Option<(String, Vec<u8>)>;

pub(crate) fn provisional_target_workspace(
    c: &Client,
    account: AccountId,
) -> Result<Option<Workspace>> {
    let slot = Slot::Account(account);
    if c.slot == slot {
        return Ok(None);
    }
    let path = c.slot_dir(&slot).join(WORKSPACE);
    if !path.try_exists().map_err(crate::storage)? {
        return Ok(None);
    }
    let store = Store::read_only(&path)?;
    let meta: Meta = store.meta(META)?.ok_or(Error::IntegrityFailed)?;
    ensure(
        meta.environment == c.workspace.meta.environment,
        Error::IntegrityFailed,
    )?;
    let workspace = Workspace { store, meta };
    Ok(workspace.provisional().then_some(workspace))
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
            cosigner.check(&MemberId::Account(packet.account))?;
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
            ensure(
                legacy.device.device_id == packet.device.device_id
                    && legacy.device.signing_pub == packet.device.signing_pub
                    && legacy.device.hpke_pub == packet.device.hpke_pub,
                Error::IntegrityFailed,
            )?;
            legacy.device.validate()?;
            let legacy_msg = match legacy.predecessor {
                Some(pred) => successor_device_message(
                    packet.home,
                    &packet.account,
                    &legacy.device,
                    legacy.expected_version,
                    packet.request_id,
                    pred,
                ),
                None => digest(
                    "dmsg/add-device/v1",
                    &(
                        packet.home,
                        &packet.account,
                        &legacy.device,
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
        let mut target = provisional_target_workspace(self, account)?;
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
        let legacy_fallback = Some(LegacyEnrollFallback {
            expected_version,
            device: device.clone(),
            proof: Ed25519Signature::new(sign(&signing, legacy_msg.as_slice())),
            predecessor: replaces,
        });
        let hint = self.resolved_local_device_hint();
        let packet = EnrollPacket {
            format: DEVICE_ENROLL.into(),
            home,
            account,
            request_id,
            expires_at,
            device,
            proof,
            pq_kem,
            approval_key,
            cosigner,
            pending_auth,
            replaces,
            label: hint.label,
            platform: hint.platform,
            legacy_fallback,
        };
        let token = packet.encode_token()?;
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

    pub(crate) fn clear_active_join(&self) -> Result<()> {
        self.workspace.delete_private(ACTIVE_JOIN_KEY)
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
    let quota = account_device_quota(&session, home, &account, &security).await;
    let already_active = session
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            let target_ws = provisional_target_workspace(c, account)?;
            let dev_id = target_ws.as_ref().unwrap_or(&c.workspace).meta.device_id;
            Ok(security.active(&dev_id).is_ok())
        })
        .await?;
    if already_active {
        return poll_join_progress(&session, Some(account)).await;
    }

    let now = now_ms();
    let need_binding = found.is_none();
    // Keep visual QRs compact (~520 chars) for instant phone camera scanning unless
    // the target account enforces strict PQ enrollment at admission time.
    let pq_required = security
        .pq
        .as_ref()
        .is_some_and(|p| p.pq_lock || p.offline_recovery_digest.is_some());

    let record = session
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            c.observe(&account, &security)?;
            if found == Some((home, account)) {
                c.located = Some((home, account));
            }
            if let Some(existing) = c.load_active_join()?
                && existing.home == home
                && existing.account == account
                && existing.principal == principal
                && existing.nonce.is_some() == need_binding
                && existing.replaces == replaces
                && existing.expires_at > now.saturating_add(45_000)
            {
                return Ok(existing);
            }
            let nonce = need_binding.then(|| Hash::new(random_id()));
            let pending_auth = nonce.map(|nonce| PendingAuthBinding { principal, nonce });
            let expires_at = now + APPROVAL_MS;
            let (packet, token) = c.create_enroll_packet(
                home,
                account,
                security.snapshot.account_version,
                ControllerRole::Administrator,
                None,
                pq_required,
                None,
                None,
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
                device_id: packet.device.device_id,
                token,
                code,
                expires_at,
            };
            c.save_active_join(&saved)?;
            Ok(saved)
        })
        .await?;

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
    let (
        generation,
        ic,
        login_principal,
        handle_canister,
        pins,
        active_join,
        saved_invite,
        located,
        needs_presence,
    ) = h
        .with(|c| {
            let login = c.session().ok().map(|l| (l.ic.clone(), l.principal));
            if c.workspace.provisional() && c.keys.is_none() {
                c.keys = c.workspace.unlock_provisional().ok();
            }
            let active_join = c.load_active_join().ok().flatten();
            let saved_invite = crate::pairing::saved_invitation_detail(c).ok().flatten();
            let located = c
                .located
                .or_else(|| c.workspace.meta.account.as_ref().map(|a| (a.home, a.id)));
            let needs_presence = c.join_needs_interactive_presence().unwrap_or(true);
            Ok((
                c.session_generation,
                login.as_ref().map(|(ic, _)| ic.clone()),
                login.map(|(_, p)| p),
                c.config.handle,
                c.config.user_homes.clone(),
                active_join,
                saved_invite,
                located,
                needs_presence,
            ))
        })
        .await?;

    let reader = match &ic {
        Some(ic) => ic.clone(),
        None => h.reader().await?,
    };

    let (home, account, mut pending_nonce, legacy_invite_token) = if let Some(inv) = saved_invite {
        (inv.home, inv.account, inv.nonce, inv.legacy_two_step_token)
    } else if let Some(aj) = active_join {
        (aj.home, aj.account, aj.nonce, None)
    } else if let Some((home, account)) = located {
        (home, account, None, None)
    } else if let Some(account) = account_hint {
        let homes = user_homes(&reader, handle_canister, &pins).await?;
        let (home, _) = locate_account_security(&reader, &homes.user_homes, &account).await?;
        (home, account, None, None)
    } else {
        return Err(Error::NotFound);
    };

    if pending_nonce.is_none() {
        pending_nonce = h
            .with(|c| Ok(c.pending_binding_nonce_for(&account)))
            .await?;
    }

    let security = fetch_security(&reader, home, &account).await?;
    let device_id = h
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            let target = provisional_target_workspace(c, account)?;
            Ok(target.as_ref().unwrap_or(&c.workspace).meta.device_id)
        })
        .await?;

    if security.active(&device_id).is_err() {
        if let (Some(inv_token), Some(principal)) = (legacy_invite_token, login_principal) {
            let view =
                crate::pairing::account_invitation(h, &inv_token, Some(&principal.to_text()), true)
                    .await?;
            return Ok(view);
        }
        return Ok(json!({
            "stage": "waiting_approval",
            "account": account.to_string(),
            "device_id": hex::encode(*device_id),
        }));
    }

    if security.snapshot.vault_write_state == VaultWriteState::RekeyRequired {
        return Ok(json!({
            "stage": "waiting_root",
            "account": account.to_string(),
            "device_id": hex::encode(*device_id),
        }));
    }

    if let Some(nonce) = pending_nonce {
        let login_ic = ic.as_ref().ok_or(Error::AuthRequired)?;
        let homes = user_homes(login_ic, handle_canister, &pins).await?;
        let bound = find_account(login_ic, &homes.user_homes).await?;
        if bound != Some((home, account)) {
            match login_ic
                .update::<_, Result<()>>(home, "accept_auth_binding", (&account, nonce))
                .await
            {
                Ok(Ok(())) => {}
                Ok(Err(Error::NotFound)) => {
                    let recheck = find_account(login_ic, &homes.user_homes).await?;
                    ensure(recheck == Some((home, account)), Error::NotFound)?;
                }
                Ok(Err(error)) | Err(error) => return Err(error),
            }
        }
    }

    let target_needs_presence = h
        .with(|c| {
            ensure(c.session_generation == generation, Error::Locked)?;
            c.observe(&account, &security)?;
            if login_principal.is_some() {
                c.located = Some((home, account));
                let _ = c.clear_active_join();
                let _ = crate::pairing::clear_saved_invitation(c);
            }
            if let Some(target_ws) = provisional_target_workspace(c, account)? {
                Ok(!target_ws.meta.bound_declined
                    && c.secure().is_some()
                    && c.presence.as_ref().is_some_and(|key| {
                        key.presence().is_some() || target_ws.meta.anchor.is_some()
                    }))
            } else {
                Ok(needs_presence)
            }
        })
        .await?;

    Ok(json!({
        "stage": "ready_to_unlock",
        "account": account.to_string(),
        "home": home.to_text(),
        "device_id": hex::encode(*device_id),
        "needs_presence": target_needs_presence,
        "auto_unlock": !target_needs_presence,
    }))
}
