//! Async network operations for `dmsg-email/1`, Screener decisions, encrypted multi-device sync,
//! privacy aliases, and BYOD custom domain settings.
//!
//! Strictly follows the daemon lock invariant: all network I/O runs on `Hold` with zero client
//! locks held across `.await`.

use super::*;
use crate::client::peers_security;
use crate::cloud::{Evidence, sign_command};
use crate::contacts::ContactSafetyReport;
use crate::files::Source;
use crate::hold::{Hold, Unlocked};
use crate::upload::{ChunkRef, UploadPlan, random_hex};
use dmsg_protocol::email::{
    MAX_EMAIL_INLINE_BYTES, MAX_EMAIL_RECIPIENTS, email_dedup_key, verify_email_key_descriptor,
    verify_email_sig,
};
use serde_json::{Value as Json, json};

const CMD_EMAIL_KEY: &str = "dmsg/email/key/v1";
const CMD_EMAIL_DELIVER: &str = "dmsg/email/deliver/v1";
const CMD_EMAIL_SEND_EXTERNAL: &str = "dmsg/email/send-external/v1";
const CMD_EMAIL_SCREENER: &str = "dmsg/email/screener/v1";
const CMD_EMAIL_MARK: &str = "dmsg/email/mark/v1";
const CMD_EMAIL_INDEX: &str = "dmsg/email/index/v1";
const CMD_EMAIL_SENT: &str = "dmsg/email/sent/v1";
const CMD_EMAIL_EMPTY_TRASH: &str = "dmsg/email/empty-trash/v1";
const CMD_EMAIL_SETTINGS: &str = "dmsg/email/settings/v1";
const CMD_EMAIL_ALIAS: &str = "dmsg/email/alias/v1";
const CMD_EMAIL_DOMAIN: &str = "dmsg/email/domain/v1";

const VRK_EMAIL_INDEX_DOMAIN: &str = "dmsg/email-header-index/1";
const VRK_EMAIL_SENT_DOMAIN: &str = "dmsg/email-sent-meta/1";
const EMAIL_CHUNK_SIZE: usize = 4 * 1024 * 1024;
/// LDK-sealed `emails-sent` payloads not yet stored by the relay.
const EMAIL_SENT_JOB_PREFIX: &str = "email-sent-job:";

async fn post_signed_command<H: Hold>(
    h: &Unlocked<'_, H>,
    path: &str,
    action: &str,
    payload: &Json,
) -> Result<Json> {
    let (relay, request) = h
        .signed(|c| {
            let state = c.fresh_state().ok_or(Error::PolicyStale)?;
            let now = now_ms();
            let signer = c.signer(state)?;
            let request_id = random_hex();
            let deadline = signer.deadline(now)?;
            let cose = sign_command(&signer, action, payload, &request_id, deadline);
            c.cloud
                .prepare_signed(&signer, path, &cose, &request_id, deadline, now)
        })
        .await?;
    relay.send(request).await
}

/// Publish the account's synced `EmailKeyDescriptor` (`dmsg/email/key/v1`) to `InboxDO`.
pub async fn publish_email_key<H: Hold>(
    h: &H,
    grace_prev_gen: Option<u64>,
    grace_until_ms: Option<u64>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let (cose_sign, pq_sig_pub) = h
        .with(|c| c.sign_current_email_key_descriptor(grace_prev_gen, grace_until_ms))
        .await?;
    let mut payload = json!({ "cose_sign": cose_sign });
    if let Some(pub_b64) = pq_sig_pub {
        payload["pq_sig_pub"] = Json::String(pub_b64);
    }
    post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-key", h.account),
        CMD_EMAIL_KEY,
        &payload,
    )
    .await
}

/// Ensure (or emergency-rotate) `EmailKeyRecord`, sync it to `AccountDO` (`SYNCED`),
/// and ONLY THEN publish the signed `EmailKeyDescriptor` (strictly preserving synced-before-publish).
pub async fn ensure_and_publish_email_key<H: Hold>(raw_h: &H, rotate: bool) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    h.with(|c| {
        c.ensure_email_key_ring(rotate)?;
        Ok(())
    })
    .await?;
    let _ = crate::sync::sync(raw_h).await?;
    let synced = h
        .with(|c| {
            let id = email_key_object(&h.account.to_string());
            let (row, _) = c.current(&id)?;
            Ok(row.state == crate::store::SYNCED)
        })
        .await?;
    ensure(
        synced,
        Error::Unavailable("email key ring is not synced yet".into()),
    )?;
    publish_email_key(raw_h, None, None).await
}

/// Fetch external outbound quota and reputation status (`GET /v1/inboxes/:account/outbound-status`).
pub async fn outbound_status<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    h.get(&format!("/v1/inboxes/{}/outbound-status", h.account))
        .await
}

fn is_external_email_address(raw: &str) -> bool {
    let trimmed = raw.trim().to_ascii_lowercase();
    let Some((local, domain)) = trimmed.rsplit_once('@') else {
        return false;
    };
    if local.is_empty()
        || domain.is_empty()
        || !domain.contains('.')
        || trimmed.contains(char::is_whitespace)
    {
        return false;
    }
    if domain == "dmsg.net" {
        // Privacy aliases on @dmsg.net contain `-` or `.` and route externally.
        let base = local.split('+').next().unwrap_or(local);
        return base.contains('-') || base.contains('.');
    }
    true
}

fn extract_dmsg_handle_candidate(raw: &str) -> Option<String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    let candidate = if let Some(rest) = trimmed.strip_prefix('@') {
        rest
    } else {
        let local = trimmed.strip_suffix("@dmsg.net")?;
        let base = local.split('+').next().unwrap_or(local);
        if base.contains('-') || base.contains('.') {
            return None;
        }
        base
    };
    if !candidate.is_empty()
        && candidate.len() <= 19
        && !candidate.starts_with('_')
        && candidate
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Some(candidate.to_string())
    } else {
        None
    }
}

/// Compose, verify recipients, encrypt, upload (inline or `InboxDO` `ContentDO` R2 chunks),
/// deliver internal (`POST /v1/emails/deliver`) and/or external (`POST /v1/emails/send-external`),
/// and write `VRK_g`-encrypted `SentMeta`.
pub async fn send_email<H: Hold>(raw_h: &H, input: ComposeEmailInput) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    ensure_valid(!input.to.is_empty(), "to")?;
    let all_recipients: Vec<String> = input
        .to
        .iter()
        .chain(input.cc.iter())
        .chain(input.bcc.iter())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    ensure_valid(
        !all_recipients.is_empty() && all_recipients.len() <= MAX_EMAIL_RECIPIENTS,
        "recipients",
    )?;

    // Partition recipients into internal dMsg accounts vs external SMTP addresses.
    let mut resolved_accounts: Vec<(String, AccountId)> = Vec::new();
    let mut seen_accounts: BTreeSet<AccountId> = BTreeSet::new();
    let mut external_to: Vec<String> = Vec::new();
    let mut external_cc: Vec<String> = Vec::new();
    let mut external_bcc: Vec<String> = Vec::new();
    let mut unresolved_handles: Vec<(String, String)> = Vec::new();

    let local_contacts = h.with(|c| c.contacts_list(false)).await?;
    let resolve_local = |raw: &str| -> Option<AccountId> {
        if let Some(parsed) = parse_account_recipient(raw) {
            return Some(parsed);
        }
        let clean = raw.trim().trim_start_matches('@').to_ascii_lowercase();
        local_contacts.iter().find_map(|entry| {
            let dmsg = entry.record.dmsg.as_ref()?;
            let handle_match = dmsg.pinned_handle.as_deref().is_some_and(|h| {
                h.eq_ignore_ascii_case(&clean) || format!("{h}@dmsg.net") == clean
            });
            if handle_match || dmsg.account_id == clean {
                dmsg.account_id.parse::<AccountId>().ok()
            } else {
                None
            }
        })
    };

    for (bucket, list) in [(0u8, &input.to), (1u8, &input.cc), (2u8, &input.bcc)] {
        for raw in list {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if is_external_email_address(trimmed) {
                let norm = trimmed.to_ascii_lowercase();
                match bucket {
                    0 => external_to.push(norm),
                    1 => external_cc.push(norm),
                    _ => external_bcc.push(norm),
                }
            } else if let Some(acc) = resolve_local(trimmed) {
                if seen_accounts.insert(acc) {
                    resolved_accounts.push((trimmed.to_string(), acc));
                }
            } else if let Some(handle) = extract_dmsg_handle_candidate(trimmed) {
                unresolved_handles.push((trimmed.to_string(), handle));
            } else {
                return Err(Error::InvalidInput(format!(
                    "unresolved recipient: {trimmed}"
                )));
            }
        }
    }

    // Resolve unknown @handle / <handle>@dmsg.net recipients against certified dmsg_handle canister.
    for (raw, handle) in unresolved_handles {
        let rec = crate::handle::resolve(raw_h, &handle)
            .await?
            .ok_or(Error::NotFound)?;
        if seen_accounts.insert(rec.owner_account) {
            resolved_accounts.push((raw, rec.owner_account));
        }
    }

    let has_internal = !resolved_accounts.is_empty();
    let has_external =
        !external_to.is_empty() || !external_cc.is_empty() || !external_bcc.is_empty();
    ensure_valid(has_internal || has_external, "recipients")?;

    // Build attachments and enforce 25 MiB native limit.
    let mut attachments = Vec::with_capacity(input.attachments.len());
    let mut total_attachment_bytes = 0usize;
    for att in &input.attachments {
        let raw = unb64(&att.data_b64)?;
        total_attachment_bytes = total_attachment_bytes
            .checked_add(raw.len())
            .ok_or(Error::QuotaExceeded)?;
        attachments.push(EmailAttachment {
            filename: att.filename.clone(),
            content_type: att.content_type.clone(),
            size: raw.len() as u64,
            sha256: hex::encode(*sha256(&raw)),
            data_b64: Some(att.data_b64.clone()),
        });
    }
    ensure(
        total_attachment_bytes <= EMAIL_CLOUD_ATTACHMENT_THRESHOLD,
        Error::QuotaExceeded,
    )?;

    let email_id = random_hex();
    let date_ms = now_ms();
    let sender_label = input
        .from_address
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| h.account.to_string());

    // Sign daily dmsg/email-sig/1 and encrypt payload under random 32-byte MEK (for internal delivery & SentMeta).
    let (payload, mek, ciphertext, sender_pq_signed) = h
        .with(|c| {
            let mut payload = EmailPayload {
                v: 1,
                email_id: email_id.clone(),
                from: sender_label.clone(),
                to: input.to.clone(),
                cc: input.cc.clone(),
                subject: input.subject.clone(),
                text: input.text.clone(),
                html: input.html.clone(),
                date_ms,
                in_reply_to: input.in_reply_to.clone(),
                thread_id: input.thread_id.clone(),
                attachments: attachments.clone(),
                cloud_attachments: input.cloud_attachments.clone(),
                email_sig: None,
                pq_sig_pub: None,
            };
            let (sig_b64, pq_pub_b64) = c.sign_email_payload(&payload)?;
            let pq_signed = pq_pub_b64.is_some();
            payload.email_sig = Some(sig_b64);
            payload.pq_sig_pub = pq_pub_b64;
            let (mek, ciphertext) = c.encrypt_email_payload(&payload)?;
            Ok((payload, mek, ciphertext, pq_signed))
        })
        .await?;

    ensure(
        ciphertext.len() <= MAX_EMAIL_NATIVE_BYTES,
        Error::QuotaExceeded,
    )?;

    let mut weakest_pq = !has_external;
    let mut delivered_internal: Option<Json> = None;
    let mut undelivered: Vec<Json> = Vec::new();
    let mut inline_ciphertext: Option<String> = None;
    let mut source_upload_id: Option<String> = None;

    if has_internal {
        // Fetch certified security snapshots for all dMsg recipients and evaluate hard-block safety warnings!
        let account_ids: Vec<AccountId> = resolved_accounts.iter().map(|(_, a)| *a).collect();
        let peer_sec_map: BTreeMap<AccountId, crate::account::Security> =
            peers_security(raw_h, &account_ids)
                .await?
                .into_iter()
                .collect();

        if !input.confirm_safety_warnings {
            let safety_issues: Vec<ContactSafetyReport> = h
                .with(|c| {
                    let mut reports = Vec::new();
                    for (_, acc) in &resolved_accounts {
                        let observed_reset = peer_sec_map
                            .get(acc)
                            .and_then(|s| s.pq.as_ref())
                            .and_then(|p| p.content_root_reset_generation);
                        let report =
                            c.check_contact_safety(&acc.to_string(), None, observed_reset)?;
                        if report.blocked || !report.warnings.is_empty() {
                            reports.push(report);
                        }
                    }
                    Ok(reports)
                })
                .await?;
            if !safety_issues.is_empty() {
                return Err(Error::Forbidden);
            }
        }

        // Fetch and verify every recipient's Tag 98 EmailKeyDescriptor against certified security!
        let mut verified_recipients = Vec::with_capacity(resolved_accounts.len());
        for (_, acc) in &resolved_accounts {
            let peer_sec = peer_sec_map.get(acc).ok_or(Error::NotFound)?;
            let desc_json = h.get(&format!("/public/inboxes/{acc}/email-key")).await?;
            let cose_b64 = desc_json["cose_sign"]
                .as_str()
                .ok_or(Error::IntegrityFailed)?;
            let cose_bytes = unb64(cose_b64)?;
            let pq_sig_pub = decode_optional_pq_sig_pub(desc_json["pq_sig_pub"].as_str())?;
            let verified = verify_email_key_descriptor(
                &cose_bytes,
                &peer_sec.snapshot,
                &peer_sec.devices,
                peer_sec.pq.as_ref(),
                Some(&peer_sec.pq_commitments),
                pq_sig_pub.as_deref(),
            )?;
            weakest_pq &= verified.pq_effective && verified.post_quantum_signed;
            verified_recipients.push((*acc, verified));
        }

        // Upload > 4 KiB ciphertext to sender's InboxDO (ContentDO) once; <= 4 KiB travels inline!
        if ciphertext.len() <= MAX_EMAIL_INLINE_BYTES {
            inline_ciphertext = Some(b64(&ciphertext));
        } else {
            source_upload_id =
                Some(upload_email_ciphertext(raw_h, &h, &email_id, &ciphertext).await?);
        }

        // Wrap per-recipient MEK with X-Wing bound to (recipient, email_id, email_key_gen).
        let mut recipient_envelopes = Vec::with_capacity(verified_recipients.len());
        for (acc, verified) in &verified_recipients {
            let acc_str = acc.to_string();
            let wrapped = Client::wrap_email_mek(
                &verified.payload.email_xwing_pub,
                &acc_str,
                &email_id,
                verified.payload.email_key_gen,
                &mek,
            )?;
            let mut entry = json!({
                "recipient": acc_str,
                "email_key_gen": verified.payload.email_key_gen,
                "wrapped_mek": wrapped,
            });
            if let Some(ref inv) = input.invitation {
                entry["invitation"] = Json::String(inv.clone());
            }
            recipient_envelopes.push(entry);
        }

        let content_digest = hex::encode(*sha256(&ciphertext));
        let dedup_key = hex::encode(*email_dedup_key(
            &h.account.to_string(),
            "dmsg_internal",
            &h.account.to_string(),
            &content_digest,
        ));

        let mut deliver_payload = json!({
            "email_id": email_id,
            "dedup_key": dedup_key,
            "bytes": ciphertext.len() as u64,
            "recipients": recipient_envelopes,
        });
        if let Some(ref inline) = inline_ciphertext {
            deliver_payload["inline_ciphertext"] = Json::String(inline.clone());
        }
        if let Some(ref up_id) = source_upload_id {
            deliver_payload["source_upload_id"] = Json::String(up_id.clone());
        }

        let delivered = post_signed_command(
            &h,
            "/v1/emails/deliver",
            CMD_EMAIL_DELIVER,
            &deliver_payload,
        )
        .await?;
        // The relay answers per recipient; a refused recipient is not an HTTP error.
        let failed: Vec<&Json> = delivered["results"]
            .as_array()
            .ok_or(Error::IntegrityFailed)?
            .iter()
            .filter(|r| r["ok"].as_bool() != Some(true))
            .collect();
        if failed.len() == recipient_envelopes.len()
            && !has_external
            && let Some(first) = failed.first()
        {
            return Err(crate::cloud::relay_error(
                first["code"].as_str().unwrap_or_default(),
                first["message"].as_str().unwrap_or_default(),
            ));
        }
        // Name each refused recipient as the sender knows it: contact, public name, or what was typed.
        undelivered = h
            .with(|c| {
                Ok(failed
                    .iter()
                    .map(|r| {
                        let recipient = r["recipient"].as_str().unwrap_or_default();
                        let typed = resolved_accounts
                            .iter()
                            .find(|(_, acc)| acc.to_string() == recipient)
                            .map(|(raw, _)| raw.as_str());
                        let name = c
                            .resolve_display_name(recipient, typed)
                            .unwrap_or_else(|| recipient.to_string());
                        json!({ "recipient": recipient, "name": name, "code": r["code"] })
                    })
                    .collect())
            })
            .await?;
        delivered_internal = Some(delivered);
    }

    // Dispatch external SMTP recipients via POST /v1/emails/send-external (M1D-3).
    let mut delivered_external: Option<Json> = None;
    let mut external_message_id: Option<String> = None;
    if has_external {
        let from_addr = match input
            .from_address
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(explicit) => explicit.to_ascii_lowercase(),
            None => {
                // Fall back to first outbound-enabled BYOD domain or active handle cached in settings.
                let cached_from = h
                    .with(|c| {
                        let cached = c.workspace.store.meta::<Json>(EMAIL_SETTINGS_CACHE_KEY)?;
                        Ok(cached.and_then(|s| {
                            s["domains"]
                                .as_array()
                                .and_then(|arr| {
                                    arr.iter().find_map(|d| {
                                        if d["outbound_enabled"].as_bool() == Some(true) {
                                            let dom = d["domain_norm"].as_str()?;
                                            let sender = d["senders"]
                                                .as_array()
                                                .and_then(|xs| xs.first())
                                                .and_then(|v| v.as_str())
                                                .unwrap_or("me");
                                            Some(format!("{sender}@{dom}"))
                                        } else {
                                            None
                                        }
                                    })
                                })
                                .or_else(|| {
                                    s["aliases"].as_array().and_then(|arr| {
                                        arr.iter().find_map(|a| {
                                            if a["outbound_enabled"].as_bool() == Some(true) {
                                                let alias = a["alias_norm"].as_str()?;
                                                Some(format!("{alias}@dmsg.net"))
                                            } else {
                                                None
                                            }
                                        })
                                    })
                                })
                        }))
                    })
                    .await?;
                cached_from.ok_or_else(|| {
                    Error::InvalidInput(
                        "from_address is required for external email recipients".into(),
                    )
                })?
            }
        };

        // The relay needs a To and writes it into the header every recipient sees. A Cc is
        // visible anyway and may stand in; a Bcc never may, so Bcc-only mail goes one copy
        // per address.
        let batches = if !external_to.is_empty() {
            vec![(external_to, external_cc, external_bcc)]
        } else if !external_cc.is_empty() {
            let to = external_cc.drain(..1).collect();
            vec![(to, external_cc, external_bcc)]
        } else {
            external_bcc
                .into_iter()
                .map(|addr| (vec![addr], Vec::new(), Vec::new()))
                .collect()
        };

        let is_privacy_alias = from_addr
            .strip_suffix("@dmsg.net")
            .is_some_and(|local| local.contains('-') || local.contains('.'));
        let mut external_results = Vec::with_capacity(batches.len());
        for (to, cc, bcc) in batches {
            let mut ext_payload = json!({
                "from_address": from_addr,
                "to": to,
                "cc": cc,
                "bcc": bcc,
                "subject": input.subject,
                "text": input.text,
            });
            if !is_privacy_alias
                && let Some(ref dn) = input.from_display_name
                && !dn.trim().is_empty()
            {
                ext_payload["from_display_name"] = Json::String(dn.trim().to_string());
            }
            if let Some(ref html) = input.html
                && !html.trim().is_empty()
            {
                ext_payload["html"] = Json::String(html.clone());
            }
            if let Some(ref irt) = input.in_reply_to
                && !irt.trim().is_empty()
            {
                ext_payload["in_reply_to"] = Json::String(irt.trim().to_string());
            }

            let ext_res = post_signed_command(
                &h,
                "/v1/emails/send-external",
                CMD_EMAIL_SEND_EXTERNAL,
                &ext_payload,
            )
            .await?;
            if external_message_id.is_none() {
                external_message_id = ext_res["message_id"].as_str().map(str::to_string);
            }
            external_results.push(ext_res);
        }
        delivered_external = Some(if external_results.len() == 1 {
            external_results.remove(0)
        } else {
            Json::Array(external_results)
        });

        // Keep the sender's own copy of a larger body that no internal delivery uploaded;
        // without it only this device could read it. The mail is already sent, so a
        // failed upload only costs other devices the body.
        if source_upload_id.is_none() && ciphertext.len() > MAX_EMAIL_INLINE_BYTES {
            source_upload_id = upload_email_ciphertext(raw_h, &h, &email_id, &ciphertext)
                .await
                .ok();
        }
    }

    // Compute per-message security tier (weakest-link across all recipients + sender signature).
    let pq_effective = has_internal && !has_external && weakest_pq && sender_pq_signed;
    let security_tier = if !has_internal {
        EmailSecurityTier::ExternalTls
    } else if pq_effective {
        EmailSecurityTier::DmsgE2eePq
    } else {
        EmailSecurityTier::DmsgE2eeClassic
    };

    // A short body travels inside SentMeta, a longer one through its upload, so every
    // device and a recovered account can open the Sent copy.
    let sent_inline = (source_upload_id.is_none() && ciphertext.len() <= MAX_EMAIL_INLINE_BYTES)
        .then(|| ciphertext.clone());

    // Persist VRK_g-encrypted SentMeta to cloud email_sent stream + local LDK cache!
    let sent_payload = h
        .with(|c| {
            let mut meta = Client::build_sent_meta(
                &payload,
                input.bcc.clone(),
                &mek,
                source_upload_id.clone(),
                ciphertext.len() as u64,
                security_tier,
                pq_effective,
                external_message_id.clone(),
            );
            meta.inline_ciphertext = sent_inline.clone().map(ByteBuf::from);
            let (root_gen, sent_cipher) = c.seal_vrk_email_record(VRK_EMAIL_SENT_DOMAIN, &meta)?;
            let mut sent_payload = json!({
                "email_id": email_id,
                "root_generation": root_gen,
                "ciphertext": sent_cipher,
                "bytes": ciphertext.len() as u64,
            });
            if let Some(ref up_id) = source_upload_id {
                sent_payload["upload_id"] = Json::String(up_id.clone());
            }
            // Kept until the relay stores it, so a failed request is retried by the next sync.
            c.workspace.put_private(
                c.keys()?,
                &format!("{EMAIL_SENT_JOB_PREFIX}{email_id}"),
                &sent_payload,
            )?;

            let summary = EmailMessageSummary {
                email_id: email_id.clone(),
                folder: "sent".into(),
                source: "sent".into(),
                from: payload.from.clone(),
                sender_account: Some(h.account.to_string()),
                mail_from: None,
                rcpt_to: None,
                to: payload.to.clone(),
                subject: payload.subject.clone(),
                snippet: make_snippet(&payload.text),
                date_ms,
                stored_at: date_ms,
                read: true,
                starred: false,
                has_attachments: !payload.attachments.is_empty()
                    || !payload.cloud_attachments.is_empty(),
                bytes: ciphertext.len() as u64,
                security_tier,
                pq_effective,
                signature_verified: has_internal,
                post_quantum_signed: has_internal && sender_pq_signed,
                dmarc_pass: None,
                expires_at: None,
                thread_id: payload.thread_id.clone(),
                legacy_body_unrecoverable: false,
                spoof_warnings: Vec::new(),
            };
            c.save_cached_email(&CachedEmailItem {
                summary,
                upload_id: source_upload_id.clone(),
                email_key_gen: None,
                wrapped_mek: None,
                mek_b64: Some(b64(&mek[..])),
                inline_ciphertext: sent_inline.as_deref().map(b64),
                auth_results: None,
                evidence: None,
                cc: payload.cc.clone(),
                bcc: input.bcc.clone(),
                in_reply_to: payload.in_reply_to.clone(),
                message_id: external_message_id.clone(),
                body_cached: true,
            })?;
            c.save_cached_email_body(
                &email_id,
                &CachedEmailBody {
                    text: payload.text.clone(),
                    html: payload.html.clone(),
                    attachments: payload.attachments.clone(),
                    cloud_attachments: payload.cloud_attachments.clone(),
                },
            )?;
            Ok(sent_payload)
        })
        .await?;
    let _ = post_sent_meta(&h, &email_id, &sent_payload).await;

    Ok(json!({
        "email_id": email_id,
        "security_tier": security_tier,
        "pq_effective": pq_effective,
        "delivery": delivered_internal,
        "undelivered": undelivered,
        "external_delivery": delivered_external,
        "message_id": external_message_id,
    }))
}

/// Store a sealed `SentMeta` with the relay and drop its local retry job.
async fn post_sent_meta<H: Hold>(
    h: &Unlocked<'_, H>,
    email_id: &str,
    payload: &Json,
) -> Result<()> {
    post_signed_command(
        h,
        &format!("/v1/inboxes/{}/emails-sent", h.account),
        CMD_EMAIL_SENT,
        payload,
    )
    .await?;
    h.with(|c| {
        c.workspace
            .delete_private(&format!("{EMAIL_SENT_JOB_PREFIX}{email_id}"))
    })
    .await
}

async fn upload_email_ciphertext<H: Hold>(
    raw_h: &H,
    h: &Unlocked<'_, H>,
    email_id: &str,
    ciphertext: &[u8],
) -> Result<String> {
    let upload_id = random_hex();
    let mut chunks = Vec::new();
    let mut staged_chunks: Vec<(String, Vec<u8>)> = Vec::new();
    for slice in ciphertext.chunks(EMAIL_CHUNK_SIZE) {
        let digest = hex::encode(*sha256(slice));
        chunks.push(ChunkRef {
            digest: digest.clone(),
            size: slice.len() as u64,
        });
        staged_chunks.push((digest, slice.to_vec()));
    }
    let manifest = canonical(&json!({
        "v": 1,
        "format": "dmsg-email/1",
        "email_id": email_id,
        "bytes": ciphertext.len() as u64,
        "chunks": chunks.len(),
    }));
    let manifest_digest = hex::encode(*sha256(&manifest));
    let digests: Vec<String> = staged_chunks.iter().map(|(d, _)| d.clone()).collect();
    let root_generation = h
        .with(|c| {
            for (digest, bytes) in &staged_chunks {
                c.workspace.store.put_chunk(digest, bytes)?;
            }
            Ok(c.roots()?.generation)
        })
        .await?;
    let plan = UploadPlan {
        upload_id: upload_id.clone(),
        object_id: email_id.to_string(),
        version_id: upload_id.clone(),
        root_generation,
        epoch: 0,
        control_head: None,
        kind: "email".into(),
        chunks,
        manifest_size: manifest.len() as u64,
        manifest_digest,
        expires_at: now_ms() + 15 * 60 * 1000,
        management: None,
    };
    let base = format!("/v1/inboxes/{}", h.account);
    let uploaded =
        crate::upload::upload(raw_h, &base, &plan, &manifest, 0, Source::Store, |_, _| {
            Ok(())
        })
        .await;
    // The staged chunks exist only for this upload; a retry encrypts the email again.
    h.with(|c| c.workspace.store.delete_chunks(&digests))
        .await?;
    uploaded?;
    Ok(upload_id)
}

async fn download_email_chunks<H: Hold>(
    h: &Unlocked<'_, H>,
    upload_id: &str,
) -> Result<Vec<Vec<u8>>> {
    let grant = h
        .get(&format!(
            "/v1/inboxes/{}/objects/{upload_id}/download",
            h.account
        ))
        .await?;
    let chunks = grant["chunks"].as_array().ok_or(Error::IntegrityFailed)?;
    let http = reqwest::Client::new();
    let mut parts = Vec::with_capacity(chunks.len());
    for chunk in chunks {
        let url = chunk["url"].as_str().ok_or(Error::IntegrityFailed)?;
        let expected_digest = chunk["digest"].as_str().ok_or(Error::IntegrityFailed)?;
        let expected_size = chunk["size"].as_u64().ok_or(Error::IntegrityFailed)? as usize;
        let resp = http
            .get(url)
            .send()
            .await
            .map_err(|e| Error::Unavailable(e.to_string()))?;
        ensure(resp.status().is_success(), Error::IntegrityFailed)?;
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| Error::Unavailable(e.to_string()))?;
        ensure(
            bytes.len() == expected_size && hex::encode(*sha256(&bytes)) == expected_digest,
            Error::IntegrityFailed,
        )?;
        parts.push(bytes.to_vec());
    }
    Ok(parts)
}

fn concat_chunks(chunks: &[Vec<u8>]) -> Vec<u8> {
    let total: usize = chunks.iter().map(Vec::len).sum();
    let mut out = Vec::with_capacity(total);
    for c in chunks {
        out.extend_from_slice(c);
    }
    out
}

/// Check a delivered payload's `dmsg/email-sig/1` signature against the sender state
/// certified by the `InboxDO` evidence, returning `(verified, post_quantum_signed)`.
fn verify_delivered_signature(
    trust: Option<&crate::evidence::Trust>,
    evidence: Option<&Json>,
    sender: Option<&str>,
    stored_at: u64,
    now: u64,
    payload: &EmailPayload,
) -> (bool, bool) {
    let pq_pub = decode_optional_pq_sig_pub(payload.pq_sig_pub.as_deref())
        .ok()
        .flatten();
    if let (Some(trust), Some(evidence), Some(sender), Some(sig_b64)) =
        (trust, evidence, sender, payload.email_sig.as_deref())
        && let Ok(sender_id) = sender.parse::<AccountId>()
        && let Ok(ev) = serde_json::from_value::<Evidence>(evidence.clone())
        && let Ok(sig_bytes) = unb64(sig_b64)
        && let Ok(sec) = trust.account(&ev, &sender_id, stored_at, now)
        && let Ok(sig) = verify_email_sig(
            &sig_bytes,
            &sec.snapshot,
            &sec.devices,
            Some(&sec.pq_commitments),
            pq_pub.as_deref(),
        )
        && sig.claims.email_id == payload.email_id
        && sig.claims.payload_canonical_sha256 == payload_canonical_sha256(payload)
        && sig.claims.attachments_merkle_root
            == compute_attachments_root(&payload.attachments, &payload.cloud_attachments)
    {
        (true, sig.post_quantum_signed)
    } else {
        (false, false)
    }
}

/// The name shown for internal mail: the attested sender's contact or public name,
/// else its account ID. The payload's own `from` is only the sender's claim.
fn internal_sender_label(c: &Client, sender: &str) -> String {
    c.resolve_display_name(sender, Some(sender))
        .unwrap_or_else(|| sender.to_string())
}

/// Incrementally pull delivered emails, `VRK_g` `EmailHeaderIndex`, and `VRK_g` `SentMeta` from `InboxDO`.
pub async fn sync_emails<H: Hold>(raw_h: &H) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    let trust = raw_h.trust().await.ok();
    let (cursor, idx_cursor, sent_cursor) = h
        .with(|c| {
            Ok((
                c.workspace
                    .store
                    .meta::<u64>(EMAIL_CURSOR_KEY)?
                    .unwrap_or(0),
                c.workspace
                    .store
                    .meta::<u64>(EMAIL_INDEX_CURSOR_KEY)?
                    .unwrap_or(0),
                c.workspace
                    .store
                    .meta::<u64>(EMAIL_SENT_CURSOR_KEY)?
                    .unwrap_or(0),
            ))
        })
        .await?;

    // 1. Pull delivered email envelopes.
    let page = h
        .get(&format!(
            "/v1/inboxes/{}/emails?after={cursor}&limit=100",
            h.account
        ))
        .await?;
    let entries = page["entries"].as_array().cloned().unwrap_or_default();
    let next_cursor = page["next_cursor"].as_u64().unwrap_or(cursor);

    let mut synced_incoming = 0usize;
    let mut header_writebacks: Vec<(String, u64, String)> = Vec::new();

    for row in entries {
        let val = &row["value"];
        let Some(email_id) = val["email_id"].as_str() else {
            continue;
        };
        let folder = val["folder"].as_str().unwrap_or("inbox").to_string();
        let source = val["source"]
            .as_str()
            .unwrap_or("dmsg_internal")
            .to_string();
        let sender_account = val["sender_account"].as_str().map(str::to_string);
        let mail_from = val["mail_from"].as_str().map(str::to_string);
        let rcpt_to = val["rcpt_to"].as_str().map(str::to_string);
        let dmarc_pass = val["dmarc_pass"].as_bool();
        let auth_results = if val["auth_results"].is_null() {
            None
        } else {
            Some(val["auth_results"].clone())
        };
        let email_key_gen = val["email_key_gen"].as_u64().unwrap_or(1);
        let wrapped_mek = val["wrapped_mek"].as_str().map(str::to_string);
        let inline_ciphertext = val["inline_ciphertext"].as_str().map(str::to_string);
        let upload_id = val["upload_id"].as_str().map(str::to_string);
        let bytes_len = val["bytes"].as_u64().unwrap_or(0);
        let stored_at = val["stored_at"].as_u64().unwrap_or(0);
        let expires_at = val["expires_at"].as_u64();
        let read = val["read"].as_bool().unwrap_or(false);
        let starred = val["starred"].as_bool().unwrap_or(false);
        let evidence_val = val["evidence"].clone();

        // A mark or Screener move re-emits the row under a new cursor: keep the decrypted
        // copy and take only the state the relay owns.
        let cached = match h.with(|c| c.load_cached_email(email_id)).await? {
            Some(mut item) if item.body_cached => {
                item.summary.folder = folder;
                item.summary.read = read;
                item.summary.starred = starred;
                item.summary.expires_at = expires_at;
                h.with(|c| c.save_cached_email(&item)).await?;
                synced_incoming += 1;
                continue;
            }
            other => other,
        };

        // Try to decrypt inline messages immediately; larger R2 messages stay lazy-loaded on open or decrypted if small.
        let maybe_inline: Option<Vec<u8>> =
            inline_ciphertext.as_deref().and_then(|s| unb64(s).ok());
        let maybe_chunks: Option<Vec<Vec<u8>>> = if maybe_inline.is_none()
            && let Some(ref up_id) = upload_id
            && bytes_len <= 256 * 1024
        {
            download_email_chunks(&h, up_id).await.ok()
        } else {
            None
        };

        let writeback = h
            .with(|c| {
                let mut mek: Option<Zeroizing<Key>> = None;
                let mut decrypted: Option<EmailPayload> = None;
                let mut parsed_external: Option<ParsedMimeEmail> = None;

                if source == "smtp_inbound" {
                    if let (Some(up_id), Some(wrapped), Some(chunks)) = (
                        upload_id.as_deref(),
                        wrapped_mek.as_deref(),
                        maybe_chunks.as_deref(),
                    ) && let Ok((k, nonce_prefix)) =
                        c.unwrap_inbound_email_mek(up_id, email_key_gen, wrapped)
                    {
                        if let Ok(raw_mime) =
                            decrypt_inbound_chunks(&k, &nonce_prefix, up_id, chunks)
                        {
                            parsed_external = Some(parse_mime_email(&raw_mime));
                        }
                        mek = Some(k);
                    }
                } else {
                    mek = wrapped_mek
                        .as_deref()
                        .and_then(|w| c.unwrap_email_mek(email_id, email_key_gen, w).ok());
                    let ct_buf = maybe_inline
                        .clone()
                        .or_else(|| maybe_chunks.as_deref().map(concat_chunks));
                    decrypted = match (&mek, &ct_buf) {
                        (Some(k), Some(ct)) => c.decrypt_email_payload(email_id, k, ct).ok(),
                        _ => None,
                    };
                }

                // Verify sender certified evidence + daily dmsg/email-sig/1 signature!
                let (sig_verified, pq_signed) = match decrypted.as_ref() {
                    Some(payload) if source == "dmsg_internal" => verify_delivered_signature(
                        trust.as_ref(),
                        Some(&evidence_val),
                        sender_account.as_deref(),
                        stored_at,
                        now_ms(),
                        payload,
                    ),
                    _ => (false, false),
                };

                let (
                    from,
                    to,
                    cc,
                    subject,
                    snippet,
                    date_ms,
                    has_attachments,
                    thread_id,
                    in_reply_to,
                    message_id,
                    body_opt,
                    spoof_warnings,
                ) = if let Some(payload) = decrypted {
                    let body = CachedEmailBody {
                        text: payload.text.clone(),
                        html: payload.html.clone(),
                        attachments: payload.attachments.clone(),
                        cloud_attachments: payload.cloud_attachments.clone(),
                    };
                    (
                        payload.from,
                        payload.to,
                        payload.cc,
                        payload.subject,
                        make_snippet(&payload.text),
                        payload.date_ms,
                        !body.attachments.is_empty() || !body.cloud_attachments.is_empty(),
                        payload.thread_id,
                        payload.in_reply_to,
                        None,
                        Some(body),
                        Vec::new(),
                    )
                } else if let Some(parsed) = parsed_external {
                    let text = parsed.text_body.unwrap_or_default();
                    let from_str = if !parsed.from.is_empty() {
                        parsed.from
                    } else {
                        mail_from.clone().unwrap_or_default()
                    };
                    let to_list = if !parsed.to.is_empty() {
                        parsed.to
                    } else {
                        vec![rcpt_to.clone().unwrap_or_else(|| h.account.to_string())]
                    };
                    let warns = detect_spoof_warnings(&from_str, mail_from.as_deref(), dmarc_pass);
                    let attachments: Vec<EmailAttachment> = parsed
                        .attachments
                        .into_iter()
                        .map(|a| EmailAttachment {
                            filename: a.filename,
                            content_type: a.content_type,
                            size: a.data.len() as u64,
                            sha256: hex::encode(*sha256(&a.data)),
                            data_b64: Some(b64(&a.data)),
                        })
                        .collect();
                    let has_att = !attachments.is_empty();
                    let body = CachedEmailBody {
                        text: text.clone(),
                        html: parsed.html_body,
                        attachments,
                        cloud_attachments: Vec::new(),
                    };
                    (
                        from_str,
                        to_list,
                        parsed.cc,
                        parsed.subject,
                        make_snippet(&text),
                        stored_at,
                        has_att,
                        None,
                        parsed.in_reply_to,
                        parsed.message_id,
                        Some(body),
                        warns,
                    )
                } else if let Some(prev) = cached.as_ref() {
                    // Keep the headers another device indexed until this one has the body.
                    (
                        prev.summary.from.clone(),
                        prev.summary.to.clone(),
                        prev.cc.clone(),
                        prev.summary.subject.clone(),
                        prev.summary.snippet.clone(),
                        prev.summary.date_ms,
                        prev.summary.has_attachments,
                        prev.summary.thread_id.clone(),
                        prev.in_reply_to.clone(),
                        prev.message_id.clone(),
                        None,
                        prev.summary.spoof_warnings.clone(),
                    )
                } else {
                    let fallback_from = sender_account
                        .clone()
                        .or_else(|| mail_from.clone())
                        .unwrap_or_default();
                    let warns = if source == "smtp_inbound" {
                        detect_spoof_warnings(&fallback_from, mail_from.as_deref(), dmarc_pass)
                    } else {
                        Vec::new()
                    };
                    (
                        fallback_from,
                        vec![rcpt_to.clone().unwrap_or_else(|| h.account.to_string())],
                        Vec::new(),
                        String::new(),
                        String::new(),
                        stored_at,
                        upload_id.is_some(),
                        None,
                        None,
                        None,
                        None,
                        warns,
                    )
                };

                let pq_effective = source == "dmsg_internal" && sig_verified && pq_signed;
                let security_tier = if source == "smtp_inbound" {
                    EmailSecurityTier::ExternalTls
                } else if pq_effective {
                    EmailSecurityTier::DmsgE2eePq
                } else {
                    EmailSecurityTier::DmsgE2eeClassic
                };
                // The payload's `from` is the sender's own claim; name internal mail by the
                // account `InboxDO` attested instead.
                let from = match sender_account.as_deref() {
                    Some(sender) if source == "dmsg_internal" => internal_sender_label(c, sender),
                    _ => from,
                };
                let evidence = (source == "dmsg_internal" && !evidence_val.is_null())
                    .then(|| evidence_val.clone());

                let summary = EmailMessageSummary {
                    email_id: email_id.to_string(),
                    folder,
                    source,
                    from,
                    sender_account,
                    mail_from,
                    rcpt_to,
                    to,
                    subject,
                    snippet,
                    date_ms,
                    stored_at,
                    read,
                    starred,
                    has_attachments,
                    bytes: bytes_len,
                    security_tier,
                    pq_effective,
                    signature_verified: sig_verified,
                    post_quantum_signed: pq_signed,
                    dmarc_pass,
                    expires_at,
                    thread_id,
                    legacy_body_unrecoverable: false,
                    spoof_warnings,
                };

                let mut maybe_wb = None;
                if let Some(ref body) = body_opt {
                    c.save_cached_email_body(email_id, body)?;
                    let idx = Client::build_header_index(&summary);
                    if let Ok((rg, ct)) = c.seal_vrk_email_record(VRK_EMAIL_INDEX_DOMAIN, &idx) {
                        maybe_wb = Some((email_id.to_string(), rg, ct));
                    }
                }
                c.save_cached_email(&CachedEmailItem {
                    summary,
                    upload_id: upload_id.clone(),
                    email_key_gen: Some(email_key_gen),
                    wrapped_mek: wrapped_mek.clone(),
                    mek_b64: mek.as_ref().map(|k| b64(&k[..])),
                    inline_ciphertext: inline_ciphertext.clone(),
                    auth_results,
                    evidence,
                    cc,
                    bcc: Vec::new(),
                    in_reply_to,
                    message_id,
                    body_cached: body_opt.is_some(),
                })?;
                Ok(maybe_wb)
            })
            .await?;

        if let Some(wb) = writeback {
            header_writebacks.push(wb);
        }
        synced_incoming += 1;
    }

    // Write back VRK_g EmailHeaderIndex for newly decrypted emails (best-effort for fast other-device sync).
    for (email_id, root_gen, ciphertext) in header_writebacks {
        let _ = post_signed_command(
            &h,
            &format!("/v1/inboxes/{}/emails-index", h.account),
            CMD_EMAIL_INDEX,
            &json!({
                "email_id": email_id,
                "root_generation": root_gen,
                "ciphertext": ciphertext,
            }),
        )
        .await;
    }

    // 2. Pull VRK_g EmailHeaderIndex stream (populated by our other unlocked devices).
    let idx_page = h
        .get(&format!(
            "/v1/inboxes/{}/emails-index?after={idx_cursor}&limit=100",
            h.account
        ))
        .await
        .ok();
    let next_idx_cursor = idx_page
        .as_ref()
        .and_then(|p| p["next_cursor"].as_u64())
        .unwrap_or(idx_cursor);
    if let Some(idx_entries) = idx_page.as_ref().and_then(|p| p["entries"].as_array()) {
        h.with(|c| {
            for entry in idx_entries {
                let Some(rg) = entry["root_generation"].as_u64() else {
                    continue;
                };
                let Some(ct) = entry["ciphertext"].as_str() else {
                    continue;
                };
                let Ok(idx) =
                    c.open_vrk_email_record::<EmailHeaderIndex>(VRK_EMAIL_INDEX_DOMAIN, rg, ct)
                else {
                    continue;
                };
                if let Some(mut existing) = c.load_cached_email(&idx.email_id)?
                    && !existing.body_cached
                {
                    existing.summary.subject = idx.subject;
                    existing.summary.snippet = idx.snippet;
                    existing.summary.from = match existing.summary.sender_account.as_deref() {
                        Some(sender) if existing.summary.source == "dmsg_internal" => {
                            internal_sender_label(c, sender)
                        }
                        _ => idx.from,
                    };
                    existing.summary.to = idx.to;
                    existing.summary.has_attachments = idx.has_attachments;
                    existing.summary.thread_id = idx.thread_id;
                    c.save_cached_email(&existing)?;
                }
            }
            Ok(())
        })
        .await?;
    }

    // 3. Pull VRK_g SentMeta stream (cross-device Sent sync & PQ Recovery).
    let sent_page = h
        .get(&format!(
            "/v1/inboxes/{}/emails-sent?after={sent_cursor}&limit=100",
            h.account
        ))
        .await
        .ok();
    let next_sent_cursor = sent_page
        .as_ref()
        .and_then(|p| p["next_cursor"].as_u64())
        .unwrap_or(sent_cursor);
    let mut synced_sent = 0usize;
    if let Some(sent_entries) = sent_page.as_ref().and_then(|p| p["entries"].as_array()) {
        synced_sent = h
            .with(|c| {
                let mut count = 0;
                for entry in sent_entries {
                    let Some(rg) = entry["root_generation"].as_u64() else {
                        continue;
                    };
                    let Some(ct) = entry["ciphertext"].as_str() else {
                        continue;
                    };
                    let Ok(meta) =
                        c.open_vrk_email_record::<SentMeta>(VRK_EMAIL_SENT_DOMAIN, rg, ct)
                    else {
                        continue;
                    };
                    if c.load_cached_email(&meta.email_id)?.is_some() {
                        continue;
                    }
                    let summary = EmailMessageSummary {
                        email_id: meta.email_id.clone(),
                        folder: "sent".into(),
                        source: "sent".into(),
                        from: meta.from,
                        sender_account: Some(h.account.to_string()),
                        mail_from: None,
                        rcpt_to: None,
                        to: meta.to,
                        subject: meta.subject,
                        snippet: meta.snippet,
                        date_ms: meta.date_ms,
                        stored_at: entry["stored_at"].as_u64().unwrap_or(meta.date_ms),
                        read: true,
                        starred: false,
                        has_attachments: meta.has_attachments,
                        bytes: meta.bytes,
                        security_tier: parse_security_tier(&meta.security_tier),
                        pq_effective: meta.pq_effective,
                        signature_verified: true,
                        post_quantum_signed: meta.pq_effective,
                        dmarc_pass: None,
                        expires_at: None,
                        thread_id: meta.thread_id,
                        legacy_body_unrecoverable: false,
                        spoof_warnings: Vec::new(),
                    };
                    c.save_cached_email(&CachedEmailItem {
                        summary,
                        upload_id: meta.upload_id,
                        email_key_gen: None,
                        wrapped_mek: None,
                        mek_b64: Some(b64(&meta.mek)),
                        inline_ciphertext: meta.inline_ciphertext.as_ref().map(|ct| b64(ct)),
                        auth_results: None,
                        evidence: None,
                        cc: meta.cc,
                        bcc: meta.bcc,
                        in_reply_to: meta.in_reply_to,
                        message_id: meta.message_id,
                        body_cached: false,
                    })?;
                    count += 1;
                }
                Ok(count)
            })
            .await?;
    }

    h.with(|c| {
        c.workspace.store.set_meta(EMAIL_CURSOR_KEY, &next_cursor)?;
        c.workspace
            .store
            .set_meta(EMAIL_INDEX_CURSOR_KEY, &next_idx_cursor)?;
        c.workspace
            .store
            .set_meta(EMAIL_SENT_CURSOR_KEY, &next_sent_cursor)?;
        Ok(())
    })
    .await?;

    // 4. Retry Sent copies the relay has not stored yet.
    let pending: Vec<Json> = h
        .with(|c| {
            c.workspace
                .private_after(c.keys()?, EMAIL_SENT_JOB_PREFIX, "", 32)
        })
        .await?;
    for job in pending {
        let Some(email_id) = job["email_id"].as_str() else {
            continue;
        };
        if post_sent_meta(&h, email_id, &job).await.is_err() {
            break;
        }
    }

    Ok(json!({
        "synced_incoming": synced_incoming,
        "synced_sent": synced_sent,
        "cursor": next_cursor,
    }))
}

/// Read an email detail, lazily fetching and decrypting R2 chunks on demand when not yet cached locally.
pub async fn get_email<H: Hold>(
    raw_h: &H,
    email_id: &str,
    allow_remote_images: bool,
) -> Result<EmailMessageDetail> {
    let h = Unlocked::new(raw_h).await?;
    let maybe_need_fetch = h
        .with(|c| {
            if email_id.starts_with("legacy:") || email_id.starts_with("legacy-sent:") {
                return Ok(None);
            }
            // Inbound SMTP mail always arrives as an upload; other mail may be inline.
            Ok(c.load_cached_email(email_id)?.filter(|cached| {
                !cached.body_cached
                    && (cached.upload_id.is_some()
                        || (cached.inline_ciphertext.is_some()
                            && cached.summary.source != "smtp_inbound"))
            }))
        })
        .await?;

    if let Some(mut cached) = maybe_need_fetch {
        let smtp = cached.summary.source == "smtp_inbound";
        let inline = match cached.inline_ciphertext.as_deref() {
            Some(ct) if !smtp => Some(unb64(ct)?),
            _ => None,
        };
        let chunks = match (&inline, cached.upload_id.as_deref()) {
            (None, Some(upload_id)) => download_email_chunks(&h, upload_id).await?,
            (None, None) => return Err(Error::IntegrityFailed),
            (Some(_), _) => Vec::new(),
        };
        let trust = if cached.summary.source == "dmsg_internal" {
            raw_h.trust().await.ok()
        } else {
            None
        };
        let header_wb = h
            .with(|c| {
                let body = if smtp {
                    let upload_id = cached.upload_id.clone().ok_or(Error::IntegrityFailed)?;
                    let (gen_num, wrapped) =
                        match (cached.email_key_gen, cached.wrapped_mek.as_deref()) {
                            (Some(g), Some(w)) => (g, w),
                            _ => return Err(Error::IntegrityFailed),
                        };
                    let (mek, nonce_prefix) =
                        c.unwrap_inbound_email_mek(&upload_id, gen_num, wrapped)?;
                    cached.mek_b64 = Some(b64(&mek[..]));
                    let raw_mime =
                        decrypt_inbound_chunks(&mek, &nonce_prefix, &upload_id, &chunks)?;
                    let parsed = parse_mime_email(&raw_mime);
                    let text = parsed.text_body.unwrap_or_default();
                    cached.summary.subject = parsed.subject;
                    cached.summary.snippet = make_snippet(&text);
                    if !parsed.from.is_empty() {
                        cached.summary.from = parsed.from.clone();
                    }
                    if !parsed.to.is_empty() {
                        cached.summary.to = parsed.to;
                    }
                    cached.summary.spoof_warnings = detect_spoof_warnings(
                        &cached.summary.from,
                        cached.summary.mail_from.as_deref(),
                        cached.summary.dmarc_pass,
                    );
                    cached.cc = parsed.cc;
                    cached.in_reply_to = parsed.in_reply_to;
                    cached.message_id = parsed.message_id;
                    let attachments: Vec<EmailAttachment> = parsed
                        .attachments
                        .into_iter()
                        .map(|a| EmailAttachment {
                            filename: a.filename,
                            content_type: a.content_type,
                            size: a.data.len() as u64,
                            sha256: hex::encode(*sha256(&a.data)),
                            data_b64: Some(b64(&a.data)),
                        })
                        .collect();
                    cached.summary.has_attachments = !attachments.is_empty();
                    CachedEmailBody {
                        text,
                        html: parsed.html_body,
                        attachments,
                        cloud_attachments: Vec::new(),
                    }
                } else {
                    let mek = if let Some(ref mek_b64) = cached.mek_b64 {
                        let raw = unb64(mek_b64)?;
                        let arr: [u8; 32] = raw.try_into().map_err(|_| Error::IntegrityFailed)?;
                        Zeroizing::new(arr)
                    } else if let (Some(gen_num), Some(wrapped)) =
                        (cached.email_key_gen, &cached.wrapped_mek)
                    {
                        c.unwrap_email_mek(email_id, gen_num, wrapped)?
                    } else {
                        return Err(Error::IntegrityFailed);
                    };
                    let ciphertext = inline.unwrap_or_else(|| concat_chunks(&chunks));
                    let payload = c.decrypt_email_payload(email_id, &mek, &ciphertext)?;
                    let summary = &mut cached.summary;
                    if summary.source == "dmsg_internal" {
                        let (verified, pq_signed) = verify_delivered_signature(
                            trust.as_ref(),
                            cached.evidence.as_ref(),
                            summary.sender_account.as_deref(),
                            summary.stored_at,
                            now_ms(),
                            &payload,
                        );
                        summary.signature_verified = verified;
                        summary.post_quantum_signed = pq_signed;
                        summary.pq_effective = verified && pq_signed;
                        summary.security_tier = if summary.pq_effective {
                            EmailSecurityTier::DmsgE2eePq
                        } else {
                            EmailSecurityTier::DmsgE2eeClassic
                        };
                        summary.from = match summary.sender_account.as_deref() {
                            Some(sender) => internal_sender_label(c, sender),
                            None => payload.from.clone(),
                        };
                    } else {
                        summary.from = payload.from.clone();
                    }
                    summary.subject = payload.subject;
                    summary.snippet = make_snippet(&payload.text);
                    summary.to = payload.to;
                    summary.date_ms = payload.date_ms;
                    summary.thread_id = payload.thread_id;
                    summary.has_attachments =
                        !payload.attachments.is_empty() || !payload.cloud_attachments.is_empty();
                    cached.cc = payload.cc;
                    cached.in_reply_to = payload.in_reply_to;
                    CachedEmailBody {
                        text: payload.text,
                        html: payload.html,
                        attachments: payload.attachments,
                        cloud_attachments: payload.cloud_attachments,
                    }
                };

                cached.body_cached = true;
                c.save_cached_email_body(email_id, &body)?;
                c.save_cached_email(&cached)?;
                let idx = Client::build_header_index(&cached.summary);
                Ok(c.seal_vrk_email_record(VRK_EMAIL_INDEX_DOMAIN, &idx).ok())
            })
            .await?;

        if let Some((rg, ct)) = header_wb {
            let _ = post_signed_command(
                &h,
                &format!("/v1/inboxes/{}/emails-index", h.account),
                CMD_EMAIL_INDEX,
                &json!({
                    "email_id": email_id,
                    "root_generation": rg,
                    "ciphertext": ct,
                }),
            )
            .await;
        }
    }

    h.with(|c| c.email_get_local(email_id, allow_remote_images))
        .await
}

/// Allow, block, or delete an email in the Screener isolation pool (`dmsg/email/screener/v1`).
pub async fn decide_screener<H: Hold>(
    h: &H,
    email_id: &str,
    decision: &str,
    allow_sender: Option<bool>,
) -> Result<Json> {
    validate_email_id(email_id)?;
    ensure_valid(matches!(decision, "allow" | "block" | "delete"), "decision")?;
    let h = Unlocked::new(h).await?;
    let mut payload = json!({
        "email_id": email_id,
        "decision": decision,
    });
    if let Some(flag) = allow_sender {
        payload["allow_sender"] = Json::Bool(flag);
    }
    let res = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/emails/screener", h.account),
        CMD_EMAIL_SCREENER,
        &payload,
    )
    .await?;

    h.with(|c| {
        if decision == "allow" {
            if let Some(mut item) = c.load_cached_email(email_id)? {
                item.summary.folder = "inbox".into();
                item.summary.expires_at = None;
                c.save_cached_email(&item)?;
            }
        } else {
            c.delete_cached_email(email_id)?;
        }
        Ok(())
    })
    .await?;
    Ok(res)
}

/// Update folder (`inbox`/`archive`/`trash`), `read`, or `starred` state on an email (`dmsg/email/mark/v1`).
pub async fn mark_email<H: Hold>(
    h: &H,
    email_id: &str,
    folder: Option<&str>,
    read: Option<bool>,
    starred: Option<bool>,
) -> Result<Json> {
    validate_email_id(email_id)?;
    if let Some(f) = folder {
        ensure_valid(matches!(f, "inbox" | "archive" | "trash"), "folder")?;
    }
    let h = Unlocked::new(h).await?;
    let mut payload = json!({ "email_id": email_id });
    if let Some(f) = folder {
        payload["folder"] = Json::String(f.into());
    }
    if let Some(r) = read {
        payload["read"] = Json::Bool(r);
    }
    if let Some(s) = starred {
        payload["starred"] = Json::Bool(s);
    }
    let res = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/emails/mark", h.account),
        CMD_EMAIL_MARK,
        &payload,
    )
    .await?;

    h.with(|c| {
        if let Some(mut item) = c.load_cached_email(email_id)? {
            if let Some(f) = folder {
                item.summary.folder = f.into();
            }
            if let Some(r) = read {
                item.summary.read = r;
            }
            if let Some(s) = starred {
                item.summary.starred = s;
            }
            c.save_cached_email(&item)?;
        }
        Ok(())
    })
    .await?;
    Ok(res)
}

/// Permanently purge trashed emails (`dmsg/email/empty-trash/v1`).
pub async fn empty_trash<H: Hold>(h: &H, before_ms: Option<u64>) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let payload = match before_ms {
        Some(ts) => json!({ "before_ms": ts }),
        None => json!({}),
    };
    let res = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/emails/empty-trash", h.account),
        CMD_EMAIL_EMPTY_TRASH,
        &payload,
    )
    .await?;

    let cutoff = before_ms.unwrap_or(u64::MAX);
    h.with(|c| {
        for item in c.emails_list(Some("trash"))? {
            if !item.email_id.starts_with("legacy") && item.stored_at <= cutoff {
                c.delete_cached_email(&item.email_id)?;
            }
        }
        Ok(())
    })
    .await?;
    Ok(res)
}

/// Fetch Screener isolation pool utilization and tier limits.
pub async fn screener_status<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let val = h
        .get(&format!("/v1/inboxes/{}/screener-status", h.account))
        .await?;
    h.with(|c| c.workspace.store.set_meta(EMAIL_SCREENER_CACHE_KEY, &val))
        .await?;
    Ok(val)
}

/// Fetch external SMTP policy, privacy aliases, BYOD custom domains, and downgrade state.
pub async fn email_settings<H: Hold>(h: &H) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let val = h
        .get(&format!("/v1/inboxes/{}/email-settings", h.account))
        .await?;
    h.with(|c| c.workspace.store.set_meta(EMAIL_SETTINGS_CACHE_KEY, &val))
        .await?;
    Ok(val)
}

/// Update external receive policy or self-select outbound aliases/domains during downgrade (`dmsg/email/settings/v1`).
pub async fn update_email_settings<H: Hold>(
    h: &H,
    external_policy: Option<&str>,
    outbound_aliases: Option<Vec<String>>,
    outbound_domains: Option<Vec<String>>,
) -> Result<Json> {
    let h = Unlocked::new(h).await?;
    let mut payload = json!({});
    if let Some(pol) = external_policy {
        ensure_valid(
            matches!(pol, "external_off" | "external_screener" | "external_open"),
            "external_policy",
        )?;
        payload["external_policy"] = Json::String(pol.into());
    }
    if let Some(aliases) = outbound_aliases {
        payload["outbound_aliases"] = Json::from(aliases);
    }
    if let Some(domains) = outbound_domains {
        payload["outbound_domains"] = Json::from(domains);
    }
    let val = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-settings", h.account),
        CMD_EMAIL_SETTINGS,
        &payload,
    )
    .await?;
    h.with(|c| c.workspace.store.set_meta(EMAIL_SETTINGS_CACHE_KEY, &val))
        .await?;
    Ok(val)
}

/// Create, pause, resume, or permanently tombstone a privacy alias (`dmsg/email/alias/v1`).
pub async fn manage_email_alias<H: Hold>(h: &H, action: &str, alias: &str) -> Result<Json> {
    ensure_valid(
        matches!(action, "create" | "pause" | "resume" | "destroy"),
        "action",
    )?;
    let h = Unlocked::new(h).await?;
    post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-aliases", h.account),
        CMD_EMAIL_ALIAS,
        &json!({ "action": action, "alias": alias }),
    )
    .await
}

/// Claim, verify, update, or unbind a BYOD custom domain (`dmsg/email/domain/v1`).
pub async fn manage_email_domain<H: Hold>(
    h: &H,
    action: &str,
    domain: &str,
    catch_all: Option<bool>,
    senders: Option<Vec<String>>,
) -> Result<Json> {
    ensure_valid(
        matches!(action, "claim" | "verify" | "update" | "unbind"),
        "action",
    )?;
    let h = Unlocked::new(h).await?;
    let mut payload = json!({
        "action": action,
        "domain": domain,
    });
    if let Some(ca) = catch_all {
        payload["catch_all"] = Json::Bool(ca);
    }
    if let Some(list) = senders {
        payload["senders"] = Json::from(list);
    }
    post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/email-domains", h.account),
        CMD_EMAIL_DOMAIN,
        &payload,
    )
    .await
}
