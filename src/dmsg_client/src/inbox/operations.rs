//! Inbox network operations take the client only for local steps. The
//! unlocked account is bound once; locking stops later signing and writes.

use super::*;
use crate::account::Security;
use crate::client::peers_security;

pub(super) use crate::hold::Unlocked;

/// A journaled command: reuse its request ID and ciphertext after a lost
/// response. Callers serialize mutations of the same order/policy.
pub(super) async fn post<H: Hold>(
    h: &H,
    key: &str,
    path: &str,
    action: &str,
    payload: Json,
    repeat: bool,
) -> Result<Json> {
    if let Some(result) = h
        .with(|c| {
            if let Some(job) = c.inbox_job::<Operation>(key)? {
                if repeat && job.result.is_some() {
                    return Ok(None);
                }
                ensure(
                    job.payload == payload && job.path == path,
                    Error::IdempotencyConflict,
                )?;
                return Ok(job.result);
            }
            Ok(None)
        })
        .await?
    {
        return Ok(result);
    }
    let (relay, (mut job, request)) = h
        .signed(|c| {
            let state = c.fresh_state().ok_or(Error::PolicyStale)?;
            let now = now_ms();
            if action == POLICY {
                ensure(
                    payload["root_generation"].as_u64() == Some(writable_root(c, state)?),
                    Error::RekeyRequired,
                )?;
            }
            let previous = c
                .inbox_job::<Operation>(key)?
                .filter(|j| !repeat || j.result.is_none());
            if let Some(j) = &previous {
                ensure(
                    j.payload == payload && j.path == path,
                    Error::IdempotencyConflict,
                )?;
            }
            let job = match previous {
                Some(job) if job.deadline > now + 5_000 => job,
                previous => {
                    let signer = c.signer(state)?;
                    let request_id = previous.map_or_else(random_hex, |j| j.request_id);
                    let deadline = signer.deadline(now)?;
                    let job = Operation {
                        action: action.into(),
                        path: path.into(),
                        payload: payload.clone(),
                        cose: sign_command(&signer, action, &payload, &request_id, deadline),
                        request_id,
                        deadline,
                        result: None,
                    };
                    c.save_inbox_job(key, &job)?;
                    job
                }
            };
            let request = c.cloud.prepare_signed(
                &c.signer(state)?,
                &job.path,
                &job.cose,
                &job.request_id,
                job.deadline,
                now,
            )?;
            Ok((job, request))
        })
        .await?;
    let result = relay.send(request).await?;
    job.result = Some(result.clone());
    h.with(|c| c.save_inbox_job(key, &job)).await?;
    Ok(result)
}

/// Query an order and verify it against the locally sealed outgoing letter.
/// # Errors
/// As [`Client::inbox_order`].
pub async fn order<H: Hold>(h: &H, recipient: &AccountId, order: &str) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let value = h
        .get(&format!("/v1/inboxes/{recipient}/orders/{order}"))
        .await?;
    h.with(|c| {
        if let Some(prior) = c.inbox_job::<Outgoing>(&format!("outgoing:{order}"))? {
            ensure(
                value["order_id"] == order
                    && value["recipient"] == prior.recipient.as_str()
                    && value["ciphertext"] == prior.payload.contact.ciphertext.as_str()
                    && value["sender"] == c.account()?.id.to_string().as_str(),
                Error::IntegrityFailed,
            )?;
        }
        Ok(value)
    })
    .await
}

/// Mark a letter without waiting under the client. An ACK updates the
/// cached flags immediately; the next incremental page confirms them.
/// # Errors
/// As [`Client::inbox_mark`].
pub async fn mark<H: Hold>(h: &H, order: &str, read: bool, archived: bool) -> Result<Json> {
    // Preserve the existing desktop/CLI contract. Native mailbox organization
    // uses mark_contact with an explicit, separate reopening choice.
    mark_contact(h, order, read, archived, archived).await
}

/// Reopening direct contact is an explicit choice, separate from organizing mail.
pub async fn mark_contact<H: Hold>(
    h: &H,
    order: &str,
    read: bool,
    archived: bool,
    reopen_contact: bool,
) -> Result<Json> {
    ensure_valid(crate::channel_log::is_hash(order), "order")?;
    let h = Unlocked::new(h).await?;
    let _turn = mark_turn(&h, order).await?;
    mark_contact_bound(&h, order, read, archived, reopen_contact).await
}

pub(crate) async fn mark_turn<H: Hold>(
    h: &Unlocked<'_, H>,
    order: &str,
) -> Result<tokio::sync::OwnedMutexGuard<()>> {
    let lock = h
        .with(|c| {
            c.legacy_mark_turns
                .retain(|_, lock| std::sync::Arc::strong_count(lock) > 1);
            Ok(c.legacy_mark_turns
                .entry(order.to_owned())
                .or_default()
                .clone())
        })
        .await?;
    Ok(lock.lock_owned().await)
}

// The caller holds the legacy mark turn from the flag lookup through acknowledgement.
pub(crate) async fn mark_contact_bound<H: Hold>(
    h: &Unlocked<'_, H>,
    order: &str,
    read: bool,
    archived: bool,
    reopen_contact: bool,
) -> Result<Json> {
    let me = h.account;
    let result = post(
        h,
        &format!("mark:{order}:{read}:{archived}:{reopen_contact}"),
        &format!("/v1/inboxes/{me}/mark"),
        "dmsg/inbox/mark/v1",
        json!({"order_id":order,"read":read,"archived":archived,"reopen_contact":reopen_contact}),
        true,
    )
    .await?;
    h.with(|c| {
        ensure(
            result["order_id"] == order && result["read"] == read && result["archived"] == archived,
            Error::IntegrityFailed,
        )?;
        let name = format!("{LETTER}{order}");
        if let Some(mut letter) = c.workspace.private::<Letter>(c.keys()?, &name)? {
            letter.read = read;
            letter.archived = archived;
            let now = now_ms();
            c.workspace
                .store
                .atomic(|_| c.save_letters(&[letter], now))?;
        }
        Ok(())
    })
    .await?;
    Ok(result)
}

async fn recipient_policy<H: Hold>(h: &H, recipient: &AccountId) -> Result<Json> {
    let relay = h.with(|c| Ok(c.relay())).await?;
    let path = format!("/public/inboxes/{recipient}/policy");
    // Independent reads: recipient evidence and the public contact policy.
    let accounts = [*recipient];
    let (mut peers, policy) =
        futures_util::try_join!(peers_security(h, &accounts), relay.public(&path))?;
    let security = peers.pop().map(|(_, s)| s).ok_or(Error::NotFound)?;
    let policy = policy.ok_or(Error::NotFound)?;
    verify_recipient_policy(&security, &policy)?;
    Ok(policy)
}

fn verify_recipient_policy(security: &Security, policy: &Json) -> Result<()> {
    let cose = policy["key_descriptor"]["cose_sign1"]
        .as_str()
        .ok_or(Error::IntegrityFailed)?;
    let command = crate::cloud::SignedCommand::parse(cose)?;
    ensure(
        command.issuer == security.snapshot.issuer,
        Error::IntegrityFailed,
    )?;
    let device = security
        .device(&command.kid)
        .ok_or(Error::IntegrityFailed)?;
    let body =
        command.verify::<KeyDescriptor>(&device.input.signing_pub, Some("dmsg/inbox/key/v1"))?;
    let descriptor = body.payload;
    ensure(
        device.revoked_at.is_none()
            && body.security_epoch == security.snapshot.security_epoch
            && policy["security_epoch"].as_u64() == Some(security.snapshot.security_epoch)
            && policy["root_generation"].as_u64()
                == Some(security.snapshot.content_root_generation)
            && security.snapshot.vault_write_state == dmsg_types::user::VaultWriteState::Ready,
        Error::RekeyRequired,
    )?;
    ensure(
        policy["inbox_hpke_pub"] == descriptor.inbox_hpke_pub.as_str()
            && policy["inbox_key_version"].as_u64() == Some(descriptor.inbox_key_version)
            && policy["root_generation"].as_u64() == Some(descriptor.root_generation),
        Error::IntegrityFailed,
    )?;
    match (policy.get("inbox_pq_pub"), policy.get("pq_key_descriptor")) {
        (Some(Json::String(actual_pq)), Some(pq_ref)) => {
            let pq_cose = pq_ref["cose_sign1"]
                .as_str()
                .ok_or(Error::IntegrityFailed)?;
            let pq_cmd = crate::cloud::SignedCommand::parse(pq_cose)?;
            ensure(
                pq_cmd.issuer == security.snapshot.issuer,
                Error::IntegrityFailed,
            )?;
            let pq_device = security.device(&pq_cmd.kid).ok_or(Error::IntegrityFailed)?;
            let pq_body =
                pq_cmd.verify::<PqKeyDescriptor>(&pq_device.input.signing_pub, Some(PQ_KEY))?;
            ensure(
                pq_device.revoked_at.is_none()
                    && pq_body.security_epoch == security.snapshot.security_epoch,
                Error::RekeyRequired,
            )?;
            let pq_descriptor = pq_body.payload;
            ensure(
                pq_descriptor.inbox_key_version == descriptor.inbox_key_version
                    && pq_descriptor.root_generation == descriptor.root_generation
                    && pq_descriptor.inbox_pq_pub == actual_pq.as_str(),
                Error::IntegrityFailed,
            )?;
            let raw = unb64(actual_pq)?;
            xwing_validate_public(&raw)?;
        }
        (None | Some(Json::Null), None | Some(Json::Null)) => {}
        _ => return Err(Error::IntegrityFailed),
    }
    Ok(())
}

/// Seal and submit a letter, reusing the same journal after a lost reply.
/// # Errors
/// As [`Client::inbox_send`].
pub async fn send<H: Hold>(
    h: &H,
    recipient: &AccountId,
    text: &str,
    id: Option<&str>,
    invitation: Option<&str>,
) -> Result<Json> {
    let id = id.map_or_else(random_hex, str::to_string);
    ensure_valid(crate::channel_log::is_hash(&id), "order")?;
    ensure_valid(!text.is_empty() && text.len() <= MAX_LETTER, "text")?;
    ensure_valid(
        invitation.is_none_or(crate::channel_log::is_hash),
        "invitation",
    )?;
    let h = Unlocked::new(h).await?;
    let key = format!("outgoing:{id}");
    let text_digest = hex::encode(*sha256(text.as_bytes()));
    let path = format!("/v1/inboxes/{recipient}/contacts");
    let prior = h.with(|c| c.inbox_job::<Outgoing>(&key)).await?;
    if let Some(prior) = prior {
        ensure(
            prior.recipient == recipient.to_string()
                && prior.text_digest == text_digest
                && prior.payload.contact.invitation.as_deref() == invitation,
            Error::IdempotencyConflict,
        )?;
        return match order(&h, recipient, &id).await {
            Err(Error::NotFound) => {
                // An old signed POST may include a payer. Retry its ciphertext
                // and order ID with a free command in a separate journal entry.
                let journal = if prior.payload.payer.is_some() {
                    format!("contact:{id}:free")
                } else {
                    format!("contact:{id}")
                };
                post(
                    &h,
                    &journal,
                    &path,
                    CONTACT,
                    serde_json::to_value(&prior.payload.contact).expect("json"),
                    false,
                )
                .await
            }
            other => other,
        };
    }
    let policy = recipient_policy(&h, recipient).await?;
    let payload = h
        .with(|c| {
            let version = policy["inbox_key_version"]
                .as_u64()
                .ok_or(Error::IntegrityFailed)?;
            let public: [u8; 32] =
                hex::decode(policy["inbox_hpke_pub"].as_str().unwrap_or_default())
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or(Error::IntegrityFailed)?;
            let me = c.account()?.id.to_string();
            let recipient = recipient.to_string();
            let ciphertext = if let Some(pq_b64) = policy["inbox_pq_pub"].as_str() {
                let pq_pub = unb64(pq_b64)?;
                b64(&seal_letter_pq(
                    &pq_pub, text, &me, &recipient, &id, version,
                )?)
            } else {
                let sealed = hpke_seal(
                    &public,
                    &canonical(&LetterBody { text: text.into() }),
                    &letter_context(&me, &recipient, &id, version),
                )?;
                b64(&canonical(&sealed))
            };
            let payload = ContactPayload {
                recipient: recipient.clone(),
                order_id: id.clone(),
                inbox_key_version: version,
                ciphertext,
                invitation: invitation.map(str::to_string),
            };
            c.save_inbox_job(
                &key,
                &Outgoing {
                    recipient,
                    text_digest,
                    payload: StoredContact {
                        contact: payload.clone(),
                        payer: None,
                    },
                    text: text.to_string(),
                    sent_at: now_ms(),
                },
            )?;
            Ok(payload)
        })
        .await?;
    post(
        &h,
        &format!("contact:{id}"),
        &path,
        CONTACT,
        serde_json::to_value(payload).expect("json"),
        false,
    )
    .await
}

fn matches_policy(policy: &Json, input: &PolicyInput) -> bool {
    policy["mode"] == input.mode.as_str()
        && policy["allow"] == json!(input.allow)
        && input
            .block
            .as_ref()
            .is_none_or(|b| policy["block"] == json!(b))
        && input
            .invitations
            .as_ref()
            .is_none_or(|i| policy["invitations"] == json!(i))
        && input
            .capacity
            .is_none_or(|c| policy["capacity"].as_u64() == Some(c))
}

/// Publish contact rules without holding the client across relay calls.
/// # Errors
/// As [`Client::inbox_configure`].
pub async fn configure<H: Hold>(h: &H, input: &PolicyInput) -> Result<Json> {
    ensure_valid(
        matches!(input.mode.as_str(), "closed" | "contacts" | "free"),
        "mode",
    )?;
    for account in input.allow.iter().chain(input.block.iter().flatten()) {
        account
            .parse::<AccountId>()
            .map_err(|_| dmsg_types::invalid("account"))?;
    }
    let h = Unlocked::new(h).await?;
    let old = policy(&h).await?;
    configure_observed(&h, input, old, "policy").await
}

pub(super) async fn configure_observed<H: Hold>(
    h: &Unlocked<'_, H>,
    input: &PolicyInput,
    old: Option<Json>,
    journal: &str,
) -> Result<Json> {
    let (_, unchanged) = h
        .signed(|c| {
            let state = c.fresh_state().ok_or(Error::PolicyStale)?;
            let generation = writable_root(c, state)?;
            Ok(old
                .as_ref()
                .filter(|old| {
                    matches_policy(old, input)
                        && old["security_epoch"].as_u64() == Some(state.snapshot.security_epoch)
                        && old["root_generation"].as_u64() == Some(generation)
                        && old["inbox_pq_pub"].is_string() == state.all_vault_devices_pq()
                })
                .cloned())
        })
        .await?;
    if let Some(old) = unchanged {
        return Ok(old);
    }
    let expected = old
        .as_ref()
        .and_then(|o| o["version"].as_u64())
        .unwrap_or(0);
    let key = format!("{journal}:{expected}");
    let pending = h.with(|c| c.inbox_job::<Operation>(&key)).await?;
    let now = now_ms();
    let payload = if let Some(job) = pending
        .as_ref()
        .filter(|j| j.result.is_none() && j.deadline > now + 5_000)
    {
        let payload: StoredPolicy =
            serde_json::from_value(job.payload.clone()).map_err(|_| Error::IntegrityFailed)?;
        ensure(
            matches_policy(&serde_json::to_value(payload.rules).expect("json"), input),
            Error::IdempotencyConflict,
        )?;
        job.payload.clone()
    } else {
        h.signed(|c| {
            let state = c.fresh_state().cloned().ok_or(Error::PolicyStale)?;
            let generation = writable_root(c, &state)?;
            prepare_policy(c, input, &old, expected, &state, generation)
        })
        .await?
        .1
    };
    let key = if pending
        .as_ref()
        .is_some_and(|j| j.result.is_some() || j.deadline <= now_ms() + 5_000)
    {
        format!("{key}:{}", random_hex())
    } else {
        key
    };
    let result = post(
        h,
        &key,
        &format!("/v1/inboxes/{}/policy", h.account),
        POLICY,
        payload,
        false,
    )
    .await?;
    // The acknowledgement contains only version/hash/in-flight counts, not
    // the editable policy. Do not replace a full display snapshot with it.
    h.with(|c| c.cache_invalidate(&[crate::cache::Kind::Inbox]))
        .await?;
    Ok(result)
}

fn writable_root(c: &Client, state: &Security) -> Result<u64> {
    let generation = c.roots()?.generation;
    ensure(
        state.snapshot.vault_write_state == dmsg_types::user::VaultWriteState::Ready
            && state.snapshot.content_root_generation == generation,
        Error::RekeyRequired,
    )?;
    Ok(generation)
}

fn prepare_policy(
    c: &mut Client,
    input: &PolicyInput,
    old: &Option<Json>,
    expected: u64,
    state: &Security,
    generation: u64,
) -> Result<Json> {
    let now = now_ms();
    let version = old
        .as_ref()
        .and_then(|o| o["inbox_key_version"].as_u64())
        .unwrap_or(0)
        + 1;
    let with_pq = state.all_vault_devices_pq();
    let (public, pq_public) = c.inbox_key(version, with_pq)?;
    let inbox_pq_pub = pq_public.as_ref().map(|pk| b64(pk));
    let signer = c.signer(state)?;
    let deadline = signer.deadline(now)?;
    let descriptor = sign_command(
        &signer,
        "dmsg/inbox/key/v1",
        &KeyDescriptor {
            inbox_key_version: version,
            inbox_hpke_pub: hex::encode(public),
            root_generation: generation,
        },
        &random_hex(),
        deadline,
    );
    let pq_key_descriptor = inbox_pq_pub.as_ref().map(|pq_pub| CoseRef {
        cose_sign1: sign_command(
            &signer,
            PQ_KEY,
            &PqKeyDescriptor {
                inbox_key_version: version,
                inbox_pq_pub: pq_pub.clone(),
                root_generation: generation,
            },
            &random_hex(),
            deadline,
        ),
    });
    let payload = PolicyPayload {
        expected_version: expected,
        prev_hash: old
            .as_ref()
            .and_then(|o| o["hash"].as_str())
            .map(str::to_string),
        mode: input.mode.clone(),
        block: input.block.clone().unwrap_or_else(|| {
            old.as_ref()
                .and_then(|o| serde_json::from_value(o["block"].clone()).ok())
                .unwrap_or_default()
        }),
        allow: input.allow.clone(),
        invitations: input.invitations.clone().unwrap_or_else(|| {
            old.as_ref()
                .and_then(|o| serde_json::from_value(o["invitations"].clone()).ok())
                .unwrap_or_default()
        }),
        capacity: input.capacity.unwrap_or_else(|| {
            old.as_ref()
                .and_then(|o| o["capacity"].as_u64())
                .unwrap_or(100)
        }),
        inbox_key_version: version,
        inbox_hpke_pub: hex::encode(public),
        inbox_pq_pub,
        root_generation: generation,
        key_descriptor: CoseRef {
            cose_sign1: descriptor,
        },
        pq_key_descriptor,
    };

    Ok(serde_json::to_value(payload).expect("json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stale_recipient_keys_require_owner_rotation_not_sender_evidence_refresh() {
        let (id, device) = crate::testing::device(1, None);
        let mut security =
            crate::testing::security(3, std::collections::BTreeMap::from([(id, device)]));
        let signer = crate::cloud::Signer {
            issuer: &security.snapshot.issuer,
            device_id: id,
            security_epoch: 3,
            seed: &[1; 32],
            expires_at: now_ms() + 60_000,
        };
        let descriptor = KeyDescriptor {
            inbox_key_version: 1,
            inbox_hpke_pub: "ab".repeat(32),
            root_generation: 1,
        };
        let cose = sign_command(
            &signer,
            "dmsg/inbox/key/v1",
            &descriptor,
            &random_hex(),
            now_ms() + 40_000,
        );
        let mut policy = json!({"key_descriptor":{"cose_sign1":cose},"inbox_key_version":1,
            "inbox_hpke_pub":descriptor.inbox_hpke_pub,"root_generation":1,"security_epoch":3,"offer":null});
        verify_recipient_policy(&security, &policy).unwrap();
        security.snapshot.security_epoch = 5;
        assert_eq!(
            verify_recipient_policy(&security, &policy),
            Err(Error::RekeyRequired)
        );
        // Unsigned relay metadata cannot upgrade an old signed descriptor.
        policy["security_epoch"] = json!(5);
        assert_eq!(
            verify_recipient_policy(&security, &policy),
            Err(Error::RekeyRequired)
        );
        security.snapshot.security_epoch = 3;
        policy["security_epoch"] = json!(3);
        security.snapshot.content_root_generation = 3;
        assert_eq!(
            verify_recipient_policy(&security, &policy),
            Err(Error::RekeyRequired)
        );
        security.snapshot.content_root_generation = 1;
        security.snapshot.vault_write_state = dmsg_types::user::VaultWriteState::RekeyRequired;
        assert_eq!(
            verify_recipient_policy(&security, &policy),
            Err(Error::RekeyRequired)
        );
    }

    #[test]
    fn pq_recipient_policy_uses_companion_descriptor_and_keeps_v1_key_descriptor_clean() {
        let (id, device) = crate::testing::device(1, None);
        let security =
            crate::testing::security(3, std::collections::BTreeMap::from([(id, device)]));
        let signer = crate::cloud::Signer {
            issuer: &security.snapshot.issuer,
            device_id: id,
            security_epoch: 3,
            seed: &[1; 32],
            expires_at: now_ms() + 60_000,
        };
        let pq_pub = b64(&xwing_public(&[9; 32]));
        let descriptor = KeyDescriptor {
            inbox_key_version: 2,
            inbox_hpke_pub: "ab".repeat(32),
            root_generation: 1,
        };
        let pq_descriptor = PqKeyDescriptor {
            inbox_key_version: 2,
            inbox_pq_pub: pq_pub.clone(),
            root_generation: 1,
        };
        let key_cose = sign_command(
            &signer,
            "dmsg/inbox/key/v1",
            &descriptor,
            &random_hex(),
            now_ms() + 40_000,
        );
        let pq_cose = sign_command(
            &signer,
            PQ_KEY,
            &pq_descriptor,
            &random_hex(),
            now_ms() + 40_000,
        );
        let mut policy = json!({
            "key_descriptor": { "cose_sign1": key_cose },
            "pq_key_descriptor": { "cose_sign1": pq_cose },
            "inbox_key_version": 2,
            "inbox_hpke_pub": descriptor.inbox_hpke_pub,
            "inbox_pq_pub": pq_pub,
            "root_generation": 1,
            "security_epoch": 3,
            "offer": null,
        });
        verify_recipient_policy(&security, &policy).unwrap();

        // Missing companion pq_key_descriptor must reject.
        let mut missing_desc = policy.clone();
        missing_desc
            .as_object_mut()
            .unwrap()
            .remove("pq_key_descriptor");
        assert_eq!(
            verify_recipient_policy(&security, &missing_desc),
            Err(Error::IntegrityFailed)
        );

        // Tampered inbox_pq_pub vs signed companion descriptor must reject.
        policy["inbox_pq_pub"] = json!(b64(&xwing_public(&[10; 32])));
        assert_eq!(
            verify_recipient_policy(&security, &policy),
            Err(Error::IntegrityFailed)
        );
    }
}
