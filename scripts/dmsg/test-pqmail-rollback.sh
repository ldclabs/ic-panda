#!/usr/bin/env bash
# Read a workspace written by the current sender/MX integration test with the actual pre-PQMail client.
set -euo pipefail
cd "$(dirname "$0")/../.."
baseline=895c0ceca3f9e0056690edbc38a95a246b1de5b4
scratch=$(mktemp -d "${TMPDIR:-/tmp}/dmsg-pqmail-rollback.XXXXXXXX")
trap 'rm -rf -- "$scratch"' EXIT
mkdir "$scratch/beta" "$scratch/mailbox"
git archive "$baseline" Cargo.lock Cargo.toml rust-toolchain.toml .cargo src tests examples | tar -x -C "$scratch/beta"
mkdir -p "$scratch/beta/src/dmsg_client/tests"
export DMSG_PQMAIL_ROLLBACK_FIXTURE="$scratch/mailbox"
cargo test --locked --profile mobile -p dmsg_client --lib email::delivery_tests::profile0_rotated_mail_survives_smtp_and_sent_sync -- --exact

cat > "$scratch/beta/src/dmsg_client/tests/pqmail_rollback_reader.rs" <<'RUST'
#[test]
fn released_reader_opens_cached_smtp_and_pqmail() {
    use dmsg_client::email::EmailSecurityTier;
    let dir = std::env::var_os("DMSG_PQMAIL_ROLLBACK_FIXTURE").unwrap();
    let client = dmsg_client::testing::reopen_fixture(std::path::Path::new(&dir)).unwrap();
    let rows = client.emails_list(Some("inbox")).unwrap();
    assert_eq!(rows.len(), 2);
    let ordinary = client.email_get_local(&"44".repeat(32), false).unwrap();
    assert_eq!(ordinary.summary.subject, "Ordinary");
    assert!(ordinary.text.contains("Ordinary body"));
    let encrypted = client.email_get_local(&"22".repeat(32), false).unwrap();
    assert_eq!(encrypted.summary.subject, "Rotation");
    assert_eq!(encrypted.text, "Delivered");
    assert_eq!(encrypted.attachments[0].size, 65_536);
    assert_eq!(encrypted.summary.security_tier, EmailSecurityTier::ExternalPlain);
    assert!(encrypted.summary.to.is_empty() && encrypted.cc.is_empty());
}
RUST

# Share this checkout's dependency build cache even though the archived sources move each run.
build_dir=$(cargo metadata --no-deps --format-version 1 | python3 -c 'import json,sys; m=json.load(sys.stdin); print(m.get("build_directory") or m["target_directory"])')
cd "$scratch/beta"
CARGO_BUILD_BUILD_DIR="$build_dir" cargo test --locked --profile mobile -p dmsg_client --features testing --test pqmail_rollback_reader
