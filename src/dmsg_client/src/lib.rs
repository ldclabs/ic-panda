#![doc = include_str!("../README.md")]
#![warn(missing_docs)]

pub mod account;
pub mod agent;
pub mod agents;
pub mod approval;
pub mod approval_key;
pub mod attest;
pub mod audit;
pub mod cache;
#[cfg(test)]
mod cache_tests;
pub mod certified;
pub mod channel;
pub mod channel_log;
pub mod client;
pub mod cloud;
pub mod codec;
pub mod commerce;
pub mod config;
pub mod connect;
pub mod contacts;
pub mod content;
pub mod crypto;
pub mod device_meta;
pub mod diagnostic;
pub mod display;
#[cfg(test)]
mod display_tests;
mod downloads;
mod draft_checkpoint;
pub mod drafts;
pub mod email;
pub mod engine;
pub mod enrollment;
pub mod evidence;
pub mod feedback;
pub mod files;
pub mod handle;
pub mod hardware;
pub mod hint_channel;
pub mod hold;
pub mod host;
pub mod ic;
pub mod inbox;
pub mod journal;
mod kdf;
#[cfg(feature = "desktop")]
pub mod legacy;
#[cfg(feature = "desktop")]
pub mod legacy_proof;
pub mod letters;
pub mod library;
pub mod local;
pub mod local_frame;
pub mod login;
#[cfg(feature = "desktop")]
pub mod mail_push;
#[cfg(feature = "desktop")]
pub mod mcp_events;
#[cfg(feature = "desktop")]
pub mod migration;
pub mod moved;
pub mod nearby;
pub mod notifications;
pub mod outbox;
pub mod pairing;
/// First-party Passkey login and shared on-demand renewal.
pub mod passkey;
pub mod payer;
mod pending;
pub mod pqc;
pub mod preview;
pub mod principal;
pub mod qr;
pub mod recovery;
pub mod recovery_watch;
pub mod retry;
pub mod root;
pub mod safety;
pub mod search;
pub mod secrets;
pub mod secure;
pub mod security;
pub mod snapshot;
pub mod store;
pub mod succession;
pub mod sync;
pub mod transfer;
mod transport;
pub mod updates;
pub mod upload;
pub mod vault;
pub mod wallet;
pub mod workspace;

pub use client::{Client, InFlight, SessionState, Status};
use dmsg_types::Error;

/// The current time in Unix milliseconds.
pub fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as u64)
}

/// A file system failure of the device's storage.
pub(crate) fn storage(error: std::io::Error) -> Error {
    diagnostic::Diagnostic::io("storage", &error).emit();
    Error::Unavailable(format!("storage: {error}"))
}

/// The code of a payer whose ledger balance cannot cover a transfer. The
/// ledger's typed refusal becomes `InvalidInput`, so the client tags this
/// one with a stable code in its diagnostic.
pub(crate) const INSUFFICIENT_FUNDS: &str = "INSUFFICIENT_FUNDS";

/// A payer balance that does not cover the amount and the network fee.
pub(crate) fn insufficient_funds() -> Error {
    Error::InvalidInput(format!(
        "{INSUFFICIENT_FUNDS}: the payer's balance does not cover the amount and the network fee"
    ))
}

/// The code of a certificate this device's clock puts out of date.
const CLOCK_SKEW: &str = "CLOCK_SKEW";

/// The network answered with a genuine certificate that is not from now by
/// this device's clock.
pub(crate) fn clock_skew() -> Error {
    Error::Unavailable(CLOCK_SKEW.into())
}

/// An error's variant name in `SCREAMING_SNAKE_CASE`, as the daemon and the
/// status report it; a tagged client failure keeps its own code.
pub fn error_code(error: &Error) -> String {
    if transport::retry_after(error).is_some() {
        return "SYNC_BUSY".into();
    }
    if let Error::InvalidInput(code) = error
        && matches!(
            code.as_str(),
            "RESPONSE_TOO_LARGE"
                | "REQUEST_TOO_LARGE"
                | "EMAIL_BODY_EVICTED"
                | "EMAIL_RECIPIENT_KEY_MISSING"
                | "EMAIL_RECIPIENT_INVALID"
                | "EMAIL_RECIPIENT_NOT_FOUND"
                | "EMAIL_RECIPIENT_HANDLE_CHANGED"
                | "EMAIL_RECIPIENT_RESET"
                | "EMAIL_RECIPIENT_BLOCKED"
                | "EMAIL_RECIPIENT_PLAN_CHANGED"
                | "EMAIL_SENDER_REQUIRED"
                | "EMAIL_OUTBOUND_PLAN_REQUIRED"
                | "EMAIL_OUTBOUND_REFUSED"
                | "EMAIL_TOO_LARGE"
                | "FEEDBACK_LEGACY_PENDING_CONTACT"
                | "LOCAL_ACCOUNT_ONLY"
                | "LOCAL_UNLOCK_FAILED"
                | "KDF_BUSY"
                | "LOCAL_PASSWORD_LENGTH"
                | "LOCAL_PASSWORD_REQUIRED"
                | "LOCAL_HARDWARE_UNAVAILABLE"
                | "LOCAL_HARDWARE_LOST"
                | "PROMO_UNAVAILABLE"
                | "PROMO_PENDING"
                | "PROMO_EXHAUSTED"
                | "PROMO_INELIGIBLE"
                | "PROMO_ALREADY_CLAIMED"
                | "PROMO_ACCOUNT_TOO_OLD"
                | "PROMO_ACTIVE_PLAN"
                | "PROMO_ACTIVE_PAID_PLAN"
                | "PROMO_ACTIVE_GRANT"
                | "PROMO_EXPIRED"
                | "PROMO_PAUSED"
                | "PROMO_PURCHASE_PENDING"
                | "PROMO_CAPACITY"
        )
    {
        return code.clone();
    }
    if let Error::Unavailable(message) = error
        && cfg!(target_os = "macos")
        && message.starts_with("credential store: ")
    {
        return "KEYCHAIN_UNAVAILABLE".into();
    }
    if let Error::Unavailable(message) = error
        && (message.starts_with("storage: ") || message == "corrupt record")
    {
        return "LOCAL_STORAGE_UNAVAILABLE".into();
    }
    if *error == clock_skew() {
        return CLOCK_SKEW.into();
    }
    if let Error::Unavailable(message) = error
        && message.starts_with("network: ")
    {
        return "NETWORK_UNAVAILABLE".into();
    }
    if let Error::InvalidInput(message) = error
        && message
            .strip_prefix(INSUFFICIENT_FUNDS)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(':'))
    {
        return INSUFFICIENT_FUNDS.into();
    }
    if let Error::InvalidInput(message) = error
        && (crate::secrets::ERROR_CODES.contains(&message.as_str())
            || message == crate::approval_key::APPROVAL_KEY_REQUIRED)
    {
        return message.clone();
    }
    let name = format!("{error:?}");
    let name = name.split('(').next().unwrap_or_default();
    let mut code = String::new();
    for (i, c) in name.chars().enumerate() {
        if c.is_uppercase() && i > 0 {
            code.push('_');
        }
        code.push(c.to_ascii_uppercase());
    }
    code
}

#[cfg(test)]
mod agent_tests;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(test)]
mod vectors;

#[cfg(test)]
mod error_tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn keychain_access_has_a_distinct_wire_code() {
        assert_eq!(
            error_code(&Error::Unavailable(
                "credential store: access failed".into()
            )),
            "KEYCHAIN_UNAVAILABLE"
        );
        assert_eq!(
            error_code(&Error::Unavailable("secure enclave".into())),
            "UNAVAILABLE"
        );
    }

    #[test]
    fn passkey_session_capacity_has_a_distinct_wire_code() {
        assert_eq!(
            error_code(&Error::SessionLimitExceeded),
            "SESSION_LIMIT_EXCEEDED"
        );
        assert_eq!(error_code(&Error::QuotaExceeded), "QUOTA_EXCEEDED");
    }

    #[test]
    fn a_fundless_payer_keeps_its_code() {
        assert_eq!(
            insufficient_funds().to_string(),
            format!(
                "InvalidInput: {INSUFFICIENT_FUNDS}: the payer's balance does not cover the amount and the network fee"
            )
        );
        assert_eq!(error_code(&insufficient_funds()), INSUFFICIENT_FUNDS);
        assert_eq!(
            error_code(&Error::InvalidInput(format!(
                "{INSUFFICIENT_FUNDS}: balance 0"
            ))),
            INSUFFICIENT_FUNDS
        );
        assert_eq!(
            error_code(&Error::InvalidInput("other: detail".into())),
            "INVALID_INPUT"
        );
        assert_eq!(
            error_code(&Error::InvalidInput("INSUFFICIENT_FUNDS_EXTRA".into())),
            "INVALID_INPUT"
        );
    }
}
