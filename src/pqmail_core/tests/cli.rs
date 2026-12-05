#![cfg(feature = "cli")]

use pqmail_core::identity::normalize_smtp;
use serde_json::{Value, json};
use std::process::Command;

#[test]
fn default_keygen_includes_ordered_directory_urls() {
    let address = "Alice@Example.ORG";
    let output = Command::new(env!("CARGO_BIN_EXE_pqmail"))
        .args(["keygen", "--email", address])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );

    let keyfile: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        keyfile["directory_urls"],
        json!(normalize_smtp(address).unwrap().directory_urls())
    );
}
