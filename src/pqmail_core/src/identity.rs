//! Mailbox identity normalization, strict RFC 3986 `mailto:` encoding, and
//! directory local-part hashing (PQMail/1 Section 2.1).

use crate::{Error, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Canonicalized mailbox identity derived from an SMTP address or wire `mailto:` URI.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct MailboxIdentity {
    /// Canonical local-part (preserving original case; quoted only when required).
    pub local: String,
    /// ASCII-lowercased local-part used for directory lookup and equality checks.
    pub lookup_local: String,
    /// Lowercase ASCII A-label DNS domain without trailing dot.
    pub domain: String,
    /// Canonical wire URI: `mailto:<strict_rfc3986_unreserved(local)>@<domain>`.
    pub address: String,
    /// Lowercase hex `SHA-256(UTF-8(lookup_local))`.
    pub local_hash_hex: String,
}

impl MailboxIdentity {
    /// Relative `.well-known` directory path for this mailbox.
    pub fn well_known_path(&self) -> String {
        format!("/.well-known/pqmail/keys/{}", self.local_hash_hex)
    }

    /// Ordered Profile A HTTPS directory URLs for this mailbox (PQMail/1 Section 4.2):
    /// dedicated subdomain `https://pqmail.<domain>/.well-known/pqmail/keys/<local_hash>`
    /// first, followed by apex fallback `https://<domain>/.well-known/pqmail/keys/<local_hash>`
    /// (used only when `pqmail.<domain>` does not resolve or cannot be reached).
    pub fn directory_urls(&self) -> Vec<String> {
        let path = self.well_known_path();
        let mut urls = Vec::with_capacity(2);
        let sub = format!("pqmail.{}", self.domain);
        if sub.len() <= 253 {
            urls.push(format!("https://{sub}{path}"));
        }
        urls.push(format!("https://{}{path}", self.domain));
        urls
    }

    /// Return `true` if `other` refers to the same mailbox under PQMail/1 lookup
    /// rules (ASCII-case-insensitive local part and exact A-label domain).
    pub fn same_mailbox(&self, other: &Self) -> bool {
        self.domain == other.domain && self.lookup_local == other.lookup_local
    }
}

/// Normalize a raw SMTP address (`local@domain`) into a canonical
/// [`MailboxIdentity`].
pub fn normalize_smtp(smtp: &str) -> Result<MailboxIdentity> {
    if smtp.chars().any(char::is_control) {
        return Err(Error::Identity("mailbox contains control characters".into()));
    }
    let at = smtp
        .rfind('@')
        .ok_or_else(|| Error::Identity("missing '@' in mailbox".into()))?;
    if at == 0 || at + 1 >= smtp.len() {
        return Err(Error::Identity("empty local-part or domain".into()));
    }

    let raw_local = &smtp[..at];
    let local = canonicalize_local_part(raw_local)?;

    let raw_domain = smtp[at + 1..].strip_suffix('.').unwrap_or(&smtp[at + 1..]);
    let domain = canonicalize_domain(raw_domain)?;

    let lookup_local = ascii_lowercase_only(&local);
    let escaped = pct_encode_unreserved(&local);
    let address = format!("mailto:{escaped}@{domain}");
    if address.len() > 512 {
        return Err(Error::Identity("canonical mailto URI exceeds 512 bytes".into()));
    }
    let local_hash_hex = hex::encode(Sha256::digest(lookup_local.as_bytes()));

    Ok(MailboxIdentity {
        local,
        lookup_local,
        domain,
        address,
        local_hash_hex,
    })
}

/// Parse and strictly verify a canonical wire `mailto:` URI.
///
/// Rejects non-canonical percent-encoding (e.g. unencoded `+`, lowercase hex
/// escapes, non-A-label domains, or unnecessary quotes).
pub fn parse_wire_mailto(uri: &str) -> Result<MailboxIdentity> {
    if uri.is_empty() || uri.len() > 512 {
        return Err(Error::Identity("wire mailto URI length out of range".into()));
    }
    let rest = uri
        .strip_prefix("mailto:")
        .ok_or_else(|| Error::Identity("expected mailto: scheme".into()))?;
    let at = rest
        .rfind('@')
        .ok_or_else(|| Error::Identity("missing '@' in mailto URI".into()))?;
    let raw_local = pct_decode_strict(&rest[..at])?;
    let raw_domain = &rest[at + 1..];
    if raw_domain.contains('%') {
        return Err(Error::Identity("percent-encoding forbidden in domain".into()));
    }
    let smtp = format!("{raw_local}@{raw_domain}");
    let id = normalize_smtp(&smtp)?;
    if id.address != uri {
        return Err(Error::Identity(format!(
            "non-canonical wire mailto URI: expected {}, got {uri}",
            id.address
        )));
    }
    Ok(id)
}

/// Normalize a DNS domain name to lowercase ASCII A-label without trailing dot.
pub fn canonicalize_domain(raw: &str) -> Result<String> {
    let trimmed = raw.strip_suffix('.').unwrap_or(raw);
    if trimmed.is_empty() || trimmed.len() > 253 {
        return Err(Error::Identity("invalid DNS domain length".into()));
    }
    let ascii = idna::domain_to_ascii(trimmed)
        .map_err(|_| Error::Identity(format!("invalid IDNA domain: {raw}")))?
        .to_ascii_lowercase();
    if ascii.is_empty() || ascii.len() > 253 {
        return Err(Error::Identity("invalid ASCII DNS domain length".into()));
    }
    for label in ascii.split('.') {
        if label.is_empty() || label.len() > 63 {
            return Err(Error::Identity("invalid DNS label length".into()));
        }
        let bytes = label.as_bytes();
        if !bytes[0].is_ascii_alphanumeric() || !bytes[bytes.len() - 1].is_ascii_alphanumeric() {
            return Err(Error::Identity(format!("invalid DNS label: {label}")));
        }
        if !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        {
            return Err(Error::Identity(format!("invalid DNS label: {label}")));
        }
    }
    Ok(ascii)
}

fn is_atext_or_utf8(ch: char) -> bool {
    if ch as u32 >= 0x80 {
        return !ch.is_control();
    }
    matches!(
        ch,
        'A'..='Z'
            | 'a'..='z'
            | '0'..='9'
            | '!'
            | '#'
            | '$'
            | '%'
            | '&'
            | '\''
            | '*'
            | '+'
            | '-'
            | '/'
            | '='
            | '?'
            | '^'
            | '_'
            | '`'
            | '{'
            | '|'
            | '}'
            | '~'
    )
}

fn is_valid_dot_atom(local: &str) -> bool {
    !local.is_empty()
        && local
            .split('.')
            .all(|seg| !seg.is_empty() && seg.chars().all(is_atext_or_utf8))
}

fn canonicalize_local_part(raw: &str) -> Result<String> {
    if raw.is_empty() {
        return Err(Error::Identity("empty local-part".into()));
    }
    if raw.starts_with('"') {
        if raw.len() < 2 || !raw.ends_with('"') {
            return Err(Error::Identity("unterminated quoted local-part".into()));
        }
        let inner = &raw[1..raw.len() - 1];
        let mut unquoted = String::with_capacity(inner.len());
        let mut chars = inner.chars();
        while let Some(ch) = chars.next() {
            if ch == '\\' {
                let escaped = chars
                    .next()
                    .ok_or_else(|| Error::Identity("trailing backslash in quoted local-part".into()))?;
                unquoted.push(escaped);
            } else if ch == '"' {
                return Err(Error::Identity("unescaped quote in quoted local-part".into()));
            } else {
                unquoted.push(ch);
            }
        }
        if is_valid_dot_atom(&unquoted) {
            Ok(unquoted)
        } else {
            let mut quoted = String::with_capacity(unquoted.len() + 2);
            quoted.push('"');
            for ch in unquoted.chars() {
                if ch == '"' || ch == '\\' {
                    quoted.push('\\');
                }
                quoted.push(ch);
            }
            quoted.push('"');
            Ok(quoted)
        }
    } else if is_valid_dot_atom(raw) {
        Ok(raw.to_owned())
    } else {
        Err(Error::Identity(format!("invalid unquoted local-part: {raw}")))
    }
}

fn ascii_lowercase_only(s: &str) -> String {
    s.chars()
        .map(|ch| {
            if ch.is_ascii_uppercase() {
                ch.to_ascii_lowercase()
            } else {
                ch
            }
        })
        .collect()
}

/// Strict RFC 3986 `unreserved` (`ALPHA / DIGIT / "-" / "." / "_" / "~"`)
/// percent-encoding using uppercase hexadecimal digits.
pub fn pct_encode_unreserved(input: &str) -> String {
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = String::with_capacity(input.len());
    for &b in input.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push('%');
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
    }
    out
}

fn pct_decode_strict(input: &str) -> Result<String> {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            if i + 2 >= bytes.len() {
                return Err(Error::Identity("truncated percent escape".into()));
            }
            let hi = from_hex_digit(bytes[i + 1])
                .ok_or_else(|| Error::Identity("invalid hex in percent escape".into()))?;
            let lo = from_hex_digit(bytes[i + 2])
                .ok_or_else(|| Error::Identity("invalid hex in percent escape".into()))?;
            out.push((hi << 4) | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).map_err(|_| Error::Identity("invalid UTF-8 in percent-decoded local-part".into()))
}

fn from_hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'A'..=b'F' => Some(b - b'A' + 10),
        b'a'..=b'f' => Some(b - b'a' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn directory_urls_prioritize_pqmail_subdomain_before_apex_fallback() {
        let id = normalize_smtp("Alice@Example.ORG").unwrap();
        let path = id.well_known_path();
        assert_eq!(
            id.directory_urls(),
            vec![
                format!("https://pqmail.example.org{path}"),
                format!("https://example.org{path}"),
            ]
        );
    }
}
