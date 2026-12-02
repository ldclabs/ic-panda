use crate::*;
use candid::Principal;
use dmsg_types::*;
use icrc_ledger_types::icrc1::account::Account;

/// Commit to name-registration ledger charge terms under `dmsg/handle-charge/v1`.
///
/// Binds the ledger Principal, explicit ICRC account representation, amount and
/// network fee. Both amounts are integer ledger base units. This does not check
/// allowances, balances, handle validity, or whether the charge has occurred.
pub fn charge_terms_digest(ledger: Principal, payer: &Account, amount: u128, fee: u128) -> Hash {
    digest(
        "dmsg/handle-charge/v1",
        &(
            ledger,
            dmsg_types::account::account_cbor::value(payer),
            amount,
            fee,
        ),
    )
}

/// Bind optional display casing to the account's approval of a registration.
/// Registrations without it retain the original charge terms and replay bytes.
pub fn registration_terms_digest(
    ledger: Principal,
    payer: &Account,
    amount: u128,
    fee: u128,
    display_handle: Option<&str>,
) -> Hash {
    match display_handle {
        None => charge_terms_digest(ledger, payer, amount, fee),
        Some(display) => digest(
            "dmsg/handle-charge/v2",
            &(
                ledger,
                dmsg_types::account::account_cbor::value(payer),
                amount,
                fee,
                display,
            ),
        ),
    }
}

/// Validate a handle and convert ASCII letters to lowercase.
///
/// Accepts 1..19 ASCII letters, digits or underscores, with no leading underscore.
/// The cap keeps handles disjoint from 20-character `AccountId` Xid text.
/// Does not trim whitespace or perform Unicode normalization.
///
/// # Errors
/// Invalid length, prefix or characters return `Error::InvalidInput`.
pub fn normalize_handle(handle: &str) -> Result<String> {
    ensure_valid(
        !handle.is_empty() && handle.len() <= 19 && !handle.starts_with('_'),
        "handle length/prefix",
    )?;
    ensure_valid(
        handle
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'_'),
        "handle characters",
    )?;
    Ok(handle.to_ascii_lowercase())
}

/// Canonical system handles reserved from new registration (sorted ASCII lowercase).
///
/// Covers RFC 2142 / SMTP infrastructure mailboxes, security and administrative
/// roles, common impersonation targets, and top-level site paths that share
/// `dmsg.net`. Existing active handles and frozen legacy reservations remain
/// unaffected.
pub const RESERVED_SYSTEM_HANDLES: &[&str] = &[
    "abuse",
    "account",
    "accounts",
    "admin",
    "administrator",
    "alerts",
    "api",
    "auth",
    "autoconfig",
    "autodiscover",
    "billing",
    "bimi",
    "bounce",
    "bounces",
    "compliance",
    "contact",
    "daemon",
    "dkim",
    "dmarc",
    "dns",
    "do_not_reply",
    "donotreply",
    "email",
    "ftp",
    "help",
    "hostmaster",
    "imap",
    "info",
    "legacy",
    "legal",
    "login",
    "mail",
    "mailer_daemon",
    "mailerdaemon",
    "mta_sts",
    "mtasts",
    "mx",
    "no_reply",
    "noreply",
    "notifications",
    "notify",
    "oauth",
    "official",
    "openpgpkey",
    "pop",
    "pop3",
    "postmaster",
    "privacy",
    "root",
    "safety",
    "security",
    "smtp",
    "spf",
    "staff",
    "status",
    "support",
    "sysadmin",
    "system",
    "team",
    "tls_rpt",
    "tlsrpt",
    "trust",
    "verify",
    "webmaster",
    "wkd",
    "www",
];

/// Canonical brand prefix reserved from new registration.
pub const RESERVED_BRAND_PREFIX: &str = "dmsg";

/// Whether a handle is reserved by system or brand policy and cannot be newly
/// registered.
///
/// Call [`normalize_handle`] first to validate syntax; matching is ASCII
/// case-insensitive. This is a registration policy check only and does not make
/// existing active handles or frozen legacy reservations invalid.
pub fn is_reserved_handle(handle: &str) -> bool {
    let prefix = RESERVED_BRAND_PREFIX.as_bytes();
    if handle.len() >= prefix.len()
        && handle.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix)
    {
        return true;
    }
    RESERVED_SYSTEM_HANDLES
        .binary_search_by(|entry| {
            entry
                .bytes()
                .cmp(handle.bytes().map(|b| b.to_ascii_lowercase()))
        })
        .is_ok()
}

/// Leading digest bits that select a handle's certification bucket.
pub const HANDLE_BUCKET_BITS: u32 = 20;

/// Certification bucket of a canonical handle: the leading
/// [`HANDLE_BUCKET_BITS`] bits of `digest("dmsg/handle-bucket/v1", handle)`.
///
/// The registry certifies a handle at the path of one `[0]` or `[1]` label per
/// bucket bit, most significant first, followed by the handle bytes. Call
/// [`normalize_handle`] first; the bucket of a non-canonical spelling differs.
pub fn handle_bucket(handle: &str) -> u32 {
    let d = digest("dmsg/handle-bucket/v1", &handle);
    u32::from_be_bytes(d.as_slice()[..4].try_into().expect("four bytes"))
        >> (32 - HANDLE_BUCKET_BITS)
}

const PANDA: u128 = 100_000_000;

/// Lowest registration price in PANDA base units, charged for 7..19-byte names.
pub const MIN_HANDLE_PRICE: u128 = 100 * PANDA;

/// Return the fixed PANDA registration price in base units (8 decimal places).
///
/// Call [`normalize_handle`] first: this function only examines byte length and
/// will also return a value for invalid handles. Token prices are 1,000,000 for
/// 1 byte, 200,000 for 2, 50,000 for 3..4, 20,000 for 5..6, and 100 otherwise.
/// It does not query a ledger, convert currencies, or quote a network fee.
pub fn price(handle: &str) -> u128 {
    match handle.len() {
        1 => 1_000_000 * PANDA,
        2 => 200_000 * PANDA,
        3 | 4 => 50_000 * PANDA,
        5 | 6 => 20_000 * PANDA,
        _ => MIN_HANDLE_PRICE,
    }
}

#[cfg(test)]
mod tests;
