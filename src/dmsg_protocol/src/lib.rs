#![cfg_attr(feature = "full", doc = include_str!("../README.md"))]
#![cfg_attr(
    not(feature = "full"),
    doc = "Shared dMsg protocol primitives for canisters."
)]
#![warn(missing_docs)]
mod codec;
#[cfg(any(
    feature = "full",
    feature = "cose",
    feature = "directory",
    feature = "handle",
    feature = "membership"
))]
mod cose;
#[cfg(any(feature = "full", feature = "handle"))]
mod handle;
#[cfg(feature = "full")]
mod requests;
pub use codec::*;
#[cfg(any(feature = "full", feature = "cose"))]
pub use cose::{CoseInitExt, content_root_context};
#[cfg(any(feature = "full", feature = "handle"))]
pub use handle::*;
#[cfg(feature = "full")]
pub use requests::*;
/// Android installation proof commitments; verification remains server-side.
#[cfg(feature = "full")]
pub mod android;
/// Application-action profile, registered command schemas and admission checks.
#[cfg(feature = "full")]
pub mod app_action;
#[cfg(feature = "full")]
pub mod app_store;
/// Google Play account and receipt bindings, independent of Apple transactions.
#[cfg(feature = "full")]
pub mod google_play;
#[cfg(feature = "full")]
mod signing;
/// Stripe subscription and contract segment identities.
#[cfg(feature = "full")]
pub mod stripe;
#[cfg(feature = "full")]
pub use signing::*;

#[cfg(any(
    feature = "full",
    feature = "cose",
    feature = "directory",
    feature = "handle",
    feature = "membership"
))]
mod identity;
#[cfg(any(
    feature = "full",
    feature = "cose",
    feature = "directory",
    feature = "handle",
    feature = "membership"
))]
pub use identity::*;
#[cfg(feature = "full")]
mod hardware;
#[cfg(feature = "full")]
pub use hardware::*;
#[cfg(feature = "full")]
mod pqc;
#[cfg(feature = "full")]
pub use pqc::*;
#[cfg(feature = "full")]
mod receipt;
#[cfg(feature = "full")]
pub use receipt::*;

/// Agent Delegation hosted-controller policy and principal documents.
#[cfg(any(feature = "full", feature = "directory"))]
pub mod agent;
/// User-home routing subset exposed when building with `cose`, `handle`, or `membership` without `full` or `directory`.
#[cfg(all(
    any(feature = "cose", feature = "handle", feature = "membership"),
    not(any(feature = "full", feature = "directory"))
))]
pub mod agent {
    pub use crate::cose::{
        MAX_USER_HOMES, account_allocator_digest, account_home, allocated_by, check_user_home,
        is_account_home, validate_user_homes,
    };
}
#[cfg(feature = "full")]
pub mod billing;
#[cfg(any(feature = "full", feature = "membership"))]
pub mod membership;

/// Third-party authentication, signing and subscription contracts.
#[cfg(any(feature = "full", feature = "membership"))]
pub mod integration;

/// Independent verification of dedicated third-party IC authentication proofs.
#[cfg(feature = "full")]
pub mod authentication;

/// dmsg-login/1 request and callback checks.
#[cfg(feature = "full")]
pub mod login;

/// First-party Passkey registration and assertion verification.
pub mod passkey;

/// dmsg-connect/1 digests, sealing contexts and structural checks.
#[cfg(feature = "full")]
pub mod connect;

#[cfg(test)]
extern crate self as dmsg_protocol;

/// Pure operational v2 money and product-contract rules.
#[cfg(any(feature = "full", feature = "membership"))]
pub mod commerce_v2;

/// Shared product-side interval reservation and contract CAS.
#[cfg(feature = "full")]
pub mod product_book;

/// `dmsg-wallet/1` commitments, policy, addresses and cosigner verification.
#[cfg(feature = "full")]
pub mod wallet;

/// `dmsg-email/1` post-quantum email descriptors, daily sender signatures, and commitments.
#[cfg(feature = "full")]
pub mod email;

/// Offline COSE master-key pins for deployment tooling.
#[cfg(feature = "cose-pins")]
pub mod cose_pins;
