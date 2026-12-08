#![doc = include_str!("../README.md")]
//! Implementation support for the reference ICP canisters. Not a wire protocol.
pub mod admin;
#[cfg(any(feature = "full", feature = "cose"))]
mod budget;
#[cfg(any(feature = "full", feature = "directory", feature = "membership"))]
pub mod cert_map;
#[cfg(any(
    feature = "full",
    feature = "directory",
    feature = "handle",
    feature = "membership"
))]
mod certified;
#[cfg(any(feature = "full", feature = "handle"))]
pub mod ledger;
#[cfg(any(feature = "full", feature = "handle"))]
pub mod name_tree;
#[cfg(any(feature = "full", feature = "handle"))]
pub mod stable_types;
pub mod storage;
#[cfg(any(feature = "full", feature = "cose"))]
pub use budget::Budget;
#[cfg(any(
    feature = "full",
    feature = "directory",
    feature = "handle",
    feature = "membership"
))]
pub use certified::{
    MAX_CERTIFIED_RESPONSE_BYTES, certified_batch, certified_batch_encoded, query_certificate,
};
#[cfg(any(feature = "full", feature = "handle", feature = "membership"))]
mod calls;
#[cfg(any(feature = "full", feature = "handle", feature = "membership"))]
pub use calls::{CallFailure, call, call_classified};

/// Retained executions (attestations and recovery derivations) per account.
pub const WINDOW: usize = 64;
/// Daily attestation ceiling a user home may record for one account; an
/// account policy may choose less. Results stay retained for a day, so the
/// window already bounds a day's executions.
pub const FORMAL_DAILY_EXECUTIONS: u32 = WINDOW as u32;
