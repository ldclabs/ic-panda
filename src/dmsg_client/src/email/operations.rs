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

/// Compose, verify recipients, encrypt, upload (inline or `InboxDO` `ContentDO` R2 chunks),
/// deliver (`POST /v1/emails/deliver`), and write `VRK_g`-encrypted `SentMeta`.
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

    // Resolve dMsg AccountId recipients (supporting direct AccountId or matching encrypted contact handle/address).
    let resolved_accounts: Vec<(String, AccountId)> = h
        .with(|c| {
            let mut out = Vec::new();
            let mut seen = BTreeSet::new();
            for raw in &all_recipients {
                let acc = if let Some(parsed) = parse_account_recipient(raw) {
                    parsed
                } else {
                    let clean = raw.trim().trim_start_matches('@').to_ascii_lowercase();
                    let found = c.contacts_list(false)?.into_iter().find_map(|entry| {
                        let dmsg = entry.record.dmsg.as_ref()?;
                        let handle_match = dmsg
                            .pinned_handle
                            .as_deref()
                            .is_some_and(|h| h.eq_ignore_ascii_case(&clean) || format!("{h}@dmsg.net") == clean);
                        if handle_match || dmsg.account_id == clean {
                            dmsg.account_id.parse::<AccountId>().ok()
                        } else {
                            None
                        }
                    });
                    found.ok_or_else(|| Error::InvalidInput(format!("unresolved recipient: {raw}")))?
                };
                if seen.insert(acc) {
                    out.push((raw.clone(), acc));
                }
            }
            Ok(out)
        })
        .await?;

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
                    let report = c.check_contact_safety(&acc.to_string(), None, observed_reset)?;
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
    let mut weakest_pq = true;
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

    // Build attachments and enforce 25 MiB native limit (overflow requires ShareDO cloud attachments).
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
    let sender_label = h.account.to_string();

    // Sign daily dmsg/email-sig/1 and encrypt payload under random 32-byte MEK.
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

    // Upload > 4 KiB ciphertext to sender's InboxDO (ContentDO) once; <= 4 KiB travels inline!
    let (inline_ciphertext, source_upload_id) = if ciphertext.len() <= MAX_EMAIL_INLINE_BYTES {
        (Some(b64(&ciphertext)), None)
    } else {
        let upload_id = upload_email_ciphertext(raw_h, &h, &email_id, &ciphertext).await?;
        (None, Some(upload_id))
    };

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
    let dedup_key = hex::encode(
        *email_dedup_key(
            &h.account.to_string(),
            "dmsg_internal",
            &h.account.to_string(),
            &content_digest,
        ),
    );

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

    let delivered =
        post_signed_command(&h, "/v1/emails/deliver", CMD_EMAIL_DELIVER, &deliver_payload).await?;

    // Compute per-message security tier (weakest-link across all recipients + sender signature).
    let pq_effective = weakest_pq && sender_pq_signed;
    let security_tier = if pq_effective {
        EmailSecurityTier::DmsgE2eePq
    } else {
        EmailSecurityTier::DmsgE2eeClassic
    };

    // Persist VRK_g-encrypted SentMeta to cloud email_sent stream + local LDK cache!
    let (root_gen, sent_cipher) = h
        .with(|c| {
            let meta = Client::build_sent_meta(
                &payload,
                input.bcc.clone(),
                &mek,
                source_upload_id.clone(),
                ciphertext.len() as u64,
                security_tier,
                pq_effective,
                None,
            );
            let sealed = c.seal_vrk_email_record(VRK_EMAIL_SENT_DOMAIN, &meta)?;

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
                signature_verified: true,
                post_quantum_signed: sender_pq_signed,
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
                inline_ciphertext: inline_ciphertext.clone(),
                auth_results: None,
                cc: payload.cc.clone(),
                bcc: input.bcc.clone(),
                in_reply_to: payload.in_reply_to.clone(),
                message_id: None,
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
            Ok(sealed)
        })
        .await?;

    let mut sent_payload = json!({
        "email_id": email_id,
        "root_generation": root_gen,
        "ciphertext": sent_cipher,
        "bytes": ciphertext.len() as u64,
    });
    if let Some(ref up_id) = source_upload_id {
        sent_payload["upload_id"] = Json::String(up_id.clone());
    }
    let _ = post_signed_command(
        &h,
        &format!("/v1/inboxes/{}/emails-sent", h.account),
        CMD_EMAIL_SENT,
        &sent_payload,
    )
    .await;

    Ok(json!({
        "email_id": email_id,
        "security_tier": security_tier,
        "pq_effective": pq_effective,
        "delivery": delivered,
    }))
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
    crate::upload::upload(
        raw_h,
        &base,
        &plan,
        &manifest,
        0,
        Source::Store,
        |_, _| Ok(()),
    )
    .await?;
    Ok(upload_id)
}

async fn download_email_ciphertext<H: Hold>(
    h: &Unlocked<'_, H>,
    upload_id: &str,
) -> Result<Vec<u8>> {
    let grant = h
        .get(&format!(
            "/v1/inboxes/{}/objects/{upload_id}/download",
            h.account
        ))
        .await?;
    let chunks = grant["chunks"]
        .as_array()
        .ok_or(Error::IntegrityFailed)?;
    let http = reqwest::Client::new();
    let mut assembled = Vec::new();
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
        assembled.extend_from_slice(&bytes);
    }
    Ok(assembled)
}

/// Incrementally pull delivered emails, `VRK_g` `EmailHeaderIndex`, and `VRK_g` `SentMeta` from `InboxDO`.
pub async fn sync_emails<H: Hold>(raw_h: &H) -> Result<Json> {
    let h = Unlocked::new(raw_h).await?;
    let trust = raw_h.trust().await.ok();
    let (cursor, idx_cursor, sent_cursor) = h
        .with(|c| {
            Ok((
                c.workspace.store.meta::<u64>(EMAIL_CURSOR_KEY)?.unwrap_or(0),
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
        let source = val["source"].as_str().unwrap_or("dmsg_internal").to_string();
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

        // Try to decrypt inline messages immediately; larger R2 messages stay lazy-loaded on open or decrypted if needed.
        let mut maybe_ciphertext: Option<Vec<u8>> = inline_ciphertext
            .as_deref()
            .and_then(|s| unb64(s).ok());
        if maybe_ciphertext.is_none()
            && let Some(ref up_id) = upload_id
            && bytes_len <= 256 * 1024
        {
            maybe_ciphertext = download_email_ciphertext(&h, up_id).await.ok();
        }

        let writeback = h
            .with(|c| {
                let mek = wrapped_mek
                    .as_deref()
                    .and_then(|w| c.unwrap_email_mek(email_id, email_key_gen, w).ok());
                let decrypted = match (&mek, &maybe_ciphertext) {
                    (Some(k), Some(ct)) => c.decrypt_email_payload(email_id, k, ct).ok(),
                    _ => None,
                };

                // Verify sender certified evidence + daily dmsg/email-sig/1 signature!
                let (sig_verified, pq_signed) = if source == "dmsg_internal"
                    && let Some(ref sender_str) = sender_account
                    && let Ok(sender_id) = sender_str.parse::<AccountId>()
                    && let Some(ref payload) = decrypted
                    && let Some(ref sig_b64) = payload.email_sig
                    && let Ok(sig_bytes) = unb64(sig_b64)
                    && let Ok(ev) = serde_json::from_value::<Evidence>(evidence_val.clone())
                    && let Some(ref trust_ctx) = trust
                    && let Ok(sec) = trust_ctx.account(&ev, &sender_id, stored_at, now_ms())
                {
                    let pq_pub = decode_optional_pq_sig_pub(payload.pq_sig_pub.as_deref())
                        .ok()
                        .flatten();
                    match verify_email_sig(
                        &sig_bytes,
                        &sec.snapshot,
                        &sec.devices,
                        Some(&sec.pq_commitments),
                        pq_pub.as_deref(),
                    ) {
                        Ok(verified_sig) => {
                            let content_matches = verified_sig.claims.email_id == payload.email_id
                                && verified_sig.claims.payload_canonical_sha256
                                    == payload_canonical_sha256(payload)
                                && verified_sig.claims.attachments_merkle_root
                                    == compute_attachments_root(
                                        &payload.attachments,
                                        &payload.cloud_attachments,
                                    );
                            (content_matches, content_matches && verified_sig.post_quantum_signed)
                        }
                        Err(_) => (false, false),
                    }
                } else {
                    (false, false)
                };

                let (from, to, cc, subject, snippet, date_ms, has_attachments, thread_id, in_reply_to, body_opt, spoof_warnings) =
                    if let Some(payload) = decrypted {
                        let warns = if source == "smtp_inbound" {
                            detect_spoof_warnings(&payload.from, mail_from.as_deref(), dmarc_pass)
                        } else {
                            Vec::new()
                        };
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
                            Some(body),
                            warns,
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
                    cc,
                    bcc: Vec::new(),
                    in_reply_to,
                    message_id: None,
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
                let Ok(idx) = c.open_vrk_email_record::<EmailHeaderIndex>(VRK_EMAIL_INDEX_DOMAIN, rg, ct)
                else {
                    continue;
                };
                if let Some(mut existing) = c.load_cached_email(&idx.email_id)?
                    && !existing.body_cached
                {
                    existing.summary.subject = idx.subject;
                    existing.summary.snippet = idx.snippet;
                    existing.summary.from = idx.from;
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
                    let Ok(meta) = c.open_vrk_email_record::<SentMeta>(VRK_EMAIL_SENT_DOMAIN, rg, ct)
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
                        has_attachments: meta.upload_id.is_some(),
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
                        inline_ciphertext: None,
                        auth_results: None,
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

    Ok(json!({
        "synced_incoming": synced_incoming,
        "synced_sent": synced_sent,
        "cursor": next_cursor,
    }))
}

/// Read an email detail, lazily fetching and decrypting R2 chunks on demand when not yet cached locally.
pub async fn get_email<H: Hold>(
    h: &H,
    email_id: &str,
    allow_remote_images: bool,
) -> Result<EmailMessageDetail> {
    let h = Unlocked::new(h).await?;
    let maybe_need_fetch = h
        .with(|c| {
            if email_id.starts_with("legacy:") || email_id.starts_with("legacy-sent:") {
                return Ok(None);
            }
            if let Some(cached) = c.load_cached_email(email_id)?
                && !cached.body_cached
                && let Some(upload_id) = cached.upload_id.clone()
            {
                return Ok(Some((cached, upload_id)));
            }
            Ok(None)
        })
        .await?;

    if let Some((mut cached, upload_id)) = maybe_need_fetch {
        let ciphertext = download_email_ciphertext(&h, &upload_id).await?;
        h.with(|c| {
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

            // Decrypt either native dmsg-email/1 CBOR or raw RFC 5322 MIME (from external SMTP dmsg-mx).
            let body = if let Ok(payload) = c.decrypt_email_payload(email_id, &mek, &ciphertext) {
                cached.summary.subject = payload.subject;
                cached.summary.snippet = make_snippet(&payload.text);
                cached.summary.from = payload.from;
                cached.summary.to = payload.to;
                cached.summary.has_attachments =
                    !payload.attachments.is_empty() || !payload.cloud_attachments.is_empty();
                cached.cc = payload.cc;
                cached.in_reply_to = payload.in_reply_to;
                CachedEmailBody {
                    text: payload.text,
                    html: payload.html,
                    attachments: payload.attachments,
                    cloud_attachments: payload.cloud_attachments,
                }
            } else {
                // External SMTP raw MIME bytes decrypted directly under MEK.
                let parsed = parse_mime_email(&ciphertext);
                let text = parsed.text_body.unwrap_or_default();
                cached.summary.subject = parsed.subject;
                cached.summary.snippet = make_snippet(&text);
                if !parsed.from.is_empty() {
                    cached.summary.from = parsed.from.clone();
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
            };

            cached.body_cached = true;
            c.save_cached_email_body(email_id, &body)?;
            c.save_cached_email(&cached)?;
            Ok(())
        })
        .await?;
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
    ensure_valid(
        matches!(decision, "allow" | "block" | "delete"),
        "decision",
    )?;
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
