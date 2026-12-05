//! Standalone, vendor-neutral **PQMail/1** reference CLI.
//!
//! Subcommands:
//! - `keygen`         Generate a post-quantum keypair (`MLDSA65-Ed25519-SHA512` + `X-Wing`) and signed `PQMailKeyBundle`.
//! - `bundle-verify`  Verify a `PQMailKeyBundle` (and optional `rollover_chain` against a prior pin).
//! - `profile0-check` Evaluate DNS `_pqmail` TXT + DKIM/DMARC admission for an in-band `PQMail-Key` header.
//! - `seal`           Seal a message (with optional inline or >64 KiB chunked attachments and isolated Bcc) into RFC 1847 / RFC 2387 `.eml`.
//! - `open`           Decrypt and verify an RFC 1847 / RFC 2387 `.eml` message and its sibling encrypted attachment blobs.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use pqmail_core::{
    akp::{AeadAlg, EncryptionAlg, SigningAlg},
    bundle::{
        BundlePin, BundleVerifyOptions, DirectoryProofStatus, KeyBundlePayload, SigningKeyEntry,
        check_bundle_update, sign_key_bundle, verify_key_bundle,
    },
    crypto::EncryptionPrivateKey,
    discovery::{DkimSummary, Profile0Context, allow_profile0_header, parse_dns_pqmail_txt},
    envelope::{
        BlobSource, ContentDisposition, MailPart, MailboxAddr, ManifestVerifyOptions,
        PQMailManifest, PartData, RecipientTarget, SignManifestOptions, seal_envelope,
    },
    identity::normalize_smtp,
    sign::SigningPrivateKey,
    smtp::{
        BuildPqmailMime, MimeBlobPart, build_pqmail_mime, format_pqmail_key_header,
        format_rfc5322_utc, open_pqmail_mime, parse_pqmail_key_header,
    },
    stream::{MIN_CHUNK_SIZE, seal_blob},
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read, Write};
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

const INLINE_THRESHOLD: usize = 65_536;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct IdentityKeyFile {
    smtp_address: String,
    address: String,
    local_hash: String,
    well_known_path: String,
    #[serde(default)]
    directory_urls: Vec<String>,
    bundle_version: u64,
    issued_at: i64,
    expires_at: i64,
    mldsa65_seed_hex: String,
    ed25519_seed_hex: String,
    xwing_seed_hex: String,
    bundle_cose_b64: String,
    pqmail_key_header: String,
}

impl IdentityKeyFile {
    fn signing_key(&self) -> Result<SigningPrivateKey, String> {
        let pq: [u8; 32] = hex::decode(&self.mldsa65_seed_hex)
            .map_err(|e| format!("invalid mldsa65_seed_hex: {e}"))?
            .try_into()
            .map_err(|_| "mldsa65_seed_hex must be 32 bytes".to_owned())?;
        let ed: [u8; 32] = hex::decode(&self.ed25519_seed_hex)
            .map_err(|e| format!("invalid ed25519_seed_hex: {e}"))?
            .try_into()
            .map_err(|_| "ed25519_seed_hex must be 32 bytes".to_owned())?;
        Ok(SigningPrivateKey::Composite {
            mldsa65_seed: pq,
            ed25519_seed: ed,
        })
    }

    fn encryption_key(&self) -> Result<EncryptionPrivateKey, String> {
        let seed: [u8; 32] = hex::decode(&self.xwing_seed_hex)
            .map_err(|e| format!("invalid xwing_seed_hex: {e}"))?
            .try_into()
            .map_err(|_| "xwing_seed_hex must be 32 bytes".to_owned())?;
        Ok(EncryptionPrivateKey::XWing(seed))
    }
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn read_bytes_or_base64(spec: &str) -> Result<Vec<u8>, String> {
    let raw = if spec == "-" {
        let mut buf = Vec::new();
        io::stdin()
            .read_to_end(&mut buf)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        buf
    } else if Path::new(spec).exists() {
        fs::read(spec).map_err(|e| format!("failed to read {spec}: {e}"))?
    } else {
        spec.as_bytes().to_vec()
    };

    if raw.first() == Some(&0xd2) {
        return Ok(raw);
    }
    if let Ok(text) = std::str::from_utf8(&raw) {
        let trimmed = text.trim();
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(trimmed)
            && let Some(b64) = val.get("bundle_cose_b64").and_then(|v| v.as_str())
        {
            return BASE64
                .decode(b64.trim().as_bytes())
                .map_err(|e| format!("invalid base64 in bundle_cose_b64: {e}"));
        }
        if trimmed.starts_with("v=1;") {
            return parse_pqmail_key_header(trimmed).map_err(|e| e.to_string());
        }
        let compact: String = trimmed
            .chars()
            .filter(|c| !c.is_ascii_whitespace())
            .collect();
        if let Ok(decoded) = BASE64.decode(compact.as_bytes())
            && decoded.first() == Some(&0xd2)
        {
            return Ok(decoded);
        }
    }
    Ok(raw)
}

fn get_opt(args: &[String], flag: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == flag).map(|w| w[1].clone())
}

fn get_all_opts(args: &[String], flag: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + 1 < args.len() {
        if args[i] == flag {
            out.push(args[i + 1].clone());
            i += 2;
        } else {
            i += 1;
        }
    }
    out
}

fn has_flag(args: &[String], flag: &str) -> bool {
    args.iter().any(|a| a == flag)
}

fn cmd_keygen(args: &[String]) -> Result<(), String> {
    let email = get_opt(args, "--email").ok_or("missing --email <address>")?;
    let now = get_opt(args, "--now")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --now"))
        .transpose()?
        .unwrap_or_else(now_unix_secs);
    let ttl = get_opt(args, "--ttl")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --ttl"))
        .transpose()?
        .unwrap_or(90 * 86_400);
    let expiry = now
        .checked_add(ttl)
        .filter(|end| *end > now)
        .ok_or("invalid --ttl")?;
    let id = normalize_smtp(&email).map_err(|e| e.to_string())?;
    let signing = SigningPrivateKey::generate(SigningAlg::CompositeMlDsa65Ed25519)
        .map_err(|e| e.to_string())?;
    let enc = EncryptionPrivateKey::generate(EncryptionAlg::XWing).map_err(|e| e.to_string())?;

    let (mldsa65_seed, ed25519_seed) = match &signing {
        SigningPrivateKey::Composite {
            mldsa65_seed,
            ed25519_seed,
        } => (*mldsa65_seed, *ed25519_seed),
        _ => unreachable!(),
    };
    let xwing_seed = match &enc {
        EncryptionPrivateKey::XWing(s) => *s,
        _ => unreachable!(),
    };

    let payload = KeyBundlePayload {
        address: id.address.clone(),
        bundle_version: 1,
        issued_at: now,
        expires_at: expiry,
        encryption_keys: vec![enc.public_key()],
        signing_keys: vec![
            SigningKeyEntry::unrestricted(signing.public_key(), now, None)
                .map_err(|e| e.to_string())?,
        ],
        prev_bundle_hash: None,
        stable_subject_uri: None,
    };
    let bundle_bytes =
        sign_key_bundle(&payload, &signing, &[], &[], None, false).map_err(|e| e.to_string())?;
    let keyfile = IdentityKeyFile {
        smtp_address: email,
        address: id.address.clone(),
        local_hash: id.local_hash_hex.clone(),
        well_known_path: id.well_known_path(),
        directory_urls: id.directory_urls(),
        bundle_version: 1,
        issued_at: now,
        expires_at: expiry,
        mldsa65_seed_hex: hex::encode(mldsa65_seed),
        ed25519_seed_hex: hex::encode(ed25519_seed),
        xwing_seed_hex: hex::encode(xwing_seed),
        bundle_cose_b64: BASE64.encode(&bundle_bytes),
        pqmail_key_header: format_pqmail_key_header(&bundle_bytes),
    };
    let json = serde_json::to_string_pretty(&keyfile).map_err(|e| e.to_string())?;
    if let Some(out) = get_opt(args, "--out") {
        let mut options = fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        options
            .open(&out)
            .and_then(|mut f| f.write_all(json.as_bytes()))
            .map_err(|e| format!("failed to create {out}: {e}"))?;
        println!(
            "{}",
            serde_json::json!({
                "address": keyfile.address, "well_known_path": keyfile.well_known_path,
                "directory_urls": keyfile.directory_urls,
                "bundle_cose_b64": keyfile.bundle_cose_b64, "pqmail_key_header": keyfile.pqmail_key_header,
            })
        );
    } else {
        println!("{json}");
    }
    Ok(())
}

fn cmd_bundle_verify(args: &[String]) -> Result<(), String> {
    let spec = get_opt(args, "--bundle").ok_or("missing --bundle <file|base64|->")?;
    let now = get_opt(args, "--now")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --now"))
        .transpose()?
        .unwrap_or_else(now_unix_secs);
    let bytes = read_bytes_or_base64(&spec)?;
    let verified =
        verify_key_bundle(&bytes, BundleVerifyOptions::live(now)).map_err(|e| e.to_string())?;
    if let Some(pin_path) = get_opt(args, "--pin") {
        let pin_json = fs::read_to_string(&pin_path)
            .map_err(|e| format!("failed to read pin {pin_path}: {e}"))?;
        let pin: BundlePin =
            serde_json::from_str(&pin_json).map_err(|e| format!("invalid pin JSON: {e}"))?;
        check_bundle_update(&pin, &verified, now, DirectoryProofStatus::None)
            .map_err(|e| e.to_string())?;
    }
    let out = serde_json::json!({
        "address": verified.payload.address,
        "local_hash": verified.identity.local_hash_hex,
        "well_known_path": verified.identity.well_known_path(),
        "directory_urls": verified.identity.directory_urls(),
        "bundle_version": verified.payload.bundle_version,
        "issued_at": verified.payload.issued_at,
        "expires_at": verified.payload.expires_at,
        "payload_sha256_hex": hex::encode(verified.payload_sha256),
        "encryption_kids": verified.payload.encryption_keys.iter().map(|k| hex::encode(k.kid())).collect::<Vec<_>>(),
        "signing_kids": verified.payload.signing_keys.iter().map(|k| hex::encode(k.kid)).collect::<Vec<_>>(),
        "rollover_links": verified.rollover_chain.len(),
        "trust_proof_types": verified.trust_proofs.iter().map(|p| p.proof_type.clone()).collect::<Vec<_>>(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn cmd_profile0_check(args: &[String]) -> Result<(), String> {
    let from = get_opt(args, "--from").ok_or("missing --from <email>")?;
    let header_spec = get_opt(args, "--header").ok_or("missing --header <value|file>")?;
    let header_val = if Path::new(&header_spec).exists() {
        fs::read_to_string(&header_spec)
            .map_err(|e| format!("failed to read {header_spec}: {e}"))?
    } else {
        header_spec
    };
    let now = get_opt(args, "--now")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --now"))
        .transpose()?
        .unwrap_or_else(now_unix_secs);
    let dns_records = get_all_opts(args, "--dns-txt");
    let dns_refs: Vec<&str> = dns_records.iter().map(String::as_str).collect();
    let dns_policy = match (has_flag(args, "--dns-absent"), dns_refs.is_empty()) {
        (true, true) => parse_dns_pqmail_txt(None),
        (false, false) => parse_dns_pqmail_txt(Some(&dns_refs)),
        _ => return Err("supply either --dns-absent or resolved --dns-txt records".to_owned()),
    };
    let http_status = get_opt(args, "--http-status")
        .map(|s| s.parse::<u16>().map_err(|_| "invalid --http-status"))
        .transpose()?;
    let dmarc_pass = has_flag(args, "--dmarc-pass");
    let dkim_valid = has_flag(args, "--dkim-valid");
    let dkim_domain = get_opt(args, "--dkim-domain").unwrap_or_default();
    let dkim_h: Vec<String> = get_opt(args, "--dkim-h")
        .unwrap_or_default()
        .split([':', ','])
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty())
        .collect();
    let dkim = (!dkim_domain.is_empty()).then_some(DkimSummary {
        valid: dkim_valid,
        domain: dkim_domain,
        signed_headers: dkim_h,
    });
    let bundle_bytes = parse_pqmail_key_header(header_val.trim()).map_err(|e| e.to_string())?;
    let verified = verify_key_bundle(&bundle_bytes, BundleVerifyOptions::live(now))
        .map_err(|e| e.to_string())?;
    let outer_from = [from.as_str()];
    let admitted = allow_profile0_header(
        &verified.payload.address,
        &Profile0Context {
            dns_policy,
            http_status,
            already_pinned: false,
            outer_from: &outer_from,
            pqmail_key_header_count: 1,
            dmarc_pass,
            dkim: dkim.as_ref(),
        },
    );
    let out = serde_json::json!({
        "admitted": admitted,
        "address": verified.payload.address,
        "bundle_version": verified.payload.bundle_version,
        "security_tier": if admitted { "pqmail_e2ee_tofu" } else { "rejected" },
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    if !admitted {
        return Err("Profile 0 admission rejected".to_owned());
    }
    Ok(())
}

fn cmd_seal(args: &[String]) -> Result<(), String> {
    let key_path = get_opt(args, "--key").ok_or("missing --key <sender.json>")?;
    let sender_file: IdentityKeyFile = serde_json::from_str(
        &fs::read_to_string(&key_path).map_err(|e| format!("failed to read {key_path}: {e}"))?,
    )
    .map_err(|e| format!("invalid sender keyfile: {e}"))?;
    let signer = sender_file.signing_key()?;
    let now = get_opt(args, "--now")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --now"))
        .transpose()?
        .unwrap_or_else(now_unix_secs);

    let to_addrs = get_all_opts(args, "--to");
    let cc_addrs = get_all_opts(args, "--cc");
    let bcc_addr = get_opt(args, "--bcc");
    let subject = get_opt(args, "--subject").unwrap_or_default();
    let body = get_opt(args, "--body").unwrap_or_default();
    let include_key_header = has_flag(args, "--include-key-header");
    let rec_specs = get_all_opts(args, "--recipient-bundle");
    if rec_specs.is_empty() {
        return Err("at least one --recipient-bundle is required".to_owned());
    }

    let mut targets = Vec::new();
    for spec in &rec_specs {
        let bytes = read_bytes_or_base64(spec)?;
        let verified =
            verify_key_bundle(&bytes, BundleVerifyOptions::live(now)).map_err(|e| e.to_string())?;
        targets.push(RecipientTarget {
            address: verified.payload.address,
            encryption_key: verified.payload.encryption_keys[0].clone(),
        });
    }

    let mut msg_id = [0u8; 16];
    getrandom::fill(&mut msg_id).map_err(|e| format!("OS RNG failure: {e}"))?;
    let rfc_mid = format!("<{}@pqmail.local>", hex::encode(msg_id));

    let mut parts = Vec::new();
    let mut sibling_blobs = Vec::new();
    for (idx, attach_path) in get_all_opts(args, "--attach").iter().enumerate() {
        let data = fs::read(attach_path)
            .map_err(|e| format!("failed to read attachment {attach_path}: {e}"))?;
        let filename = Path::new(attach_path)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("attachment.bin")
            .to_owned();
        if data.len() <= INLINE_THRESHOLD {
            parts.push(MailPart {
                disposition: ContentDisposition::Attachment,
                content_type: "application/octet-stream".to_owned(),
                filename: Some(filename),
                content_id: None,
                data: PartData::Inline(data),
            });
        } else {
            let cid = format!("blob-{idx}.{}@pqmail.local", hex::encode(&msg_id[..6]));
            let (ciphertext, blob_ref) = seal_blob(
                &data,
                AeadAlg::Aes256Gcm,
                MIN_CHUNK_SIZE,
                BlobSource {
                    mime_cid: Some(cid.clone()),
                    https_locators: Vec::new(),
                },
            )
            .map_err(|e| e.to_string())?;
            sibling_blobs.push(MimeBlobPart {
                content_id: cid,
                ciphertext,
            });
            parts.push(MailPart {
                disposition: ContentDisposition::Attachment,
                content_type: "application/octet-stream".to_owned(),
                filename: Some(filename),
                content_id: None,
                data: PartData::Blob(Box::new(blob_ref)),
            });
        }
    }

    let to_mailboxes: Vec<MailboxAddr> = to_addrs
        .iter()
        .map(|addr| {
            let id = normalize_smtp(addr).map_err(|e| e.to_string())?;
            MailboxAddr::new(id.address, None).map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;
    let cc_mailboxes: Vec<MailboxAddr> = cc_addrs
        .iter()
        .map(|addr| {
            let id = normalize_smtp(addr).map_err(|e| e.to_string())?;
            MailboxAddr::new(id.address, None).map_err(|e| e.to_string())
        })
        .collect::<Result<_, _>>()?;
    let bcc_mailbox = bcc_addr
        .as_deref()
        .map(|addr| {
            let id = normalize_smtp(addr).map_err(|e| e.to_string())?;
            MailboxAddr::new(id.address, None).map_err(|e| e.to_string())
        })
        .transpose()?;

    let manifest = PQMailManifest {
        msg_id,
        rfc5322_message_id: rfc_mid.clone(),
        from: MailboxAddr::new(sender_file.address.clone(), None).map_err(|e| e.to_string())?,
        to: to_mailboxes,
        cc: cc_mailboxes,
        bcc: bcc_mailbox,
        sender: None,
        reply_to: Vec::new(),
        subject,
        date_ms: now.saturating_mul(1000),
        tz_offset_min: Some(0),
        in_reply_to: None,
        references: Vec::new(),
        text_plain: Some(body),
        text_html: None,
        parts,
        extra_headers: BTreeMap::new(),
        structured_parts: Vec::new(),
    };
    let (envelope_bytes, _mek) = seal_envelope(
        &manifest,
        &signer,
        &SignManifestOptions {
            iat: now,
            ..Default::default()
        },
        &targets,
        AeadAlg::Aes256Gcm,
    )
    .map_err(|e| e.to_string())?;

    let outer_to = if to_addrs.is_empty() {
        "undisclosed-recipients:;".to_owned()
    } else {
        to_addrs.join(", ")
    };
    let outer_cc = (!cc_addrs.is_empty()).then(|| cc_addrs.join(", "));
    let eml = build_pqmail_mime(&BuildPqmailMime {
        outer_from: &format!("<{}>", sender_file.smtp_address),
        outer_to: &outer_to,
        outer_cc: outer_cc.as_deref(),
        outer_date: &format_rfc5322_utc(now),
        outer_message_id: &rfc_mid,
        pqmail_key_header: include_key_header.then_some(sender_file.pqmail_key_header.as_str()),
        envelope_bytes: &envelope_bytes,
        sibling_blobs: &sibling_blobs,
    })
    .map_err(|e| e.to_string())?;

    if let Some(out) = get_opt(args, "--out") {
        fs::write(&out, &eml).map_err(|e| format!("failed to write {out}: {e}"))?;
    } else {
        print!("{eml}");
    }
    Ok(())
}

fn cmd_open(args: &[String]) -> Result<(), String> {
    let key_path = get_opt(args, "--key").ok_or("missing --key <recipient.json>")?;
    let rec_file: IdentityKeyFile = serde_json::from_str(
        &fs::read_to_string(&key_path).map_err(|e| format!("failed to read {key_path}: {e}"))?,
    )
    .map_err(|e| format!("invalid recipient keyfile: {e}"))?;
    let enc_key = rec_file.encryption_key()?;
    let sender_spec =
        get_opt(args, "--sender-bundle").ok_or("missing --sender-bundle <file|b64>")?;
    let in_path = get_opt(args, "--in").ok_or("missing --in <file.eml|->")?;
    let now = get_opt(args, "--now")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --now"))
        .transpose()?
        .unwrap_or_else(now_unix_secs);
    let evidence_time = get_opt(args, "--evidence-time")
        .map(|s| s.parse::<i64>().map_err(|_| "invalid --evidence-time"))
        .transpose()?;

    let sender_bytes = read_bytes_or_base64(&sender_spec)?;
    let bundle_opts = if evidence_time.is_some() {
        BundleVerifyOptions::historical(now)
    } else {
        BundleVerifyOptions::live(now)
    };
    let sender_bundle = verify_key_bundle(&sender_bytes, bundle_opts).map_err(|e| e.to_string())?;

    let raw_eml = if in_path == "-" {
        let mut s = String::new();
        io::stdin()
            .read_to_string(&mut s)
            .map_err(|e| format!("stdin read failed: {e}"))?;
        s
    } else {
        fs::read_to_string(&in_path).map_err(|e| format!("failed to read {in_path}: {e}"))?
    };

    let mut verify_opts = ManifestVerifyOptions::live_with_ai(now);
    verify_opts.evidence_time = evidence_time;

    let opened = open_pqmail_mime(
        &raw_eml,
        &rec_file.address,
        &enc_key,
        &sender_bundle,
        verify_opts,
    )
    .map_err(|e| e.to_string())?;

    let m = &opened.opened.verified.manifest;
    let mut attachments = Vec::new();
    for part in &m.parts {
        let bytes = match &part.data {
            PartData::Inline(b) => Some(b.clone()),
            PartData::Blob(bref) => bref
                .source
                .mime_cid
                .as_ref()
                .and_then(|cid| opened.decrypted_blobs.get(cid).cloned()),
        };
        if let Some(data) = bytes {
            attachments.push(serde_json::json!({
                "filename": part.filename,
                "content_type": part.content_type,
                "size": data.len(),
                "sha256_hex": hex::encode(Sha256::digest(&data)),
                "data_b64": BASE64.encode(&data),
            }));
        }
    }

    let out = serde_json::json!({
        "from": m.from.uri,
        "to": m.to.iter().map(|a| a.uri.clone()).collect::<Vec<_>>(),
        "cc": m.cc.iter().map(|a| a.uri.clone()).collect::<Vec<_>>(),
        "bcc": m.bcc.as_ref().map(|a| a.uri.clone()),
        "is_bcc_copy": m.bcc.is_some(),
        "subject": m.subject,
        "text_plain": m.text_plain,
        "attachments": attachments,
        "ai_attribution": {
            "subject_kind": format!("{:?}", opened.opened.verified.ai_attribution.subject_kind),
            "delegation_ref_hex": opened.opened.verified.ai_attribution.delegation_ref.map(hex::encode),
        },
        "structured_parts_count": m.structured_parts.len(),
    });
    println!(
        "{}",
        serde_json::to_string_pretty(&out).map_err(|e| e.to_string())?
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        eprintln!("Usage: pqmail <keygen|bundle-verify|profile0-check|seal|open> [options]");
        std::process::exit(2);
    }
    let res = match args[1].as_str() {
        "keygen" => cmd_keygen(&args[2..]),
        "bundle-verify" => cmd_bundle_verify(&args[2..]),
        "profile0-check" => cmd_profile0_check(&args[2..]),
        "seal" => cmd_seal(&args[2..]),
        "open" => cmd_open(&args[2..]),
        other => Err(format!("unknown subcommand: {other}")),
    };
    if let Err(err) = res {
        eprintln!("pqmail error: {err}");
        std::process::exit(1);
    }
}
