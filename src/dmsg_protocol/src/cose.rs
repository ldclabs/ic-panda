//! Shared user-home routing and COSE deployment validation.
//!
//! Exposed under the lightweight `cose` feature (and `full`) so `dmsg_cose`
//! builds without unrelated signing, ledger, or HTTP certification crates.
use crate::{authenticated, digest};
#[cfg(any(feature = "full", feature = "cose"))]
use crate::{canonical, identity::validate_namespace};
use candid::Principal;
#[cfg(any(feature = "full", feature = "cose"))]
use dmsg_types::cose::CoseInit;
use dmsg_types::*;

/// Digest committing to an account-ID allocator's deployment namespace.
///
/// The first five bytes are the allocator fingerprint embedded at bytes 4..9 of
/// every account ID the user home allocates, which lets services route an
/// account to the home that created it.
pub fn account_allocator_digest(
    environment: &Environment,
    namespace: &str,
    canister: Principal,
) -> Hash {
    digest(
        "dmsg/account-id-generator/v1",
        &("dmsg", environment, namespace, canister),
    )
}

/// Whether an account ID was allocated by the home with this allocator digest.
pub fn allocated_by(account_id: &AccountId, allocator_digest: &Hash) -> bool {
    !account_id.is_empty() && account_id.as_slice()[4..9] == allocator_digest[..5]
}

/// Maximum user homes one service routes accounts to (256, fitting a `u8` index).
pub const MAX_USER_HOMES: usize = 256;

/// Check that `home` may be appended to `homes`; false when it is already listed.
///
/// Distinct allocator fingerprints keep every account routed to exactly one
/// home. The home's `dmsg_user` must share the environment and namespace.
///
/// # Errors
/// Excluded Principals return `Error::AuthRequired`; exceeding [`MAX_USER_HOMES`]
/// returns `Error::QuotaExceeded`; allocator-fingerprint collisions return
/// `Error::IntegrityFailed`.
pub fn check_user_home(
    environment: &Environment,
    namespace: &str,
    homes: &[Principal],
    home: Principal,
) -> Result<bool> {
    if homes.contains(&home) {
        return Ok(false);
    }
    authenticated(home)?;
    ensure(homes.len() < MAX_USER_HOMES, Error::QuotaExceeded)?;
    let fingerprint = account_allocator_digest(environment, namespace, home);
    ensure(
        homes
            .iter()
            .all(|h| account_allocator_digest(environment, namespace, *h)[..5] != fingerprint[..5]),
        Error::IntegrityFailed,
    )?;
    Ok(true)
}

/// Validate a non-empty initial user-home list, in order, with [`check_user_home`].
///
/// # Errors
/// Empty lists and duplicates return `Error::InvalidInput`; other errors match
/// [`check_user_home`].
pub fn validate_user_homes(
    environment: &Environment,
    namespace: &str,
    homes: &[Principal],
) -> Result<()> {
    ensure_valid(!homes.is_empty(), "user homes")?;
    ensure(homes.len() <= MAX_USER_HOMES, Error::QuotaExceeded)?;
    let mut fingerprints = std::collections::BTreeMap::new();
    for &home in homes {
        authenticated(home)?;
        let digest = account_allocator_digest(environment, namespace, home);
        let prefix: [u8; 5] = digest[..5].try_into().unwrap();
        if let Some(previous) = fingerprints.insert(prefix, home) {
            ensure_valid(previous != home, "duplicate user home")?;
            return Err(Error::IntegrityFailed);
        }
    }
    Ok(())
}

/// The listed user home whose allocator fingerprint the account ID carries.
pub fn account_home(
    environment: &Environment,
    namespace: &str,
    homes: &[Principal],
    account_id: &AccountId,
) -> Option<Principal> {
    homes.iter().copied().find(|home| {
        allocated_by(
            account_id,
            &account_allocator_digest(environment, namespace, *home),
        )
    })
}

/// Whether `home` is listed and allocated the account; one digest, no scan.
pub fn is_account_home(
    environment: &Environment,
    namespace: &str,
    homes: &[Principal],
    home: Principal,
    account_id: &AccountId,
) -> bool {
    homes.contains(&home)
        && allocated_by(
            account_id,
            &account_allocator_digest(environment, namespace, home),
        )
}

/// vetKD context of every content-root key:
/// `canonical(("dmsg/content-root/v2", environment, derivation_version))`.
///
/// Each account's IBE identity is `canonical((account_id, generation))`, and
/// the context's vetKD public key is the COSE master pin.
#[cfg(any(feature = "full", feature = "cose"))]
pub fn content_root_context(environment: &Environment, derivation_version: u16) -> Vec<u8> {
    canonical(&("dmsg/content-root/v2", environment, derivation_version))
}

/// Validate fixed COSE deployment configuration without accessing ICP master keys.
#[cfg(any(feature = "full", feature = "cose"))]
pub trait CoseInitExt {
    /// Check executing canister against id, derivation version 2, namespace, user
    /// homes, governance and key name. Zero daily budgets are accepted so
    /// governance may pause execution without blocking upgrades. Production
    /// requires `key_1` and a nonzero fingerprint; this does not fetch/check
    /// actual keys.
    ///
    /// # Errors
    /// Invalid configuration returns `Error::InvalidInput`; excluded user-home or
    /// governance Principals return `Error::AuthRequired`; homes are checked by
    /// [`validate_user_homes`].
    fn validate(&self, id: Principal) -> Result<()>;
}

#[cfg(any(feature = "full", feature = "cose"))]
impl CoseInitExt for CoseInit {
    fn validate(&self, id: Principal) -> Result<()> {
        ensure_valid(
            self.executing_canister == id && self.derivation_version == 2,
            "immutable key home/version",
        )?;
        validate_namespace(&self.issuer_namespace)?;
        validate_user_homes(&self.environment, &self.issuer_namespace, &self.user_homes)?;
        authenticated(self.governance)?;
        if self.environment == Environment::Production {
            ensure_valid(self.master.key_name == "key_1", "production requires key_1")?;
            crate::nonzero(self.master.expected_fingerprint.as_slice())?;
        } else {
            ensure_valid(
                matches!(
                    self.master.key_name.as_str(),
                    "key_1" | "test_key_1" | "dfx_test_key"
                ),
                "key name",
            )?;
        }
        Ok(())
    }
}
