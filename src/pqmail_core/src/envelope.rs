//! `PQMailEnvelope`, `PQMailSignedManifest`, `PQMailManifest`, isolated Bcc,
//! anti-surreptitious-forwarding checks, and RFC 9921 LTV historical
//! verification (PQMail/1 Section 2 & 3.1).

use crate::{
    AAD_SIGNED_MANIFEST, CONTENT_TYPE_MANIFEST, Error, HEADER_AI_DELEGATION_REF,
    HEADER_AI_SUBJECT_KIND, HEADER_TIMESTAMP_3161, MAX_CLOCK_SKEW_SECS, MAX_ENCRYPTED_MANIFEST_LEN,
    MAX_ENVELOPE_RECIPIENTS, MAX_KID_MATCH_ATTEMPTS, MAX_MANIFEST_PARTS, MAX_SIGNED_MANIFEST_LEN,
    MAX_TIMESTAMP_LEN, MIN_ENCRYPTED_MANIFEST_LEN, PQMAIL_VERSION, Result, TYP_SIGNED_MANIFEST,
    ai::{
        AiAttribution, MANIFEST_KEY_STRUCTURED_PARTS, StructuredPart, SubjectKind,
        parse_structured_parts, verify_ai_attribution,
    },
    akp::{AeadAlg, AkpPublicKey, EncryptionAlg},
    bundle::VerifiedKeyBundle,
    cbor::{CborValue, decode_deterministic, encode_deterministic, validate_extensible_map_keys},
    crypto::{
        EncryptionPrivateKey, aead_open, aead_seal, ct_eq, hkdf_expand_sha256, hpke_open_mek,
        hpke_seal_mek, pad_iso7816_bucket, unpad_iso7816,
    },
    identity::parse_wire_mailto,
    sign::{SigningPrivateKey, encode_sign1, parse_sign1, verify_raw_signature},
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use zeroize::Zeroizing;

/// Content disposition (`1 = inline`, `2 = attachment`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[repr(u8)]
pub enum ContentDisposition {
    /// Inline media (`cid:` referenced from HTML or embedded content).
    Inline = 1,
    /// Downloadable attachment.
    Attachment = 2,
}

impl ContentDisposition {
    /// Parse from integer wire encoding.
    pub fn from_u64(v: u64) -> Result<Self> {
        match v {
            1 => Ok(Self::Inline),
            2 => Ok(Self::Attachment),
            _ => Err(Error::Envelope(format!("invalid content_disposition: {v}"))),
        }
    }

    /// Integer wire value.
    pub fn as_u64(self) -> u64 {
        self as u64
    }
}

/// Mailbox address (`uri` + optional `display_name`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailboxAddr {
    /// Canonical wire `mailto:` URI (`1`).
    pub uri: String,
    /// Optional UTF-8 display name (`2`).
    pub display_name: Option<String>,
}

impl MailboxAddr {
    /// Construct a mailbox address from a canonical wire `mailto:` URI.
    pub fn new(uri: impl Into<String>, display_name: Option<String>) -> Result<Self> {
        let uri = uri.into();
        parse_wire_mailto(&uri)?;
        if let Some(name) = &display_name
            && (name.is_empty() || name.len() > 256)
        {
            return Err(Error::Envelope("invalid display_name length".into()));
        }
        Ok(Self { uri, display_name })
    }

    /// Encode to deterministic CBOR value.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        parse_wire_mailto(&self.uri)?;
        let mut entries = vec![(CborValue::from_i64(1), CborValue::Text(self.uri.clone()))];
        if let Some(name) = &self.display_name {
            if name.is_empty() || name.len() > 256 {
                return Err(Error::Envelope("invalid display_name length".into()));
            }
            entries.push((CborValue::from_i64(2), CborValue::Text(name.clone())));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode from CBOR value.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("mailbox-addr must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2])?;
        let uri = value
            .map_get_int(1)
            .and_then(CborValue::as_text)
            .ok_or_else(|| Error::Envelope("mailbox-addr missing uri (1)".into()))?
            .to_owned();
        parse_wire_mailto(&uri)?;
        let display_name = match value.map_get_int(2) {
            None => None,
            Some(v) => {
                let s = v
                    .as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or_else(|| Error::Envelope("invalid mailbox-addr display_name".into()))?;
                Some(s.to_owned())
            }
        };
        Ok(Self { uri, display_name })
    }
}

/// HTTPS locator for out-of-band encrypted blob delivery.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HttpsBlobLocator {
    /// HTTPS URL supporting `Range` requests (`1`).
    pub url: String,
    /// Optional short-lived read-only Bearer token (`2`).
    pub auth_bearer: Option<String>,
    /// Optional expiration Unix timestamp (`3`).
    pub expires_at: Option<i64>,
}

fn validate_https_locator_url(url: &str) -> Result<()> {
    if url.is_empty()
        || url.len() > 2048
        || url.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::Envelope("invalid https locator URL".into()));
    }
    let Some(rest) = url.strip_prefix("https://") else {
        return Err(Error::Envelope(
            "https locator URL must use https:// scheme".into(),
        ));
    };
    let authority_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..authority_end];
    if authority.is_empty() || authority.contains('@') || authority.contains('\\') {
        return Err(Error::Envelope("invalid https locator authority".into()));
    }
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let Some((ip, tail)) = after_open.split_once(']') else {
            return Err(Error::Envelope("invalid IPv6 host in https locator".into()));
        };
        if ip.parse::<std::net::Ipv6Addr>().is_err() {
            return Err(Error::Envelope("invalid IPv6 host in https locator".into()));
        }
        let port = if tail.is_empty() {
            None
        } else if let Some(p) = tail.strip_prefix(':') {
            Some(p)
        } else {
            return Err(Error::Envelope("invalid https locator port".into()));
        };
        (ip, port)
    } else if let Some((h, p)) = authority.split_once(':') {
        (h, Some(p))
    } else {
        (authority, None)
    };
    if !authority.starts_with('[')
        && (host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || host.contains("..")
            || !host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-'))
    {
        return Err(Error::Envelope("invalid https locator host".into()));
    }
    if let Some(p) = port {
        let valid_port = !p.is_empty()
            && p.bytes().all(|b| b.is_ascii_digit())
            && p.parse::<u16>().is_ok_and(|n| n > 0);
        if !valid_port {
            return Err(Error::Envelope("invalid https locator port".into()));
        }
    }
    Ok(())
}

fn validate_auth_bearer(token: &str) -> Result<()> {
    if token.is_empty()
        || token.len() > 2048
        || token.chars().any(|c| c.is_control() || c.is_whitespace())
    {
        return Err(Error::Envelope("invalid auth_bearer".into()));
    }
    Ok(())
}

impl HttpsBlobLocator {
    /// Encode to CBOR map.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        validate_https_locator_url(&self.url)?;
        let mut entries = vec![(CborValue::from_i64(1), CborValue::Text(self.url.clone()))];
        if let Some(token) = &self.auth_bearer {
            validate_auth_bearer(token)?;
            entries.push((CborValue::from_i64(2), CborValue::Text(token.clone())));
        }
        if let Some(exp) = self.expires_at {
            entries.push((CborValue::from_i64(3), CborValue::from_i64(exp)));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("https-blob-locator must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3])?;
        let url = value
            .map_get_int(1)
            .and_then(CborValue::as_text)
            .ok_or_else(|| Error::Envelope("invalid https locator url (1)".into()))?
            .to_owned();
        validate_https_locator_url(&url)?;
        let auth_bearer = match value.map_get_int(2) {
            None => None,
            Some(v) => {
                let token = v
                    .as_text()
                    .ok_or_else(|| Error::Envelope("invalid auth_bearer (2)".into()))?
                    .to_owned();
                validate_auth_bearer(&token)?;
                Some(token)
            }
        };
        let expires_at = match value.map_get_int(3) {
            None => None,
            Some(v) => Some(
                v.as_i64()
                    .ok_or_else(|| Error::Envelope("invalid locator expires_at (3)".into()))?,
            ),
        };
        Ok(Self {
            url,
            auth_bearer,
            expires_at,
        })
    }
}

/// Source location(s) of a separately encrypted chunk stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlobSource {
    /// RFC 2387 sibling MIME `Content-ID` without angle brackets (`1`).
    pub mime_cid: Option<String>,
    /// HTTPS Range locators (`2`).
    pub https_locators: Vec<HttpsBlobLocator>,
}

impl BlobSource {
    /// Encode to CBOR map (at least one of `mime_cid` or `https_locators` MUST be present).
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        if self.mime_cid.is_none() && self.https_locators.is_empty() {
            return Err(Error::Envelope(
                "blob-source requires mime_cid or https_locators".into(),
            ));
        }
        let mut entries = Vec::new();
        if let Some(cid) = &self.mime_cid {
            if cid.is_empty() || cid.len() > 256 {
                return Err(Error::Envelope(
                    "invalid blob-source mime_cid length".into(),
                ));
            }
            entries.push((CborValue::from_i64(1), CborValue::Text(cid.clone())));
        }
        if !self.https_locators.is_empty() {
            let locs = self
                .https_locators
                .iter()
                .map(HttpsBlobLocator::to_cbor_value)
                .collect::<Result<Vec<_>>>()?;
            entries.push((CborValue::from_i64(2), CborValue::Array(locs)));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("blob-source must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2])?;
        let mime_cid = match value.map_get_int(1) {
            None => None,
            Some(v) => Some(
                v.as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or_else(|| Error::Envelope("invalid blob-source mime_cid (1)".into()))?
                    .to_owned(),
            ),
        };
        let https_locators = match value.map_get_int(2) {
            None => Vec::new(),
            Some(v) => {
                let arr = v.as_array().filter(|a| !a.is_empty()).ok_or_else(|| {
                    Error::Envelope("blob-source https_locators must be non-empty array".into())
                })?;
                arr.iter()
                    .map(HttpsBlobLocator::from_cbor_value)
                    .collect::<Result<Vec<_>>>()?
            }
        };
        if mime_cid.is_none() && https_locators.is_empty() {
            return Err(Error::Envelope(
                "blob-source requires mime_cid or https_locators".into(),
            ));
        }
        Ok(Self {
            mime_cid,
            https_locators,
        })
    }
}

/// Reference to a chunked AEAD encrypted blob stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedBlobRef {
    /// 128-bit random stream identifier (`1`).
    pub stream_id: [u8; 16],
    /// Symmetric chunk AEAD algorithm (`2`).
    pub aead_alg: AeadAlg,
    /// 32-byte blob key (`3`, never placed in URLs).
    pub blob_key: [u8; 32],
    /// Power-of-two chunk size in `[64 KiB, 4 MiB]` (`4`).
    pub chunk_size: u32,
    /// Plaintext byte length (`5`, `<= chunk_size * 2^32`).
    pub plaintext_size: u64,
    /// RFC 9162 Section 2.1 binary Merkle root over ciphertext chunks (`6`).
    pub ciphertext_merkle_root: [u8; 32],
    /// Delivery source(s) (`7`).
    pub source: BlobSource,
}

impl EncryptedBlobRef {
    /// Validate chunk size and chunk count limits.
    pub fn validate_params(&self) -> Result<u64> {
        crate::stream::validate_stream_params(self.chunk_size, self.plaintext_size)
    }

    /// Encode to CBOR map.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        self.validate_params()?;
        Ok(CborValue::Map(vec![
            (
                CborValue::from_i64(1),
                CborValue::Bytes(self.stream_id.to_vec()),
            ),
            (
                CborValue::from_i64(2),
                CborValue::from_i64(self.aead_alg.as_cose()),
            ),
            (
                CborValue::from_i64(3),
                CborValue::Bytes(self.blob_key.to_vec()),
            ),
            (
                CborValue::from_i64(4),
                CborValue::from_u64(u64::from(self.chunk_size)),
            ),
            (
                CborValue::from_i64(5),
                CborValue::from_u64(self.plaintext_size),
            ),
            (
                CborValue::from_i64(6),
                CborValue::Bytes(self.ciphertext_merkle_root.to_vec()),
            ),
            (CborValue::from_i64(7), self.source.to_cbor_value()?),
        ]))
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("encrypted-blob-ref must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3, 4, 5, 6, 7])?;
        let stream_id: [u8; 16] = value
            .map_get_int(1)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid stream_id (1)".into()))?;
        let aead_raw = value
            .map_get_int(2)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Envelope("missing blob aead_alg (2)".into()))?;
        let aead_alg = AeadAlg::from_cose(aead_raw)?;
        let blob_key: [u8; 32] = value
            .map_get_int(3)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid blob_key (3)".into()))?;
        let chunk_size_u64 = value
            .map_get_int(4)
            .and_then(CborValue::as_u64)
            .ok_or_else(|| Error::Envelope("invalid chunk_size (4)".into()))?;
        let chunk_size = u32::try_from(chunk_size_u64)
            .map_err(|_| Error::Stream("invalid chunk size".into()))?;
        let plaintext_size = value
            .map_get_int(5)
            .and_then(CborValue::as_u64)
            .ok_or_else(|| Error::Envelope("invalid plaintext_size (5)".into()))?;
        let ciphertext_merkle_root: [u8; 32] = value
            .map_get_int(6)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid ciphertext_merkle_root (6)".into()))?;
        let source_val = value
            .map_get_int(7)
            .ok_or_else(|| Error::Envelope("missing blob source (7)".into()))?;
        let source = BlobSource::from_cbor_value(source_val)?;
        let out = Self {
            stream_id,
            aead_alg,
            blob_key,
            chunk_size,
            plaintext_size,
            ciphertext_merkle_root,
            source,
        };
        out.validate_params()?;
        Ok(out)
    }
}

/// Inline bytes or separately encrypted blob reference for a mail part.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum PartData {
    /// Inline payload bytes (SHOULD be `<= 64 KiB`).
    Inline(Vec<u8>),
    /// Chunked AEAD encrypted blob reference.
    Blob(Box<EncryptedBlobRef>),
}

impl PartData {
    /// Encode to CBOR value.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        match self {
            Self::Inline(bytes) => Ok(CborValue::Bytes(bytes.clone())),
            Self::Blob(blob) => blob.to_cbor_value(),
        }
    }

    /// Decode from CBOR value.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        match value {
            CborValue::Bytes(b) => Ok(Self::Inline(b.clone())),
            CborValue::Map(_) => Ok(Self::Blob(Box::new(EncryptedBlobRef::from_cbor_value(
                value,
            )?))),
            _ => Err(Error::Envelope(
                "part-data must be bstr or encrypted-blob-ref map".into(),
            )),
        }
    }
}

/// A non-body mail part (inline `cid:` media, attachment, `text/calendar`, etc.).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MailPart {
    /// Inline or attachment disposition (`1`).
    pub disposition: ContentDisposition,
    /// RFC 6838 media type (`2`).
    pub content_type: String,
    /// Optional basename-only filename (`3`, no path separators or control chars).
    pub filename: Option<String>,
    /// Optional `Content-ID` for HTML `cid:` references (`4`).
    pub content_id: Option<String>,
    /// Part bytes or encrypted blob reference (`5`).
    pub data: PartData,
}

impl MailPart {
    /// Encode to CBOR map.
    pub fn to_cbor_value(&self) -> Result<CborValue> {
        if self.content_type.is_empty() || self.content_type.len() > 256 {
            return Err(Error::Envelope("invalid mail-part content_type".into()));
        }
        let mut entries = vec![
            (
                CborValue::from_i64(1),
                CborValue::from_u64(self.disposition.as_u64()),
            ),
            (
                CborValue::from_i64(2),
                CborValue::Text(self.content_type.clone()),
            ),
            (CborValue::from_i64(5), self.data.to_cbor_value()?),
        ];
        if let Some(name) = &self.filename {
            validate_filename(name)?;
            entries.push((CborValue::from_i64(3), CborValue::Text(name.clone())));
        }
        if let Some(cid) = &self.content_id {
            if cid.is_empty() || cid.len() > 256 {
                return Err(Error::Envelope("invalid mail-part content_id".into()));
            }
            entries.push((CborValue::from_i64(4), CborValue::Text(cid.clone())));
        }
        Ok(CborValue::Map(entries))
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("mail-part must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3, 4, 5])?;
        let disp_raw = value
            .map_get_int(1)
            .and_then(CborValue::as_u64)
            .ok_or_else(|| Error::Envelope("mail-part missing disposition (1)".into()))?;
        let disposition = ContentDisposition::from_u64(disp_raw)?;
        let content_type = value
            .map_get_int(2)
            .and_then(CborValue::as_text)
            .filter(|s| !s.is_empty() && s.len() <= 256)
            .ok_or_else(|| Error::Envelope("invalid mail-part content_type (2)".into()))?
            .to_owned();
        let filename = match value.map_get_int(3) {
            None => None,
            Some(v) => {
                let s = v
                    .as_text()
                    .ok_or_else(|| Error::Envelope("invalid mail-part filename (3)".into()))?;
                validate_filename(s)?;
                Some(s.to_owned())
            }
        };
        let content_id = match value.map_get_int(4) {
            None => None,
            Some(v) => Some(
                v.as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 256)
                    .ok_or_else(|| Error::Envelope("invalid mail-part content_id (4)".into()))?
                    .to_owned(),
            ),
        };
        let data_val = value
            .map_get_int(5)
            .ok_or_else(|| Error::Envelope("mail-part missing data (5)".into()))?;
        let data = PartData::from_cbor_value(data_val)?;
        Ok(Self {
            disposition,
            content_type,
            filename,
            content_id,
            data,
        })
    }
}

fn validate_filename(name: &str) -> Result<()> {
    if name.is_empty()
        || name.len() > 255
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.chars().any(char::is_control)
    {
        return Err(Error::Envelope(format!(
            "unsafe attachment filename: {name}"
        )));
    }
    Ok(())
}

/// Signed email manifest (`pqmail-manifest`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PQMailManifest {
    /// 128-bit random message identifier matching `PQMailEnvelope.msg_id` (`2`).
    pub msg_id: [u8; 16],
    /// RFC 5322 `Message-ID` `"<id@domain>"` shared across Bcc copies (`3`).
    pub rfc5322_message_id: String,
    /// Authenticated sender address (`4`, MUST equal `iss`).
    pub from: MailboxAddr,
    /// Primary recipients (`5`, may be empty for Cc-only or Bcc-only mail).
    pub to: Vec<MailboxAddr>,
    /// Optional Cc recipients (`6`).
    pub cc: Vec<MailboxAddr>,
    /// Single isolated Bcc recipient (`7`, present ONLY in a Bcc envelope).
    pub bcc: Option<MailboxAddr>,
    /// Optional RFC 5322 `Sender` (`8`).
    pub sender: Option<MailboxAddr>,
    /// Optional `Reply-To` list (`9`).
    pub reply_to: Vec<MailboxAddr>,
    /// Email subject (`10`, `0..=998` bytes).
    pub subject: String,
    /// Author date in Unix milliseconds (`11`).
    pub date_ms: i64,
    /// Optional sender timezone offset in minutes (`-840..=840`, `12`).
    pub tz_offset_min: Option<i16>,
    /// Optional `In-Reply-To` RFC 5322 message ID (`13`).
    pub in_reply_to: Option<String>,
    /// Optional `References` message IDs (`14`).
    pub references: Vec<String>,
    /// Optional plain-text body (`15`, `<= 1 MiB`).
    pub text_plain: Option<String>,
    /// Optional HTML body (`16`, `<= 1 MiB`, MUST be sanitized before rendering).
    pub text_html: Option<String>,
    /// Optional attachments / inline `cid:` parts (`17`).
    pub parts: Vec<MailPart>,
    /// Optional additional signed headers (`18`, e.g. `List-Id`).
    pub extra_headers: BTreeMap<String, String>,
    /// Optional `PQMail-AI/1` `structured_parts` (`65536`).
    pub structured_parts: Vec<StructuredPart>,
}

impl PQMailManifest {
    /// Encode to deterministic CBOR bytes.
    pub fn to_cbor_bytes(&self) -> Result<Vec<u8>> {
        if self.rfc5322_message_id.len() < 3 || self.rfc5322_message_id.len() > 256 {
            return Err(Error::Envelope("invalid rfc5322_message_id length".into()));
        }
        if self.subject.len() > 998 {
            return Err(Error::Envelope("subject exceeds 998 bytes".into()));
        }
        if self.bcc.is_none() && self.to.is_empty() && self.cc.is_empty() {
            return Err(Error::Envelope(
                "manifest without bcc must have at least one to or cc recipient".into(),
            ));
        }
        if self.text_plain.is_none() && self.text_html.is_none() && self.parts.is_empty() {
            return Err(Error::Envelope(
                "manifest must include text_plain, text_html, or parts".into(),
            ));
        }
        let mut entries = vec![
            (CborValue::from_i64(1), CborValue::from_u64(PQMAIL_VERSION)),
            (
                CborValue::from_i64(2),
                CborValue::Bytes(self.msg_id.to_vec()),
            ),
            (
                CborValue::from_i64(3),
                CborValue::Text(self.rfc5322_message_id.clone()),
            ),
            (CborValue::from_i64(4), self.from.to_cbor_value()?),
            (
                CborValue::from_i64(5),
                CborValue::Array(
                    self.to
                        .iter()
                        .map(MailboxAddr::to_cbor_value)
                        .collect::<Result<Vec<_>>>()?,
                ),
            ),
            (
                CborValue::from_i64(10),
                CborValue::Text(self.subject.clone()),
            ),
            (CborValue::from_i64(11), CborValue::from_i64(self.date_ms)),
        ];
        if !self.cc.is_empty() {
            entries.push((
                CborValue::from_i64(6),
                CborValue::Array(
                    self.cc
                        .iter()
                        .map(MailboxAddr::to_cbor_value)
                        .collect::<Result<Vec<_>>>()?,
                ),
            ));
        }
        if let Some(bcc) = &self.bcc {
            entries.push((CborValue::from_i64(7), bcc.to_cbor_value()?));
        }
        if let Some(sender) = &self.sender {
            entries.push((CborValue::from_i64(8), sender.to_cbor_value()?));
        }
        if !self.reply_to.is_empty() {
            entries.push((
                CborValue::from_i64(9),
                CborValue::Array(
                    self.reply_to
                        .iter()
                        .map(MailboxAddr::to_cbor_value)
                        .collect::<Result<Vec<_>>>()?,
                ),
            ));
        }
        if let Some(tz) = self.tz_offset_min {
            if !(-840..=840).contains(&tz) {
                return Err(Error::Envelope("tz_offset_min out of -840..=840".into()));
            }
            entries.push((CborValue::from_i64(12), CborValue::from_i64(i64::from(tz))));
        }
        if let Some(irt) = &self.in_reply_to {
            if irt.len() < 3 || irt.len() > 256 {
                return Err(Error::Envelope("invalid in_reply_to length".into()));
            }
            entries.push((CborValue::from_i64(13), CborValue::Text(irt.clone())));
        }
        if !self.references.is_empty() {
            let mut refs = Vec::with_capacity(self.references.len());
            for r in &self.references {
                if r.len() < 3 || r.len() > 256 {
                    return Err(Error::Envelope("invalid reference length".into()));
                }
                refs.push(CborValue::Text(r.clone()));
            }
            entries.push((CborValue::from_i64(14), CborValue::Array(refs)));
        }
        if let Some(tp) = &self.text_plain {
            if tp.len() > 1_048_576 {
                return Err(Error::Envelope("text_plain exceeds 1 MiB".into()));
            }
            entries.push((CborValue::from_i64(15), CborValue::Text(tp.clone())));
        }
        if let Some(th) = &self.text_html {
            if th.len() > 1_048_576 {
                return Err(Error::Envelope("text_html exceeds 1 MiB".into()));
            }
            entries.push((CborValue::from_i64(16), CborValue::Text(th.clone())));
        }
        if !self.parts.is_empty() {
            if self.parts.len() > MAX_MANIFEST_PARTS {
                return Err(Error::Envelope(format!(
                    "manifest parts exceeds maximum ({MAX_MANIFEST_PARTS})"
                )));
            }
            entries.push((
                CborValue::from_i64(17),
                CborValue::Array(
                    self.parts
                        .iter()
                        .map(MailPart::to_cbor_value)
                        .collect::<Result<Vec<_>>>()?,
                ),
            ));
        }
        if !self.extra_headers.is_empty() {
            let mut hdrs = Vec::with_capacity(self.extra_headers.len());
            for (k, v) in &self.extra_headers {
                if k.is_empty() || k.len() > 64 || v.len() > 2048 {
                    return Err(Error::Envelope("invalid extra_header length".into()));
                }
                hdrs.push((CborValue::Text(k.clone()), CborValue::Text(v.clone())));
            }
            entries.push((CborValue::from_i64(18), CborValue::Map(hdrs)));
        }
        if !self.structured_parts.is_empty() {
            let sp = self
                .structured_parts
                .iter()
                .map(StructuredPart::to_cbor_value)
                .collect::<Result<Vec<_>>>()?;
            entries.push((
                CborValue::from_i64(MANIFEST_KEY_STRUCTURED_PARTS),
                CborValue::Array(sp),
            ));
        }
        encode_deterministic(&CborValue::Map(entries))
    }

    /// Decode from a validated CBOR map.
    pub fn from_cbor_value(value: &CborValue, parse_ai_parts: bool) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("pqmail-manifest must be a CBOR map".into()))?;
        validate_extensible_map_keys(
            entries,
            &[
                1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18,
            ],
        )?;
        let version = value
            .map_get_int(1)
            .and_then(CborValue::as_u64)
            .ok_or_else(|| Error::Envelope("manifest missing v (1)".into()))?;
        if version != PQMAIL_VERSION {
            return Err(Error::Envelope(format!(
                "unsupported manifest v: {version}"
            )));
        }
        let msg_id: [u8; 16] = value
            .map_get_int(2)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("manifest invalid msg_id (2)".into()))?;
        let rfc5322_message_id = value
            .map_get_int(3)
            .and_then(CborValue::as_text)
            .filter(|s| s.len() >= 3 && s.len() <= 256)
            .ok_or_else(|| Error::Envelope("manifest invalid rfc5322_message_id (3)".into()))?
            .to_owned();
        let from = MailboxAddr::from_cbor_value(
            value
                .map_get_int(4)
                .ok_or_else(|| Error::Envelope("manifest missing from (4)".into()))?,
        )?;
        let to = value
            .map_get_int(5)
            .and_then(CborValue::as_array)
            .ok_or_else(|| Error::Envelope("manifest missing to (5)".into()))?
            .iter()
            .map(MailboxAddr::from_cbor_value)
            .collect::<Result<Vec<_>>>()?;
        let cc = match value.map_get_int(6) {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| Error::Envelope("manifest cc (6) must be non-empty array".into()))?
                .iter()
                .map(MailboxAddr::from_cbor_value)
                .collect::<Result<Vec<_>>>()?,
        };
        let bcc = match value.map_get_int(7) {
            None => None,
            Some(v) => Some(MailboxAddr::from_cbor_value(v)?),
        };
        let sender = match value.map_get_int(8) {
            None => None,
            Some(v) => Some(MailboxAddr::from_cbor_value(v)?),
        };
        let reply_to = match value.map_get_int(9) {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| {
                    Error::Envelope("manifest reply_to (9) must be non-empty array".into())
                })?
                .iter()
                .map(MailboxAddr::from_cbor_value)
                .collect::<Result<Vec<_>>>()?,
        };
        let subject = value
            .map_get_int(10)
            .and_then(CborValue::as_text)
            .filter(|s| s.len() <= 998)
            .ok_or_else(|| Error::Envelope("manifest invalid subject (10)".into()))?
            .to_owned();
        let date_ms = value
            .map_get_int(11)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Envelope("manifest invalid date_ms (11)".into()))?;
        let tz_offset_min = match value.map_get_int(12) {
            None => None,
            Some(v) => {
                let n = v
                    .as_i64()
                    .filter(|&n| (-840..=840).contains(&n))
                    .ok_or_else(|| Error::Envelope("invalid tz_offset_min (12)".into()))?;
                Some(n as i16)
            }
        };
        let in_reply_to = match value.map_get_int(13) {
            None => None,
            Some(v) => Some(
                v.as_text()
                    .filter(|s| s.len() >= 3 && s.len() <= 256)
                    .ok_or_else(|| Error::Envelope("invalid in_reply_to (13)".into()))?
                    .to_owned(),
            ),
        };
        let references = match value.map_get_int(14) {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .filter(|a| !a.is_empty())
                .ok_or_else(|| Error::Envelope("invalid references (14)".into()))?
                .iter()
                .map(|r| {
                    r.as_text()
                        .filter(|s| s.len() >= 3 && s.len() <= 256)
                        .map(str::to_owned)
                        .ok_or_else(|| Error::Envelope("invalid reference entry".into()))
                })
                .collect::<Result<Vec<_>>>()?,
        };
        let text_plain = match value.map_get_int(15) {
            None => None,
            Some(v) => Some(
                v.as_text()
                    .filter(|s| s.len() <= 1_048_576)
                    .ok_or_else(|| Error::Envelope("invalid text_plain (15)".into()))?
                    .to_owned(),
            ),
        };
        let text_html = match value.map_get_int(16) {
            None => None,
            Some(v) => Some(
                v.as_text()
                    .filter(|s| s.len() <= 1_048_576)
                    .ok_or_else(|| Error::Envelope("invalid text_html (16)".into()))?
                    .to_owned(),
            ),
        };
        let parts = match value.map_get_int(17) {
            None => Vec::new(),
            Some(v) => v
                .as_array()
                .filter(|a| !a.is_empty() && a.len() <= MAX_MANIFEST_PARTS)
                .ok_or_else(|| Error::Envelope("manifest parts (17) out of bounds".into()))?
                .iter()
                .map(MailPart::from_cbor_value)
                .collect::<Result<Vec<_>>>()?,
        };
        let mut extra_headers = BTreeMap::new();
        if let Some(v) = value.map_get_int(18) {
            let map = v
                .as_map()
                .ok_or_else(|| Error::Envelope("extra_headers (18) must be a map".into()))?;
            for (hk, hv) in map {
                let ks = hk
                    .as_text()
                    .filter(|s| !s.is_empty() && s.len() <= 64)
                    .ok_or_else(|| Error::Envelope("invalid extra_header key".into()))?;
                let vs = hv
                    .as_text()
                    .filter(|s| s.len() <= 2048)
                    .ok_or_else(|| Error::Envelope("invalid extra_header value".into()))?;
                extra_headers.insert(ks.to_owned(), vs.to_owned());
            }
        }
        if bcc.is_none() && to.is_empty() && cc.is_empty() {
            return Err(Error::Envelope(
                "manifest without bcc must have at least one to or cc recipient".into(),
            ));
        }
        if text_plain.is_none() && text_html.is_none() && parts.is_empty() {
            return Err(Error::Envelope(
                "manifest must include text_plain, text_html, or parts".into(),
            ));
        }
        let structured_parts = if parse_ai_parts {
            parse_structured_parts(value)?
        } else {
            Vec::new()
        };
        Ok(Self {
            msg_id,
            rfc5322_message_id,
            from,
            to,
            cc,
            bcc,
            sender,
            reply_to,
            subject,
            date_ms,
            tz_offset_min,
            in_reply_to,
            references,
            text_plain,
            text_html,
            parts,
            extra_headers,
            structured_parts,
        })
    }
}

/// Optional parameters when signing a manifest.
#[derive(Debug, Clone, Default)]
pub struct SignManifestOptions {
    /// Signer-claimed issuance time (`iat`, Unix seconds).
    pub iat: i64,
    /// Optional `PQMail-AI/1` non-human subject kind (automatically added to `crit`).
    pub subject_kind: Option<SubjectKind>,
    /// Optional `PQMail-AI/1` 32-byte `delegation_ref` (`-65539`).
    pub delegation_ref: Option<[u8; 32]>,
    /// Optional RFC 9921 `3161-ctt` timestamp bytes (`unprotected[270]`).
    pub timestamp_3161: Option<Vec<u8>>,
    /// Deterministic signature for reproducible vectors/tests.
    pub deterministic: bool,
}

/// Sign a [`PQMailManifest`] into a Tag 18 `COSE_Sign1` (`PQMailSignedManifest`).
pub fn sign_manifest(
    manifest: &PQMailManifest,
    signer: &SigningPrivateKey,
    opts: &SignManifestOptions,
) -> Result<Vec<u8>> {
    let manifest_bytes = manifest.to_cbor_bytes()?;
    let signer_kid = signer.public_key().kid();

    let mut crit = vec![CborValue::from_i64(15), CborValue::from_i64(16)];
    let mut prot_entries = vec![
        (
            CborValue::from_i64(1),
            CborValue::from_i64(signer.alg().as_cose()),
        ),
        (
            CborValue::from_i64(3),
            CborValue::Text(CONTENT_TYPE_MANIFEST.into()),
        ),
        (
            CborValue::from_i64(4),
            CborValue::Bytes(signer_kid.to_vec()),
        ),
        (
            CborValue::from_i64(15),
            CborValue::Map(vec![
                (
                    CborValue::from_i64(1),
                    CborValue::Text(manifest.from.uri.clone()),
                ),
                (CborValue::from_i64(6), CborValue::from_i64(opts.iat)),
            ]),
        ),
        (
            CborValue::from_i64(16),
            CborValue::Text(TYP_SIGNED_MANIFEST.into()),
        ),
    ];

    if let Some(kind) = opts.subject_kind {
        prot_entries.push((
            CborValue::from_i64(HEADER_AI_SUBJECT_KIND),
            CborValue::from_u64(kind.as_u64()),
        ));
        if kind != SubjectKind::Human {
            crit.push(CborValue::from_i64(HEADER_AI_SUBJECT_KIND));
        }
    }
    if let Some(dref) = opts.delegation_ref {
        prot_entries.push((
            CborValue::from_i64(HEADER_AI_DELEGATION_REF),
            CborValue::Bytes(dref.to_vec()),
        ));
    }
    prot_entries.push((CborValue::from_i64(2), CborValue::Array(crit)));

    let mut unprot_entries = Vec::new();
    if let Some(ts) = &opts.timestamp_3161 {
        if ts.is_empty() || ts.len() > MAX_TIMESTAMP_LEN {
            return Err(Error::Envelope("invalid 3161-ctt timestamp length".into()));
        }
        unprot_entries.push((
            CborValue::from_i64(HEADER_TIMESTAMP_3161),
            CborValue::Bytes(ts.clone()),
        ));
    }

    let signed = encode_sign1(
        signer,
        &CborValue::Map(prot_entries),
        &CborValue::Map(unprot_entries),
        &manifest_bytes,
        AAD_SIGNED_MANIFEST,
        opts.deterministic,
    )?;
    if signed.len() > MAX_SIGNED_MANIFEST_LEN {
        return Err(Error::Envelope(
            "signed manifest exceeds max padded envelope capacity".into(),
        ));
    }
    Ok(signed)
}

/// Options for verifying a `PQMailSignedManifest`.
#[derive(Debug, Clone, Copy)]
pub struct ManifestVerifyOptions {
    /// Current Unix timestamp in seconds (for live verification).
    pub now: i64,
    /// Optional independent time evidence (RFC 9921 `3161-ctt` timestamp or
    /// trusted server receipt time) enabling LTV historical verification.
    pub evidence_time: Option<i64>,
    /// Whether this verifier implements `PQMail-AI/1` (`urn:pqmail:ext:ai-v1`).
    pub support_ai_ext: bool,
}

impl ManifestVerifyOptions {
    /// Standard live verification without `PQMail-AI/1`.
    pub fn live(now: i64) -> Self {
        Self {
            now,
            evidence_time: None,
            support_ai_ext: false,
        }
    }

    /// Live verification with `PQMail-AI/1` support enabled.
    pub fn live_with_ai(now: i64) -> Self {
        Self {
            now,
            evidence_time: None,
            support_ai_ext: true,
        }
    }
}

/// Verified `PQMailSignedManifest`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedSignedManifest {
    /// Decoded email manifest.
    pub manifest: PQMailManifest,
    /// Raw canonical CBOR manifest bytes.
    pub manifest_bytes: Vec<u8>,
    /// Signer key `kid`.
    pub signer_kid: [u8; 32],
    /// Signer-claimed `iat`.
    pub iat: i64,
    /// Optional RFC 9921 `3161-ctt` timestamp bytes (`unprotected[270]`).
    pub timestamp_3161: Option<Vec<u8>>,
    /// Verified `PQMail-AI/1` attribution (defaults to `Human` when AI ext is unused).
    pub ai_attribution: AiAttribution,
}

/// Verify a `PQMailSignedManifest` against the sender's [`VerifiedKeyBundle`].
pub fn verify_signed_manifest(
    cose_bytes: &[u8],
    sender_bundle: &VerifiedKeyBundle,
    opts: ManifestVerifyOptions,
) -> Result<VerifiedSignedManifest> {
    if cose_bytes.len() > MAX_SIGNED_MANIFEST_LEN {
        return Err(Error::Envelope(
            "signed manifest exceeds max padded envelope capacity".into(),
        ));
    }
    let understood = if opts.support_ai_ext {
        &[HEADER_AI_SUBJECT_KIND, HEADER_AI_DELEGATION_REF][..]
    } else {
        &[][..]
    };
    let parsed = parse_sign1(
        cose_bytes,
        CONTENT_TYPE_MANIFEST,
        TYP_SIGNED_MANIFEST,
        understood,
    )?;

    let signer = sender_bundle
        .find_signing_key(&parsed.kid)
        .ok_or_else(|| Error::Envelope("unknown signer kid".into()))?;
    if parsed.alg != signer.alg {
        return Err(Error::Envelope("signer algorithm mismatch".into()));
    }

    let b_issued = sender_bundle.payload.issued_at;
    let b_expires = sender_bundle.payload.expires_at;
    if let Some(ev_time) = opts.evidence_time {
        if ev_time >= b_expires {
            return Err(Error::Envelope(
                "sender bundle expired before evidence_time".into(),
            ));
        }
        if !signer.is_valid_at(ev_time, 0) {
            return Err(Error::Envelope(
                "missing valid time evidence: key inactive at evidence_time".into(),
            ));
        }
        if signer.valid_from > parsed.iat.saturating_add(MAX_CLOCK_SKEW_SECS)
            || parsed.iat > ev_time.saturating_add(MAX_CLOCK_SKEW_SECS)
        {
            return Err(Error::Envelope(
                "iat inconsistent with evidence_time".into(),
            ));
        }
    } else {
        if b_issued > opts.now.saturating_add(MAX_CLOCK_SKEW_SECS) || opts.now >= b_expires {
            return Err(Error::Envelope("sender bundle outside validity".into()));
        }
        if let Some(rev) = signer.revoked_at
            && opts.now >= rev
        {
            return Err(Error::Envelope(
                "missing valid time evidence for revoked signing key".into(),
            ));
        }
        if !signer.is_valid_at(parsed.iat, MAX_CLOCK_SKEW_SECS)
            || parsed.iat > opts.now.saturating_add(MAX_CLOCK_SKEW_SECS)
        {
            return Err(Error::Envelope("signature outside key validity".into()));
        }
    }

    let ai_attribution = verify_ai_attribution(
        &parsed.protected,
        &parsed.crit,
        signer.restricted_to_extension.as_deref(),
        signer.allowed_subject_kind,
        opts.support_ai_ext,
    )?;

    let manifest = PQMailManifest::from_cbor_value(&parsed.payload, opts.support_ai_ext)?;
    if parsed.iss != manifest.from.uri {
        return Err(Error::Envelope("iss != Manifest.from.uri".into()));
    }
    if parsed.iss != sender_bundle.payload.address {
        return Err(Error::Envelope("iss != sender bundle address".into()));
    }

    let tbs = parsed.sig_structure(AAD_SIGNED_MANIFEST)?;
    verify_raw_signature(
        signer.alg,
        &signer.public_key.pub_bytes,
        &tbs,
        &parsed.signature,
    )?;

    let timestamp_3161 = match parsed.unprotected.map_get_int(HEADER_TIMESTAMP_3161) {
        None => None,
        Some(v) => {
            let b = v
                .as_bytes()
                .filter(|b| !b.is_empty() && b.len() <= MAX_TIMESTAMP_LEN)
                .ok_or_else(|| Error::Envelope("invalid 3161-ctt timestamp (270)".into()))?;
            Some(b.to_vec())
        }
    };

    Ok(VerifiedSignedManifest {
        manifest,
        manifest_bytes: parsed.payload_bytes,
        signer_kid: parsed.kid,
        iat: parsed.iat,
        timestamp_3161,
        ai_attribution,
    })
}

/// Recipient slot inside `PQMailEnvelope.recipients`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PQMailRecipient {
    /// Recipient encryption key `kid` (`1`).
    pub kid: [u8; 32],
    /// HPKE encapsulated key `enc` (`1120` for X-Wing, `1568` for ML-KEM-1024) (`2`).
    pub enc: Vec<u8>,
    /// Fixed 48-byte HPKE ciphertext (`32 B MEK || 16 B tag`) (`3`).
    pub ciphertext: [u8; 48],
}

impl PQMailRecipient {
    /// Encode to CBOR map.
    pub fn to_cbor_value(&self) -> CborValue {
        CborValue::Map(vec![
            (CborValue::from_i64(1), CborValue::Bytes(self.kid.to_vec())),
            (CborValue::from_i64(2), CborValue::Bytes(self.enc.clone())),
            (
                CborValue::from_i64(3),
                CborValue::Bytes(self.ciphertext.to_vec()),
            ),
        ])
    }

    /// Decode from CBOR map.
    pub fn from_cbor_value(value: &CborValue) -> Result<Self> {
        let entries = value
            .as_map()
            .ok_or_else(|| Error::Envelope("pqmail-recipient must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3])?;
        let kid: [u8; 32] = value
            .map_get_int(1)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid recipient kid (1)".into()))?;
        let enc = value
            .map_get_int(2)
            .and_then(CborValue::as_bytes)
            .filter(|b| {
                b.len() == EncryptionAlg::XWing.enc_len()
                    || b.len() == EncryptionAlg::MlKem1024.enc_len()
            })
            .ok_or_else(|| Error::Envelope("invalid recipient enc length (2)".into()))?
            .to_vec();
        let ciphertext: [u8; 48] = value
            .map_get_int(3)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid recipient ciphertext length (3)".into()))?;
        Ok(Self {
            kid,
            enc,
            ciphertext,
        })
    }
}

/// Top-level `PQMailEnvelope` (`application/pqmail+cbor; version=1`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PQMailEnvelope {
    /// 128-bit message ID matching inner `Manifest.msg_id` (`2`).
    pub msg_id: [u8; 16],
    /// Symmetric AEAD used for `encrypted_manifest` (`3`).
    pub aead_alg: AeadAlg,
    /// Per-recipient HPKE entries (`4`).
    pub recipients: Vec<PQMailRecipient>,
    /// 32-byte `HKDF-Expand-SHA256(MEK, "pqmail/v1/commitment" || msg_id, 32)` (`5`).
    pub commitment: [u8; 32],
    /// AEAD-encrypted ISO/IEC 7816-4 padded `PQMailSignedManifest` (`6`).
    pub encrypted_manifest: Vec<u8>,
}

impl PQMailEnvelope {
    /// Encode to strict Core Deterministic CBOR.
    pub fn to_cbor_bytes(&self) -> Result<Vec<u8>> {
        if self.recipients.is_empty() || self.recipients.len() > MAX_ENVELOPE_RECIPIENTS {
            return Err(Error::Envelope(format!(
                "envelope recipients count must be in 1..={MAX_ENVELOPE_RECIPIENTS}"
            )));
        }
        if self.encrypted_manifest.len() < MIN_ENCRYPTED_MANIFEST_LEN
            || self.encrypted_manifest.len() > MAX_ENCRYPTED_MANIFEST_LEN
        {
            return Err(Error::Envelope(
                "encrypted_manifest length out of bounds".into(),
            ));
        }
        let rec_vals = self
            .recipients
            .iter()
            .map(PQMailRecipient::to_cbor_value)
            .collect();
        encode_deterministic(&CborValue::Map(vec![
            (CborValue::from_i64(1), CborValue::from_u64(PQMAIL_VERSION)),
            (
                CborValue::from_i64(2),
                CborValue::Bytes(self.msg_id.to_vec()),
            ),
            (
                CborValue::from_i64(3),
                CborValue::from_i64(self.aead_alg.as_cose()),
            ),
            (CborValue::from_i64(4), CborValue::Array(rec_vals)),
            (
                CborValue::from_i64(5),
                CborValue::Bytes(self.commitment.to_vec()),
            ),
            (
                CborValue::from_i64(6),
                CborValue::Bytes(self.encrypted_manifest.clone()),
            ),
        ]))
    }

    /// Decode from strict Core Deterministic CBOR.
    pub fn from_cbor_bytes(bytes: &[u8]) -> Result<Self> {
        let root = decode_deterministic(bytes)?;
        let entries = root
            .as_map()
            .ok_or_else(|| Error::Envelope("pqmail-envelope must be a CBOR map".into()))?;
        validate_extensible_map_keys(entries, &[1, 2, 3, 4, 5, 6])?;
        let version = root
            .map_get_int(1)
            .and_then(CborValue::as_u64)
            .ok_or_else(|| Error::Envelope("envelope missing v (1)".into()))?;
        if version != PQMAIL_VERSION {
            return Err(Error::Envelope(format!(
                "unsupported envelope v: {version}"
            )));
        }
        let msg_id: [u8; 16] = root
            .map_get_int(2)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid envelope msg_id (2)".into()))?;
        let aead_raw = root
            .map_get_int(3)
            .and_then(CborValue::as_i64)
            .ok_or_else(|| Error::Envelope("missing envelope aead_alg (3)".into()))?;
        let aead_alg = AeadAlg::from_cose(aead_raw)?;
        let recipients = root
            .map_get_int(4)
            .and_then(CborValue::as_array)
            .filter(|a| !a.is_empty() && a.len() <= MAX_ENVELOPE_RECIPIENTS)
            .ok_or_else(|| {
                Error::Envelope(format!(
                    "envelope recipients (4) count must be in 1..={MAX_ENVELOPE_RECIPIENTS}"
                ))
            })?
            .iter()
            .map(PQMailRecipient::from_cbor_value)
            .collect::<Result<Vec<_>>>()?;
        let commitment: [u8; 32] = root
            .map_get_int(5)
            .and_then(CborValue::as_bytes)
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| Error::Envelope("invalid envelope commitment (5)".into()))?;
        let encrypted_manifest = root
            .map_get_int(6)
            .and_then(CborValue::as_bytes)
            .filter(|b| {
                b.len() >= MIN_ENCRYPTED_MANIFEST_LEN && b.len() <= MAX_ENCRYPTED_MANIFEST_LEN
            })
            .ok_or_else(|| Error::Envelope("encrypted_manifest size out of range (6)".into()))?
            .to_vec();
        Ok(Self {
            msg_id,
            aead_alg,
            recipients,
            commitment,
            encrypted_manifest,
        })
    }
}

/// Target `(recipient_address, encryption_public_key)` for sealing an envelope.
#[derive(Debug, Clone)]
pub struct RecipientTarget {
    /// Canonical wire `mailto:` URI of this recipient (may be an alias).
    pub address: String,
    /// Recipient's validated encryption AKP public key.
    pub encryption_key: AkpPublicKey,
}

/// Derived symmetric keys & verified plaintext produced by [`open_envelope`].
#[derive(Debug, Clone)]
pub struct OpenedEnvelope {
    /// Decrypted 32-byte `MEK`.
    pub mek: Zeroizing<[u8; 32]>,
    /// Verified 32-byte `MEK` commitment.
    pub commitment: [u8; 32],
    /// Derived 32-byte manifest AEAD key.
    pub manifest_key: Zeroizing<[u8; 32]>,
    /// Derived 12-byte manifest AEAD nonce.
    pub manifest_nonce: [u8; 12],
    /// Canonical manifest AEAD AAD bytes.
    pub manifest_aad: Vec<u8>,
    /// Raw padded plaintext length (power-of-two bucket size).
    pub padded_len: usize,
    /// Raw `PQMailSignedManifest` bytes (before padding).
    pub signed_manifest_bytes: Vec<u8>,
    /// Verified signed manifest and AI attribution.
    pub verified: VerifiedSignedManifest,
}

/// Build HPKE recipient `info = CanonicalCBOR(["pqmail/v1/recipient", recipient_address, msg_id, kid])`.
pub fn recipient_hpke_info(
    recipient_address: &str,
    msg_id: &[u8; 16],
    kid: &[u8; 32],
) -> Result<Vec<u8>> {
    parse_wire_mailto(recipient_address)?;
    encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/v1/recipient".into()),
        CborValue::Text(recipient_address.to_owned()),
        CborValue::Bytes(msg_id.to_vec()),
        CborValue::Bytes(kid.to_vec()),
    ]))
}

/// Derived symmetric manifest secrets for an envelope.
#[derive(Debug, Clone)]
pub struct ManifestSecrets {
    /// 32-byte `HKDF-Expand-SHA256(MEK, "pqmail/v1/commitment" || msg_id, 32)`.
    pub commitment: [u8; 32],
    /// 32-byte manifest AEAD key.
    pub key: Zeroizing<[u8; 32]>,
    /// 12-byte manifest AEAD nonce.
    pub nonce: [u8; 12],
    /// Canonical CBOR manifest AEAD AAD.
    pub aad: Vec<u8>,
}

/// Derive `commitment`, `manifest_key`, `manifest_nonce`, and `manifest_aad`
/// from `(MEK, msg_id, aead_alg)`.
pub fn derive_manifest_secrets(
    mek: &[u8; 32],
    msg_id: &[u8; 16],
    aead_alg: AeadAlg,
) -> Result<ManifestSecrets> {
    let commitment_vec = hkdf_expand_sha256(mek, b"pqmail/v1/commitment", msg_id, 32)?;
    let key_vec = hkdf_expand_sha256(mek, b"pqmail/v1/manifest-key", msg_id, 32)?;
    let nonce_vec = hkdf_expand_sha256(mek, b"pqmail/v1/manifest-nonce", msg_id, 12)?;
    let aad = encode_deterministic(&CborValue::Array(vec![
        CborValue::Text("pqmail/v1/manifest".into()),
        CborValue::from_i64(aead_alg.as_cose()),
        CborValue::Bytes(msg_id.to_vec()),
    ]))?;
    let mut commitment = [0u8; 32];
    commitment.copy_from_slice(&commitment_vec);
    let mut key = Zeroizing::new([0u8; 32]);
    key.copy_from_slice(&key_vec);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&nonce_vec);
    Ok(ManifestSecrets {
        commitment,
        key,
        nonce,
        aad,
    })
}

/// Sign and seal a `PQMailEnvelope` for the specified recipients (for To/Cc
/// envelopes, `manifest.bcc` MUST be `None`; for Bcc envelopes, `manifest.bcc`
/// MUST be `Some(target)` and `targets.len() == 1`).
pub fn seal_envelope(
    manifest: &PQMailManifest,
    signer: &SigningPrivateKey,
    sign_opts: &SignManifestOptions,
    targets: &[RecipientTarget],
    aead_alg: AeadAlg,
) -> Result<(Vec<u8>, Zeroizing<[u8; 32]>)> {
    if targets.is_empty() {
        return Err(Error::Envelope(
            "at least one recipient target is required".into(),
        ));
    }
    if let Some(bcc) = &manifest.bcc
        && (targets.len() != 1 || targets[0].address != bcc.uri)
    {
        return Err(Error::Envelope(
            "Bcc envelope must have exactly one target matching Manifest.bcc".into(),
        ));
    }
    if manifest.bcc.is_none()
        && targets.iter().any(|target| {
            !manifest
                .to
                .iter()
                .chain(&manifest.cc)
                .any(|addr| addr.uri == target.address)
        })
    {
        return Err(Error::Envelope("recipient absent from signed To/Cc".into()));
    }
    let signed_manifest = sign_manifest(manifest, signer, sign_opts)?;
    let mut mek = Zeroizing::new([0u8; 32]);
    getrandom::fill(mek.as_mut()).map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;

    let envelope_bytes =
        seal_signed_manifest_with_mek(manifest.msg_id, &signed_manifest, &mek, targets, aead_alg)?;
    Ok((envelope_bytes, mek))
}

/// Seal an already-signed `PQMailSignedManifest` with an explicit 32-byte `MEK`.
pub fn seal_signed_manifest_with_mek(
    msg_id: [u8; 16],
    signed_manifest_bytes: &[u8],
    mek: &[u8; 32],
    targets: &[RecipientTarget],
    aead_alg: AeadAlg,
) -> Result<Vec<u8>> {
    if !(1..=MAX_ENVELOPE_RECIPIENTS).contains(&targets.len()) {
        return Err(Error::Envelope(format!(
            "envelope recipients count must be in 1..={MAX_ENVELOPE_RECIPIENTS}"
        )));
    }
    let padded = pad_iso7816_bucket(signed_manifest_bytes)?;
    let secrets = derive_manifest_secrets(mek, &msg_id, aead_alg)?;
    let encrypted_manifest = aead_seal(
        aead_alg,
        &secrets.key,
        &secrets.nonce,
        &secrets.aad,
        &padded,
    )?;

    let mut recipients = Vec::with_capacity(targets.len());
    let mut kid_counts = HashMap::new();
    for target in targets {
        let kid = target.encryption_key.kid();
        let count = kid_counts.entry(kid).or_insert(0);
        *count += 1;
        if *count > MAX_KID_MATCH_ATTEMPTS {
            return Err(Error::Envelope(format!(
                "too many recipient entries matching kid (max {MAX_KID_MATCH_ATTEMPTS})"
            )));
        }
        let info = recipient_hpke_info(&target.address, &msg_id, &kid)?;
        let (enc, ciphertext) = hpke_seal_mek(&target.encryption_key, &info, mek)?;
        recipients.push(PQMailRecipient {
            kid,
            enc,
            ciphertext,
        });
    }

    let env = PQMailEnvelope {
        msg_id,
        aead_alg,
        recipients,
        commitment: secrets.commitment,
        encrypted_manifest,
    };
    env.to_cbor_bytes()
}

/// Decrypt, verify commitment, unpad, verify sender signature, and enforce
/// anti-surreptitious-forwarding & Bcc isolation on a `PQMailEnvelope`.
pub fn open_envelope(
    envelope_bytes: &[u8],
    recipient_address: &str,
    recipient_key: &EncryptionPrivateKey,
    sender_bundle: &VerifiedKeyBundle,
    verify_opts: ManifestVerifyOptions,
) -> Result<OpenedEnvelope> {
    parse_wire_mailto(recipient_address)?;
    let env = PQMailEnvelope::from_cbor_bytes(envelope_bytes)?;
    let kid = recipient_key.public_key().kid();
    let info = recipient_hpke_info(recipient_address, &env.msg_id, &kid)?;

    let mut matched_mek: Option<Zeroizing<[u8; 32]>> = None;
    let mut kid_attempts = 0usize;
    for rec in &env.recipients {
        if rec.kid != kid {
            continue;
        }
        kid_attempts += 1;
        if kid_attempts > MAX_KID_MATCH_ATTEMPTS {
            return Err(Error::Envelope(format!(
                "too many recipient entries matching kid (max {MAX_KID_MATCH_ATTEMPTS})"
            )));
        }
        let Ok(candidate) = hpke_open_mek(recipient_key, &rec.enc, &info, &rec.ciphertext) else {
            continue;
        };
        let expected_comm =
            hkdf_expand_sha256(&*candidate, b"pqmail/v1/commitment", &env.msg_id, 32)?;
        if ct_eq(&expected_comm, &env.commitment) {
            matched_mek = Some(candidate);
            break;
        }
    }
    let mek = matched_mek.ok_or_else(|| {
        Error::Envelope("no recipient entry passed HPKE and commitment checks".into())
    })?;

    let secrets = derive_manifest_secrets(&mek, &env.msg_id, env.aead_alg)?;
    let padded = aead_open(
        env.aead_alg,
        &secrets.key,
        &secrets.nonce,
        &secrets.aad,
        &env.encrypted_manifest,
    )?;
    let padded_len = padded.len();
    let signed_manifest_bytes = unpad_iso7816(&padded)?.to_vec();
    let verified = verify_signed_manifest(&signed_manifest_bytes, sender_bundle, verify_opts)?;

    if verified.manifest.msg_id != env.msg_id {
        return Err(Error::Envelope("Manifest.msg_id != Envelope.msg_id".into()));
    }

    if let Some(bcc) = &verified.manifest.bcc {
        if bcc.uri != recipient_address {
            return Err(Error::SurreptitiousForwarding(
                "Bcc recipient mismatch".into(),
            ));
        }
        if env.recipients.len() != 1 {
            return Err(Error::Envelope(
                "Bcc envelope must have exactly one recipient".into(),
            ));
        }
    } else {
        let intended = verified
            .manifest
            .to
            .iter()
            .chain(verified.manifest.cc.iter())
            .any(|addr| addr.uri == recipient_address);
        if !intended {
            return Err(Error::SurreptitiousForwarding(
                "recipient intent mismatch".into(),
            ));
        }
    }

    Ok(OpenedEnvelope {
        mek,
        commitment: secrets.commitment,
        manifest_key: secrets.key,
        manifest_nonce: secrets.nonce,
        manifest_aad: secrets.aad,
        padded_len,
        signed_manifest_bytes,
        verified,
    })
}
