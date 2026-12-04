//! Wave 4 (`T4-1`) bidirectional clean-room interoperability test between:
//! - The standalone, 100% vendor-neutral `pqmail` reference CLI binary (`pqmail_core --features cli`), and
//! - `dmsg_client` (`@dmsg.net` mailbox + Profile 0 cold-start + RFC 2387 chunked attachments + isolated Bcc).

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use dmsg_client::email::{EmailSecurityTier, PQMAIL_DEFAULT_BUNDLE_TTL_SECS};
use dmsg_client::testing::{TempDir, unlocked};
use pqmail_core::{
    bundle::{BundleVerifyOptions, verify_key_bundle},
    discovery::{DkimSummary, DnsPqmailPolicy},
};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::process::Command;

fn pqmail_bin_path() -> PathBuf {
    if let Some(explicit) = std::env::var_os("PQMAIL_BIN") {
        return PathBuf::from(explicit);
    }
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("workspace root");
    let meta_out = Command::new("cargo")
        .args(["metadata", "--no-deps", "--format-version", "1"])
        .current_dir(workspace_root)
        .output()
        .expect("cargo metadata");
    assert!(meta_out.status.success(), "cargo metadata failed");
    let meta: serde_json::Value = serde_json::from_slice(&meta_out.stdout).expect("metadata json");
    let target_dir = PathBuf::from(
        meta["target_directory"]
            .as_str()
            .expect("target_directory"),
    );
    let candidate = target_dir.join("mobile").join("pqmail");
    if candidate.exists() {
        return candidate;
    }

    let build = Command::new("cargo")
        .args([
            "build",
            "--profile",
            "mobile",
            "-p",
            "pqmail_core",
            "--features",
            "cli",
            "--bin",
            "pqmail",
        ])
        .current_dir(workspace_root)
        .status()
        .expect("build pqmail binary");
    assert!(build.success(), "failed to build standalone pqmail CLI");
    candidate
}

fn run_pqmail(bin: &PathBuf, args: &[&str]) -> String {
    let out = Command::new(bin)
        .args(args)
        .output()
        .expect("run pqmail CLI");
    assert!(
        out.status.success(),
        "pqmail {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).expect("utf8 stdout")
}

#[test]
fn cleanroom_external_cli_and_dmsg_client_bidirectional_interop() {
    let bin = pqmail_bin_path();
    let dir = tempfile::tempdir().expect("tempdir");
    let now: i64 = (dmsg_client::now_ms() / 1000) as i64;
    let now_s = now.to_string();

    // 1. External Gmail user generates a PQMail/1 identity with the standalone clean-room CLI.
    let gmail_key_path = dir.path().join("alice-gmail.json");
    let gmail_key_str = gmail_key_path.to_str().unwrap();
    let keygen_out = run_pqmail(
        &bin,
        &[
            "keygen",
            "--email",
            "alice@gmail.com",
            "--now",
            &now_s,
            "--out",
            gmail_key_str,
        ],
    );
    let gmail_json: serde_json::Value = serde_json::from_str(&keygen_out).expect("keygen json");
    let gmail_header = gmail_json["pqmail_key_header"]
        .as_str()
        .expect("pqmail_key_header");
    let gmail_bundle_b64 = gmail_json["bundle_cose_b64"]
        .as_str()
        .expect("bundle_cose_b64");
    let gmail_bundle_bytes = BASE64.decode(gmail_bundle_b64).expect("decode gmail bundle");

    // 2. Standalone CLI verifies Profile 0 cold-start admission for Gmail (absent _pqmail + DKIM/DMARC).
    let p0_out = run_pqmail(
        &bin,
        &[
            "profile0-check",
            "--from",
            "alice@gmail.com",
            "--header",
            gmail_header,
            "--dmarc-pass",
            "--dkim-valid",
            "--dkim-domain",
            "gmail.com",
            "--dkim-h",
            "from:to:subject:pqmail-key",
            "--now",
            &now_s,
        ],
    );
    let p0_json: serde_json::Value = serde_json::from_str(&p0_out).expect("profile0 json");
    assert_eq!(p0_json["admitted"], serde_json::Value::Bool(true));
    assert_eq!(p0_json["security_tier"], "pqmail_e2ee_tofu");

    // 3. dMsg user (bob@dmsg.net) accepts Alice's Profile 0 header and pins her key as TOFU.
    let bob_dir = TempDir::new();
    let mut bob = unlocked(&bob_dir.0, false, None);
    bob.ensure_email_key_ring(false)
        .expect("bob ensure_email_key_ring");

    let dkim = DkimSummary {
        valid: true,
        domain: "gmail.com".to_owned(),
        signed_headers: vec!["from".to_owned(), "pqmail-key".to_owned()],
    };
    let alice_pin = bob
        .pqmail_accept_profile0_header(
            gmail_header,
            "alice@gmail.com",
            DnsPqmailPolicy::Absent,
            None,
            1,
            true,
            Some(&dkim),
            now,
        )
        .expect("bob accepts gmail Profile 0 header");
    assert!(!alice_pin.verified);
    let alice_verified = verify_key_bundle(&gmail_bundle_bytes, BundleVerifyOptions::live(now))
        .expect("verify alice gmail bundle");
    assert_eq!(alice_verified.payload.address, "mailto:alice@gmail.com");

    // 4. Bob exports his @dmsg.net directory key bundle and the clean-room CLI verifies it.
    let bob_bundle = bob
        .export_pqmail_key_bundle(
            "bob@dmsg.net",
            PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
            None,
            None,
            &[],
        )
        .expect("bob export bundle");
    let bob_bundle_bytes = BASE64
        .decode(&bob_bundle.bundle_cose_b64)
        .expect("decode bob bundle");
    let bob_bundle_path = dir.path().join("bob-dmsg.bundle");
    std::fs::write(&bob_bundle_path, &bob_bundle_bytes).expect("write bob bundle");
    let bob_bundle_str = bob_bundle_path.to_str().unwrap();
    let verify_out = run_pqmail(
        &bin,
        &["bundle-verify", "--bundle", bob_bundle_str, "--now", &now_s],
    );
    let verify_json: serde_json::Value = serde_json::from_str(&verify_out).expect("verify json");
    assert_eq!(verify_json["address"], "mailto:bob@dmsg.net");
    assert_eq!(verify_json["bundle_version"], 1);

    // 5. Direction A (dmsg_client -> clean-room CLI): Bob replies to alice@gmail.com with a >64 KiB chunked attachment.
    let large_reply_bytes: Vec<u8> = (0..90_000u32).map(|i| ((i * 31) & 0xff) as u8).collect();
    let large_reply_sha = hex::encode(Sha256::digest(&large_reply_bytes));
    let copies = bob
        .seal_pqmail_batch(
            "bob@dmsg.net",
            Some("Bob"),
            &[(
                "alice@gmail.com".to_owned(),
                alice_verified.payload.encryption_keys[0].clone(),
            )],
            &[],
            &[],
            "Re: Profile 0 Cold Start",
            "Encrypted reply from dmsg_client to external clean-room CLI!",
            None,
            &[(
                "report-90k.bin",
                "application/octet-stream",
                &large_reply_bytes,
            )],
            &[],
            Some(&bob_bundle.pqmail_key_header),
            None,
            &[],
        )
        .expect("bob seal_pqmail_batch");
    assert_eq!(copies.len(), 1);
    assert_eq!(copies[0].sibling_blobs.len(), 1);

    let reply_eml_path = dir.path().join("bob-to-alice.eml");
    std::fs::write(&reply_eml_path, &copies[0].raw_eml).expect("write reply eml");
    let opened_by_cli = run_pqmail(
        &bin,
        &[
            "open",
            "--key",
            gmail_key_str,
            "--sender-bundle",
            bob_bundle_str,
            "--in",
            reply_eml_path.to_str().unwrap(),
            "--now",
            &now_s,
        ],
    );
    let cli_msg: serde_json::Value = serde_json::from_str(&opened_by_cli).expect("cli open json");
    assert_eq!(cli_msg["from"], "mailto:bob@dmsg.net");
    assert_eq!(cli_msg["subject"], "Re: Profile 0 Cold Start");
    assert_eq!(
        cli_msg["text_plain"],
        "Encrypted reply from dmsg_client to external clean-room CLI!"
    );
    assert_eq!(cli_msg["attachments"][0]["filename"], "report-90k.bin");
    assert_eq!(cli_msg["attachments"][0]["size"], 90_000);
    assert_eq!(cli_msg["attachments"][0]["sha256_hex"], large_reply_sha);

    // 6. Direction B (clean-room CLI -> dmsg_client): Alice seals an isolated Bcc message with a >64 KiB chunked attachment to bob@dmsg.net!
    let ext_attach_bytes: Vec<u8> = (0..82_000u32)
        .map(|i| ((i * 17 + 5) & 0xff) as u8)
        .collect();
    let ext_attach_sha = hex::encode(Sha256::digest(&ext_attach_bytes));
    let ext_attach_path = dir.path().join("invoice-82k.bin");
    std::fs::write(&ext_attach_path, &ext_attach_bytes).expect("write ext attach");
    let ext_eml_path = dir.path().join("alice-to-bob-bcc.eml");
    run_pqmail(
        &bin,
        &[
            "seal",
            "--key",
            gmail_key_str,
            "--bcc",
            "bob@dmsg.net",
            "--recipient-bundle",
            bob_bundle_str,
            "--subject",
            "Clean-Room Bcc with Chunked Attachment",
            "--body",
            "Hello Bob via standalone PQMail/1 CLI!",
            "--attach",
            ext_attach_path.to_str().unwrap(),
            "--include-key-header",
            "--now",
            &now_s,
            "--out",
            ext_eml_path.to_str().unwrap(),
        ],
    );
    let ext_eml = std::fs::read_to_string(&ext_eml_path).expect("read ext eml");
    let opened_by_dmsg = bob
        .open_pqmail_mime_message(
            &ext_eml,
            "bob@dmsg.net",
            &alice_verified,
            false,
            now,
            None,
        )
        .expect("bob opens clean-room CLI message");
    assert_eq!(
        opened_by_dmsg.security_tier,
        EmailSecurityTier::PqmailE2eeTofu
    );
    assert_eq!(
        opened_by_dmsg.subject,
        "Clean-Room Bcc with Chunked Attachment"
    );
    assert_eq!(
        opened_by_dmsg.text,
        "Hello Bob via standalone PQMail/1 CLI!"
    );
    assert!(opened_by_dmsg.is_bcc_copy);
    assert_eq!(opened_by_dmsg.attachments.len(), 1);
    assert_eq!(opened_by_dmsg.attachments[0].filename, "invoice-82k.bin");
    assert_eq!(opened_by_dmsg.attachments[0].size, 82_000);
    assert_eq!(opened_by_dmsg.attachments[0].sha256, ext_attach_sha);
}
