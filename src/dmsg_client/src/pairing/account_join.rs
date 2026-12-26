//! A joining login accepts its own binding before signing the device request
//! at the resulting account version. Both replies use the original QR.
use super::*;
use crate::client::{Slot, WORKSPACE};
use crate::codec::digest;
use crate::crypto::sign;
use crate::security::{AUTH_REQUEST, AuthPacket};
use crate::store::Store;
use crate::workspace::{META, Meta, Workspace};
use dmsg_protocol::{DeviceInputExt, verify};
use dmsg_types::{Ed25519Signature, user::DeviceInput};

const DELIVERY: &str = "account-invitation";

#[derive(Serialize, Deserialize)]
struct LoginReply {
    token: String,
    device: DeviceInput,
    proof: Ed25519Signature,
}

impl LoginReply {
    fn message(&self, invite: &Invitation) -> Hash {
        digest(
            "dmsg/invited-login/v1",
            &(invite.invite_id, &self.token, &self.device),
        )
    }
}

pub(super) struct ReviewedLogin {
    token: String,
    pub device: DeviceInput,
    pub(super) principal: Principal,
    expires_at: u64,
    pub code: String,
}

impl ReviewedLogin {
    pub fn view(&self) -> Value {
        json!({"kind":"login_binding","token":self.token,"principal":self.principal.to_text(),
            "device_id":hex::encode(*self.device.device_id),"code":self.code,"expires_at":self.expires_at})
    }
}

pub(super) fn comparison(
    invite: &Invitation,
    principal: Option<Principal>,
    device: &DeviceInput,
) -> String {
    let hash = digest(
        "dmsg/join-comparison/v1",
        &(
            invite.home,
            invite.account,
            invite.invite_id,
            principal,
            device,
        ),
    );
    let code = hex::encode_upper(&hash.as_slice()[..4]);
    format!("{} {}", &code[..4], &code[4..])
}

pub(super) fn inspect_reply(
    c: &Client,
    invite: &Invitation,
    encoded: &str,
    now: u64,
) -> Result<ReviewedLogin> {
    let reply: LoginReply = decode(&unb64(encoded)?, 3072)?;
    let binding = c.inspect_binding_at(&reply.token, now)?;
    reply.device.validate()?;
    verify(
        &reply.device.signing_pub,
        reply.message(invite).as_slice(),
        reply.proof.as_slice(),
    )?;
    let code = comparison(invite, Some(binding.principal), &reply.device);
    Ok(ReviewedLogin {
        token: reply.token,
        device: reply.device,
        principal: binding.principal,
        expires_at: invite.expires_at.min(binding.expires_at),
        code,
    })
}

// Retain the exact ciphertext across retries. Each relay mailbox accepts only
// one distinct submission. The record moves with the login workspace at binding.
#[derive(Clone, Serialize, Deserialize)]
struct Delivery {
    invitation: String,
    principal: Principal,
    nonce: Option<Hash>,
    version: u64,
    #[serde(with = "serde_bytes")]
    sealed: Vec<u8>,
    code: String,
    sent: bool,
    #[serde(default)]
    single_enroll: bool,
}

/// Summary of an active saved invitation for background progress polling.
pub struct SavedInvitationDetail {
    pub(crate) home: Principal,
    pub(crate) account: AccountId,
    pub(crate) nonce: Option<Hash>,
    pub(crate) legacy_two_step_token: Option<String>,
}

impl Delivery {
    fn load(c: &Client) -> Result<Option<Self>> {
        c.workspace.private(c.keys()?, DELIVERY)
    }

    fn save(&self, c: &Client) -> Result<()> {
        c.workspace.put_private(c.keys()?, DELIVERY, self)
    }

    fn stage(&self) -> &'static str {
        if self.single_enroll {
            "waiting_device"
        } else if self.nonce.is_some() {
            "waiting_login"
        } else {
            "waiting_device"
        }
    }
}

fn provisional_target(c: &Client, account: AccountId) -> Result<Option<Workspace>> {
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

/// The unexpired invitation this login already agreed to continue.
/// # Errors
/// Returns a storage error if the encrypted workspace cannot be read.
pub fn saved_invitation(c: &Client) -> Result<Option<String>> {
    let (Ok(session), Ok(_)) = (c.session(), c.keys()) else {
        return Ok(None);
    };
    let Some(saved) = Delivery::load(c)? else {
        return Ok(None);
    };
    if Invitation::parse(&saved.invitation, now_ms()).is_err() || c.workspace.bound()? {
        c.workspace.delete_private(DELIVERY)?;
        return Ok(None);
    }
    Ok((saved.principal == session.principal).then_some(saved.invitation))
}

/// Inspect saved invitation metadata for non-intrusive background polling.
pub fn saved_invitation_detail(c: &Client) -> Result<Option<SavedInvitationDetail>> {
    let (Ok(session), Ok(_)) = (c.session(), c.keys()) else {
        return Ok(None);
    };
    let Some(saved) = Delivery::load(c)? else {
        return Ok(None);
    };
    if saved.principal != session.principal || c.workspace.bound()? {
        return Ok(None);
    }
    let Ok(invite) = Invitation::parse(&saved.invitation, now_ms()) else {
        c.workspace.delete_private(DELIVERY)?;
        return Ok(None);
    };
    Ok(Some(SavedInvitationDetail {
        home: invite.home,
        account: invite.account,
        nonce: saved.nonce,
        legacy_two_step_token: (!saved.single_enroll && saved.nonce.is_some())
            .then_some(saved.invitation),
    }))
}

/// Remove a completed saved invitation record.
pub fn clear_saved_invitation(c: &Client) -> Result<()> {
    c.workspace.delete_private(DELIVERY)
}

/// Preview the destination, or continue under the login explicitly confirmed by
/// the person. A preview never grants consent. Repeated continuations reuse the
/// exact reply and may only select the account belonging to the confirmed login.
/// # Errors
/// Rejects expired invitations, session changes, unknown homes and bad proofs.
pub async fn account_invitation<H: Hold>(
    h: &H,
    token: &str,
    consent: Option<&str>,
    bind_login: bool,
) -> Result<Value> {
    const ROLE: ControllerRole = ControllerRole::Administrator;
    let invite = Invitation::parse(token, now_ms())?;
    let mut view = json!({"account":invite.account.to_string(),"expires_at":invite.expires_at,"stage":"sign_in"});
    let (signed_in, renewable) = h
        .with(|c| {
            ensure(
                c.config.relay.trim_end_matches('/') == invite.relay,
                Error::IntegrityFailed,
            )?;
            Ok((c.session().is_ok(), !c.offline_mode() && c.renewable()))
        })
        .await?;
    if renewable {
        match h.ensure_login().await {
            Ok(()) => {}
            Err(Error::AuthRequired) if consent.is_none() => return Ok(view),
            Err(error) => return Err(error),
        }
    } else if !signed_in {
        ensure(consent.is_none(), Error::AuthRequired)?;
        return Ok(view);
    }
    let (generation, ic, principal, handle, pins, saved) = h
        .with(|c| {
            let login = c.session()?;
            ensure(
                consent.is_none_or(|s| s == login.principal.to_text()),
                Error::AuthRequired,
            )?;
            let saved = if c.keys().is_ok() {
                Delivery::load(c)?
                    .filter(|d| d.invitation == token && d.principal == login.principal)
            } else {
                None
            };
            Ok((
                c.session_generation,
                login.ic.clone(),
                login.principal,
                c.config.handle,
                c.config.user_homes.clone(),
                saved,
            ))
        })
        .await?;
    view["principal"] = json!(principal.to_text());
    let homes = account::user_homes(&ic, handle, &pins).await?;
    ensure(
        homes.user_homes.contains(&invite.home),
        Error::IntegrityFailed,
    )?;
    let check_login = |c: &Client| {
        ensure(
            c.session_generation == generation
                && c.session()?.principal == principal
                && c.config.handle == handle
                && c.config.user_homes == pins
                && c.config.relay.trim_end_matches('/') == invite.relay,
            Error::Locked,
        )?;
        invite.check(now_ms())
    };
    let found = account::find_account(&ic, &homes.user_homes).await?;
    if let Some((home, account)) = found
        && (home, account) != (invite.home, invite.account)
    {
        h.with(|c| check_login(c)).await?;
        view["stage"] = json!("other_account");
        view["current_account"] = json!(account.to_string());
        return Ok(view);
    }
    let security = account::fetch_security(&ic, invite.home, &invite.account).await?;
    let mut device = h
        .with(|c| {
            check_login(c)?;
            let target = provisional_target(c, invite.account)?;
            Ok(target.as_ref().unwrap_or(&c.workspace).device_input(ROLE))
        })
        .await?;
    let version = security.snapshot.account_version;
    let mut binding = found.is_none();
    if let Some(replaces) = invite.replaces {
        view["replaces"] = json!(hex::encode(*replaces));
    }

    if invite.single_enroll {
        view["single_enroll"] = json!(true);
        view["device_id"] = json!(hex::encode(*device.device_id));
        if let Some(existing) = saved.as_ref().filter(|d| d.single_enroll) {
            view["code"] = json!(existing.code);
        }
        if security.active(&device.device_id).is_ok() {
            if security.snapshot.vault_write_state
                == dmsg_types::user::VaultWriteState::RekeyRequired
            {
                view["stage"] = json!("waiting_root");
                return Ok(view);
            }
            if binding {
                let nonce = saved
                    .as_ref()
                    .and_then(|d| d.nonce)
                    .ok_or(Error::AuthRequired)?;
                match ic
                    .update::<_, Result<()>>(
                        invite.home,
                        "accept_auth_binding",
                        (&invite.account, nonce),
                    )
                    .await
                {
                    Ok(Ok(())) => {}
                    Ok(Err(Error::NotFound)) => {
                        let recheck = account::find_account(&ic, &homes.user_homes).await?;
                        ensure(
                            recheck == Some((invite.home, invite.account)),
                            Error::NotFound,
                        )?;
                    }
                    Ok(Err(error)) | Err(error) => return Err(error),
                }
            }
            let needs_presence = h
                .with(|c| {
                    check_login(c)?;
                    c.observe(&invite.account, &security)?;
                    c.located = Some((invite.home, invite.account));
                    let _ = c.workspace.delete_private(DELIVERY);
                    if let Some(target_ws) = provisional_target(c, invite.account)? {
                        Ok(!target_ws.meta.bound_declined
                            && c.secure().is_some()
                            && c.presence.as_ref().is_some_and(|key| {
                                key.presence().is_some() || target_ws.meta.anchor.is_some()
                            }))
                    } else {
                        c.join_needs_interactive_presence()
                    }
                })
                .await?;
            view["stage"] = json!("authorized");
            view["needs_presence"] = json!(needs_presence);
            return Ok(view);
        }
        let sent_existing = saved.as_ref().filter(|d| d.single_enroll && d.sent);
        if consent.is_none() || (binding && sent_existing.is_none() && !bind_login) {
            view["stage"] = json!(if let Some(existing) = sent_existing {
                existing.stage()
            } else if binding {
                "bind_login"
            } else {
                "device"
            });
            return Ok(view);
        }
        let session = Session::new(h).await?;
        let reply = if let Some(existing) = saved.as_ref().filter(|d| d.single_enroll) {
            existing.clone()
        } else {
            session
                .with(|c| {
                    check_login(c)?;
                    if c.workspace.provisional() && c.keys.is_none() {
                        c.keys = Some(c.workspace.unlock_provisional()?);
                    }
                    if let Some(existing) = Delivery::load(c)?
                        && existing.invitation == token
                        && existing.principal == principal
                        && existing.single_enroll
                    {
                        return Ok(existing);
                    }
                    let nonce = binding.then(|| Hash::new(random_id()));
                    let pending_auth = nonce
                        .map(|nonce| dmsg_types::user::PendingAuthBinding { principal, nonce });
                    let (packet, enroll_token) = c.create_enroll_packet(
                        invite.home,
                        invite.account,
                        version,
                        ROLE,
                        None,
                        true,
                        None,
                        None,
                        pending_auth,
                        invite.replaces,
                        invite.expires_at,
                    )?;
                    let code = packet.comparison_code();
                    let iv: [u8; 12] = random_id()[..12].try_into().unwrap();
                    let draft = Delivery {
                        invitation: token.into(),
                        principal,
                        nonce,
                        version,
                        sealed: invite.seal(&enroll_token, &iv)?,
                        code,
                        sent: false,
                        single_enroll: true,
                    };
                    draft.save(c)?;
                    Ok(draft)
                })
                .await?
        };
        view["code"] = json!(reply.code);
        view["stage"] = json!(reply.stage());
        if !reply.sent {
            submit(&session, &invite, &reply.sealed).await?;
            session
                .with(|c| {
                    if let Some(mut current) = Delivery::load(c)?
                        && current.sealed == reply.sealed
                    {
                        current.sent = true;
                        current.save(c)?;
                    }
                    Ok(())
                })
                .await?;
        }
        return Ok(view);
    }

    let mailbox = if binding {
        let Some(slot) = invite.binding_slot() else {
            view["stage"] = json!("linked_login_required");
            return Ok(view);
        };
        slot
    } else {
        invite.clone()
    };

    view["device_id"] = json!(hex::encode(*device.device_id));
    let linked = binding || saved.as_ref().is_some_and(|d| d.nonce.is_some());
    let mut code = saved
        .as_ref()
        .map(|s| s.code.clone())
        .unwrap_or_else(|| comparison(&invite, linked.then_some(principal), &device));
    if invite.binding.is_some() {
        view["code"] = json!(code);
    }
    let previous = saved.as_ref().filter(|d| d.nonce.is_some() == binding);
    if consent.is_none() || (binding && previous.is_none() && !bind_login) {
        view["stage"] = json!(if let Some(reply) = previous.filter(|reply| reply.sent) {
            reply.stage()
        } else if binding {
            "bind_login"
        } else if security.active(&device.device_id).is_ok() {
            "authorized"
        } else if linked {
            "waiting_login"
        } else {
            "device"
        });
        return Ok(view);
    }
    if !binding {
        // A new account on this installation inherits the provisional device.
        // An existing workspace uses its own keys and may already be authorized.
        let (actual, ready) = h
            .with(|c| {
                check_login(c)?;
                c.select(Slot::Account(invite.account))?;
                c.located = found;
                if c.workspace.provisional() && c.keys.is_none() {
                    c.keys = Some(c.workspace.unlock_provisional()?);
                }
                let actual = c.workspace.device_input(ROLE);
                let ready = security.active(&actual.device_id).is_ok();
                if !ready && let Some(binding_reply) = saved.as_ref().filter(|d| d.nonce.is_some())
                {
                    ensure(
                        binding_reply.code == comparison(&invite, Some(principal), &actual),
                        Error::VersionConflict,
                    )?;
                    // Keep consent available across retries after selecting an existing workspace.
                    if Delivery::load(c)?.is_none_or(|current| {
                        current.invitation != token || current.principal != principal
                    }) {
                        binding_reply.save(c)?;
                    }
                }
                Ok((actual, ready))
            })
            .await?;
        if ready {
            view["device_id"] = json!(hex::encode(*actual.device_id));
            view["stage"] = json!("authorized");
            return Ok(view);
        }
        if actual != device {
            device = actual;
            code = comparison(&invite, linked.then_some(principal), &device);
            view["device_id"] = json!(hex::encode(*device.device_id));
        }
    }
    let session = Session::new(h).await?;
    session.with(|c| check_login(c)).await?;
    let reply = if let Some(reply) = previous {
        reply.clone()
    } else {
        let (plaintext, nonce) = if binding {
            let nonce = Hash::new(random_id());
            let packet = AuthPacket {
                format: AUTH_REQUEST.into(),
                home: invite.home,
                account: invite.account,
                principal,
                nonce,
                expires_at: invite.expires_at,
            };
            let mut reply = LoginReply {
                token: b64(&canonical(&packet)),
                device,
                proof: Ed25519Signature::new([0; 64]),
            };
            reply.proof = session
                .with(|c| {
                    let target = provisional_target(c, invite.account)?;
                    let workspace = target.as_ref().unwrap_or(&c.workspace);
                    ensure(
                        workspace.device_input(ROLE) == reply.device,
                        Error::VersionConflict,
                    )?;
                    let keys = target
                        .as_ref()
                        .map(Workspace::unlock_provisional)
                        .transpose()?;
                    Ok(Ed25519Signature::new(sign(
                        &keys.as_ref().unwrap_or(c.keys()?).signing,
                        reply.message(&invite).as_slice(),
                    )))
                })
                .await?;
            (b64(&canonical(&reply)), Some(nonce))
        } else {
            let request = account::pair_request(&session, ROLE).await?;
            ensure(
                (request.home, request.account) == (invite.home, invite.account),
                Error::IntegrityFailed,
            )?;
            (request.token, None)
        };
        let iv: [u8; 12] = random_id()[..12].try_into().unwrap();
        let draft = Delivery {
            invitation: token.into(),
            principal,
            nonce,
            version,
            sealed: mailbox.seal(&plaintext, &iv)?,
            code,
            sent: false,
            single_enroll: false,
        };
        session
            .with(|c| {
                // Two callbacks starting the same phase must submit identical bytes.
                if let Some(existing) = Delivery::load(c)?
                    && existing.invitation == token
                    && existing.principal == principal
                    && existing.nonce.is_some() == binding
                {
                    return Ok(existing);
                }
                draft.save(c)?;
                Ok(draft)
            })
            .await?
    };
    if invite.binding.is_some() {
        view["code"] = json!(reply.code);
    }
    view["stage"] = json!(reply.stage());
    if !reply.sent {
        submit(&session, &mailbox, &reply.sealed).await?;
        session
            .with(|c| {
                if let Some(mut current) = Delivery::load(c)?
                    && current.sealed == reply.sealed
                {
                    current.sent = true;
                    current.save(c)?;
                }
                Ok(())
            })
            .await?;
    } else if let Some(nonce) = reply.nonce
        && version > reply.version
    {
        session.with(|c| check_login(c)).await?;
        let accepted: Result<Result<()>> = ic
            .update(invite.home, "accept_auth_binding", (&invite.account, nonce))
            .await;
        match accepted {
            Ok(Ok(())) | Ok(Err(Error::NotFound)) => {
                // Immediately check if the login is now bound and advance to
                // the device request in the same call without losing a poll cycle.
                if let Ok(Some((found_home, found_acc))) =
                    account::find_account(&ic, &homes.user_homes).await
                    && (found_home, found_acc) == (invite.home, invite.account)
                {
                    binding = false;
                    let _ = binding;
                    let (actual, ready) = session
                        .with(|c| {
                            check_login(c)?;
                            c.select(Slot::Account(invite.account))?;
                            c.located = Some((invite.home, invite.account));
                            if c.workspace.provisional() && c.keys.is_none() {
                                c.keys = Some(c.workspace.unlock_provisional()?);
                            }
                            let actual = c.workspace.device_input(ROLE);
                            let ready = security.active(&actual.device_id).is_ok();
                            if !ready
                                && Delivery::load(c)?.is_none_or(|current| {
                                    current.invitation != token || current.principal != principal
                                })
                            {
                                reply.save(c)?;
                            }
                            Ok((actual, ready))
                        })
                        .await?;
                    if ready {
                        view["device_id"] = json!(hex::encode(*actual.device_id));
                        view["stage"] = json!("authorized");
                        return Ok(view);
                    }
                    let request = account::pair_request(&session, ROLE).await?;
                    if (request.home, request.account) == (invite.home, invite.account) {
                        let iv: [u8; 12] = random_id()[..12].try_into().unwrap();
                        let next_draft = Delivery {
                            invitation: token.into(),
                            principal,
                            nonce: None,
                            version,
                            sealed: invite.seal(&request.token, &iv)?,
                            code: reply.code.clone(),
                            sent: false,
                            single_enroll: false,
                        };
                        let saved_next = session
                            .with(|c| {
                                next_draft.save(c)?;
                                Ok(next_draft)
                            })
                            .await?;
                        submit(&session, &invite, &saved_next.sealed).await?;
                        session
                            .with(|c| {
                                if let Some(mut current) = Delivery::load(c)?
                                    && current.sealed == saved_next.sealed
                                {
                                    current.sent = true;
                                    current.save(c)?;
                                }
                                Ok(())
                            })
                            .await?;
                        view["stage"] = json!("waiting_device");
                    }
                }
            }
            // An unrelated version bump before BindAuth triggers inspect_message
            // rejection at the IC HTTP boundary; ignore until BindAuth is live.
            Err(Error::Unavailable(_)) => {}
            Ok(Err(error)) | Err(error) => return Err(error),
        }
        session.with(|c| check_login(c)).await?;
    }
    Ok(view)
}
