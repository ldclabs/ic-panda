#![doc = include_str!("../README.md")]
#![warn(missing_docs)]
mod codec;
mod handle;
mod requests;
pub use codec::*;
pub use handle::*;
pub use requests::*;
/// Android installation proof commitments; verification remains server-side.
pub mod android;
/// Application-action profile, registered command schemas and admission checks.
pub mod app_action;
pub mod app_store;
/// Google Play account and receipt bindings, independent of Apple transactions.
pub mod google_play;
mod signing;
pub use signing::*;

mod identity;
pub use identity::*;
mod hardware;
pub use hardware::*;
mod pqc;
pub use pqc::*;
mod receipt;
pub use receipt::*;

/// Agent Delegation hosted-controller policy and principal documents.
pub mod agent;
pub mod billing;
pub mod membership;

/// Third-party authentication, signing and subscription contracts.
pub mod integration;

/// Independent verification of dedicated third-party IC authentication proofs.
pub mod authentication;

/// dmsg-login/1 request and callback checks.
pub mod login;

/// First-party Passkey registration and assertion verification.
pub mod passkey;

/// dmsg-connect/1 digests, sealing contexts and structural checks.
pub mod connect;

#[cfg(test)]
extern crate self as dmsg_protocol;

/// Pure operational v2 money and product-contract rules.
pub mod commerce_v2;

/// Shared product-side interval reservation and contract CAS.
pub mod product_book;

/// `dmsg-wallet/1` commitments, policy, addresses and cosigner verification.
pub mod wallet;

/// `dmsg-email/1` post-quantum email descriptors, daily sender signatures, and commitments.
pub mod email;

/// ICP certified-state `trust-proof` adapter (`pqmail-icp-state/1`) for `PQMail/1`.
pub mod pqmail_icp;

/// Offline COSE master-key pins for deployment tooling.
#[cfg(feature = "cose-pins")]
pub mod cose_pins;
