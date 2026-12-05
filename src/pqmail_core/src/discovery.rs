//! DNS `_pqmail.<domain>` TXT policy parsing and Profile 0 (`PQMail-Key`
//! in-band header) cold-start admission rules (PQMail/1 Section 4).

use crate::identity::{canonicalize_domain, normalize_smtp, parse_wire_mailto};
use serde::{Deserialize, Serialize};

/// Discovery policy parsed from DNS TXT `_pqmail.<domain>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DnsPqmailPolicy {
    /// Confirmed absence (`NXDOMAIN` or `NODATA`): domain does not participate
    /// in `.well-known` directory publishing (e.g. consumer webmail or MX-only
    /// corporate domains without `:443`). Profile 0 bootstrap is allowed.
    Absent,
    /// `_pqmail` declares `v=pqmail1; policy=optional`: probe Profile A
    /// (`pqmail.<domain>` first, falling back to `<domain>` only if unreachable);
    /// Profile 0 is allowed ONLY on explicit HTTP `404`.
    Optional,
    /// `_pqmail` declares `v=pqmail1; policy=directory`: directory-mandatory
    /// domain; Profile 0 header bootstrap is strictly forbidden.
    Directory,
    /// DNS lookup failed (`SERVFAIL`, timeout, DNSSEC BOGUS) or record was
    /// malformed/ambiguous: fail closed, forbid Profile 0 downgrade.
    Error,
}

/// Parse DNS TXT record value(s) from `_pqmail.<domain>`.
///
/// Pass `None` if DNS returned `NXDOMAIN` or `NODATA`. Pass `Some(records)`
/// with the TXT record strings returned by the resolver.
pub fn parse_dns_pqmail_txt(records: Option<&[&str]>) -> DnsPqmailPolicy {
    let Some(records) = records else {
        return DnsPqmailPolicy::Absent;
    };
    let pqmail_records: Vec<&str> = records
        .iter()
        .copied()
        .filter(|r| {
            r.split(';').any(|kv| {
                kv.split_once('=').is_some_and(|(k, v)| {
                    k.trim().eq_ignore_ascii_case("v") && v.trim().eq_ignore_ascii_case("pqmail1")
                })
            })
        })
        .collect();
    if pqmail_records.is_empty() {
        return if records.is_empty() {
            DnsPqmailPolicy::Absent
        } else {
            DnsPqmailPolicy::Error
        };
    }
    if pqmail_records.len() > 1 {
        // Multiple conflicting _pqmail records -> fail closed.
        return DnsPqmailPolicy::Error;
    }
    let mut policy: Option<&str> = None;
    let mut seen = std::collections::HashSet::new();
    for item in pqmail_records[0].split(';') {
        let trimmed = item.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            return DnsPqmailPolicy::Error;
        };
        if !seen.insert(k.trim().to_ascii_lowercase()) {
            return DnsPqmailPolicy::Error;
        }
        if k.trim().eq_ignore_ascii_case("policy") {
            policy = Some(v.trim());
        }
    }
    match policy {
        Some(p) if p.eq_ignore_ascii_case("directory") => DnsPqmailPolicy::Directory,
        Some(p) if p.eq_ignore_ascii_case("optional") => DnsPqmailPolicy::Optional,
        None => DnsPqmailPolicy::Error,
        _ => DnsPqmailPolicy::Error,
    }
}

/// Verified DKIM signature summary for Profile 0 admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DkimSummary {
    /// Cryptographic DKIM signature verification result.
    pub valid: bool,
    /// Signing domain (`d=` tag).
    pub domain: String,
    /// Header names covered by the DKIM `h=` tag.
    pub signed_headers: Vec<String>,
}

/// Inputs evaluated by [`allow_profile0_header`].
#[derive(Debug, Clone)]
pub struct Profile0Context<'a> {
    /// Policy resolved from DNS TXT `_pqmail.<domain>`.
    pub dns_policy: DnsPqmailPolicy,
    /// Optional HTTP status returned when probing Profile A (`pqmail.<domain>`
    /// first, falling back to `<domain>` only if `pqmail.<domain>` is unreachable).
    pub http_status: Option<u16>,
    /// Whether this sender mailbox already has a locally pinned key bundle.
    pub already_pinned: bool,
    /// Outer RFC 5322 `From` mailbox(es) (must contain exactly 1 mailbox).
    pub outer_from: &'a [&'a str],
    /// Count of `PQMail-Key` headers present on the message (must be `1`).
    pub pqmail_key_header_count: usize,
    /// Whether DMARC evaluation passed for the message.
    pub dmarc_pass: bool,
    /// Verified DKIM signature summary aligned with the `From` domain.
    pub dkim: Option<&'a DkimSummary>,
}

/// Determine whether an incoming `PQMail-Key` header may bootstrap a first-seen
/// TOFU key bundle for `bundle_address` (PQMail/1 Section 4.1).
pub fn allow_profile0_header(bundle_address: &str, ctx: &Profile0Context<'_>) -> bool {
    if ctx.already_pinned {
        return false;
    }
    match ctx.dns_policy {
        DnsPqmailPolicy::Absent => {}
        DnsPqmailPolicy::Optional => {
            if ctx.http_status != Some(404) {
                return false;
            }
        }
        DnsPqmailPolicy::Directory | DnsPqmailPolicy::Error => return false,
    }
    if ctx.outer_from.len() != 1 || ctx.pqmail_key_header_count != 1 || !ctx.dmarc_pass {
        return false;
    }
    let Some(dkim) = ctx.dkim else {
        return false;
    };
    if !dkim.valid {
        return false;
    }
    let Ok(outer) = normalize_smtp(ctx.outer_from[0]) else {
        return false;
    };
    let Ok(inner) = parse_wire_mailto(bundle_address) else {
        return false;
    };
    if !outer.same_mailbox(&inner) {
        return false;
    }
    let Ok(dkim_domain) = canonicalize_domain(&dkim.domain) else {
        return false;
    };
    if dkim_domain != outer.domain {
        return false;
    }
    let has_from = dkim
        .signed_headers
        .iter()
        .any(|h| h.eq_ignore_ascii_case("from"));
    let has_key = dkim
        .signed_headers
        .iter()
        .any(|h| h.eq_ignore_ascii_case("pqmail-key"));
    has_from && has_key
}
