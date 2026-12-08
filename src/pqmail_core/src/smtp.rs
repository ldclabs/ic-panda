//! RFC 1847 `multipart/encrypted` and RFC 2387 `multipart/related` MIME
//! packaging, parsing, outer `From` anti-spoofing checks, and `PQMail-Key`
//! header encoding (PQMail/1 Section 5).

use crate::{
    Error, MAX_KEY_BUNDLE_HEADER_LEN, MAX_MIME_HEADERS, MAX_MIME_PARTS,
    MEDIA_TYPE_ENCRYPTED_CONTROL, Result,
    bundle::VerifiedKeyBundle,
    crypto::EncryptionPrivateKey,
    envelope::{EncryptedBlobRef, ManifestVerifyOptions, OpenedEnvelope, PartData, open_envelope},
    identity::{MailboxIdentity, normalize_smtp, parse_wire_mailto},
    stream::open_blob,
};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ops::ControlFlow;

/// Sibling encrypted blob part carried inside RFC 2387 `multipart/related`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MimeBlobPart {
    /// Content-ID without `<` / `>`.
    pub content_id: String,
    /// Raw encrypted chunk stream bytes.
    pub ciphertext: Vec<u8>,
}

/// Parsed outer SMTP / MIME wrapper around a `PQMailEnvelope`.
#[derive(Debug, Clone)]
pub struct ParsedPqmailMime {
    /// Lowercased outer header map (multi-valued headers joined by `\n`).
    pub headers: BTreeMap<String, String>,
    /// Outer `Message-ID` header value if present.
    pub outer_message_id: Option<String>,
    /// Outer `From` raw header value if present.
    pub outer_from: Option<String>,
    /// Raw `PQMailEnvelope` CBOR bytes extracted from RFC 1847 Part 2.
    pub envelope_bytes: Vec<u8>,
    /// Sibling MIME blob parts keyed by bare `Content-ID` (without `<` / `>`).
    pub sibling_blobs: Vec<MimeBlobPart>,
}

/// Verified SMTP `PQMail/1` message including decrypted envelope, sibling
/// MIME blobs, and outer `From` alignment check.
#[derive(Debug, Clone)]
pub struct OpenedPqmailMime {
    /// Outer RFC 5322 `Message-ID`.
    pub outer_message_id: Option<String>,
    /// Parsed outer `From` identity (guaranteed to match signed inner `from`).
    pub outer_from: MailboxIdentity,
    /// Opened and verified envelope.
    pub opened: OpenedEnvelope,
    /// Decrypted sibling MIME blobs keyed by `mime_cid`.
    pub decrypted_blobs: BTreeMap<String, Vec<u8>>,
}

/// Format a Unix timestamp for the SMTP Date header in UTC.
pub fn format_rfc5322_utc(unix_secs: i64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let secs = unix_secs.max(0);
    let days = secs / 86_400;
    let rem = secs % 86_400;
    let hour = rem / 3600;
    let min = (rem % 3600) / 60;
    let sec = rem % 60;
    let dow = DAYS[(days % 7) as usize];
    // Howard Hinnant's civil_from_days algorithm.
    let z = days + 719_468;
    let era = z / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if month <= 2 { y + 1 } else { y };
    format!(
        "{dow}, {day:02} {} {year:04} {hour:02}:{min:02}:{sec:02} +0000",
        MONTHS[(month - 1) as usize]
    )
}

/// Fold base64 text at 76-character CRLF lines (RFC 2045).
pub fn fold_base64_crlf(bytes: &[u8]) -> String {
    let encoded = BASE64.encode(bytes);
    let mut out = String::with_capacity(encoded.len() + (encoded.len() / 76) * 2);
    for (idx, chunk) in encoded.as_bytes().chunks(76).enumerate() {
        if idx > 0 {
            out.push_str("\r\n");
        }
        out.push_str(std::str::from_utf8(chunk).expect("base64 is ASCII"));
    }
    out
}

/// Format the `PQMail-Key` Profile 0 header value (`v=1; bundle=<base64>`).
pub fn format_pqmail_key_header(bundle_cose_bytes: &[u8]) -> String {
    format!("v=1; bundle={}", BASE64.encode(bundle_cose_bytes))
}

/// Parse a `PQMail-Key` header value and return the decoded CBOR bytes.
pub fn parse_pqmail_key_header(header_value: &str) -> Result<Vec<u8>> {
    // Allow generous room for RFC 2045 base64 expansion (4/3) plus folding whitespace.
    if header_value.len() > MAX_KEY_BUNDLE_HEADER_LEN * 2 {
        return Err(Error::Mime("PQMail-Key header exceeds size limit".into()));
    }
    let mut version_ok = false;
    let mut bundle_b64: Option<String> = None;
    for part in header_value.split(';') {
        let trimmed = part.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            return Err(Error::Mime("malformed PQMail-Key parameter".into()));
        };
        let key = k.trim().to_ascii_lowercase();
        let val = v.trim();
        match key.as_str() {
            "v" => {
                if val == "1" && !version_ok {
                    version_ok = true;
                } else {
                    return Err(Error::Mime(format!(
                        "unsupported PQMail-Key version: {val}"
                    )));
                }
            }
            "bundle" if bundle_b64.is_some() => {
                return Err(Error::Mime("duplicate PQMail-Key bundle".into()));
            }
            "bundle" => {
                let compact: String = val.chars().filter(|c| !c.is_ascii_whitespace()).collect();
                bundle_b64 = Some(compact);
            }
            _ => {}
        }
    }
    if !version_ok {
        return Err(Error::Mime("PQMail-Key header missing v=1".into()));
    }
    let b64 = bundle_b64.ok_or_else(|| Error::Mime("PQMail-Key header missing bundle=".into()))?;
    let max_b64_len = MAX_KEY_BUNDLE_HEADER_LEN.div_ceil(3) * 4;
    if b64.len() > max_b64_len {
        return Err(Error::Mime("PQMail-Key bundle exceeds size limit".into()));
    }
    let raw = BASE64
        .decode(b64.as_bytes())
        .map_err(|_| Error::Mime("invalid base64 in PQMail-Key header".into()))?;
    if raw.len() > MAX_KEY_BUNDLE_HEADER_LEN {
        return Err(Error::Mime("PQMail-Key bundle exceeds size limit".into()));
    }
    Ok(raw)
}

/// Parameters for building a standards-compliant RFC 1847 / RFC 2387 PQMail MIME message.
#[derive(Debug, Clone)]
pub struct BuildPqmailMime<'a> {
    /// Outer `From` header (e.g. `"Alice <alice@example.com>"` or `"<alice@example.com>"`).
    pub outer_from: &'a str,
    /// Outer `To` header(s).
    pub outer_to: &'a str,
    /// Optional outer `Cc` header.
    pub outer_cc: Option<&'a str>,
    /// Outer `Date` RFC 5322 string.
    pub outer_date: &'a str,
    /// Outer `Message-ID` (MUST be distinct for Bcc copies!).
    pub outer_message_id: &'a str,
    /// Optional `PQMail-Key` header value (for Profile 0 cold-start).
    pub pqmail_key_header: Option<&'a str>,
    /// Raw `PQMailEnvelope` CBOR bytes.
    pub envelope_bytes: &'a [u8],
    /// Optional sibling encrypted blobs carried in RFC 2387 `multipart/related`.
    pub sibling_blobs: &'a [MimeBlobPart],
}

/// Build an RFC 1847 `multipart/encrypted` (or RFC 2387 `multipart/related`
/// wrapping RFC 1847 + sibling blobs) raw `.eml` message.
///
/// Outer `Subject` is fixed to `"..."` and `Bcc`, `In-Reply-To`, `References`
/// are never emitted on the outer headers.
pub fn build_pqmail_mime(params: &BuildPqmailMime<'_>) -> Result<String> {
    if params.sibling_blobs.len() > MAX_MIME_PARTS {
        return Err(Error::Mime("too many MIME parts".into()));
    }
    if [
        Some(params.outer_from),
        Some(params.outer_to),
        params.outer_cc,
        Some(params.outer_date),
        Some(params.outer_message_id),
    ]
    .into_iter()
    .flatten()
    .any(|s| s.chars().any(char::is_control))
        || params.sibling_blobs.iter().any(|b| {
            b.content_id.is_empty()
                || b.content_id
                    .chars()
                    .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '<' | '>'))
        })
    {
        return Err(Error::Mime("invalid outer MIME header".into()));
    }
    let mut enc_rand = [0u8; 12];
    getrandom::fill(&mut enc_rand).map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
    let enc_boundary = format!("pqmail-enc-{}", hex::encode(enc_rand));

    let mut headers = String::new();
    headers.push_str(&format!("From: {}\r\n", params.outer_from));
    headers.push_str(&format!("To: {}\r\n", params.outer_to));
    if let Some(cc) = params.outer_cc
        && !cc.trim().is_empty()
    {
        headers.push_str(&format!("Cc: {}\r\n", cc));
    }
    headers.push_str("Subject: ...\r\n");
    headers.push_str(&format!("Date: {}\r\n", params.outer_date));
    headers.push_str(&format!("Message-ID: {}\r\n", params.outer_message_id));
    if let Some(pk) = params.pqmail_key_header {
        let key = parse_pqmail_key_header(pk)?;
        let folded = fold_base64_crlf(&key).replace("\r\n", "\r\n ");
        headers.push_str(&format!("PQMail-Key: v=1; bundle=\r\n {folded}\r\n"));
    }
    headers.push_str("MIME-Version: 1.0\r\n");

    let enc_body = format!(
        "--{enc_boundary}\r\n\
Content-Type: {MEDIA_TYPE_ENCRYPTED_CONTROL}\r\n\
Content-Transfer-Encoding: 7bit\r\n\
\r\n\
Version: 1\r\n\
--{enc_boundary}\r\n\
Content-Type: application/octet-stream; name=\"envelope.pqmail\"\r\n\
Content-Description: PQMail/1 Encrypted Envelope\r\n\
Content-Disposition: inline; filename=\"envelope.pqmail\"\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{}\r\n\
--{enc_boundary}--\r\n",
        fold_base64_crlf(params.envelope_bytes)
    );

    if params.sibling_blobs.is_empty() {
        headers.push_str(&format!(
            "Content-Type: multipart/encrypted; protocol=\"{MEDIA_TYPE_ENCRYPTED_CONTROL}\"; boundary=\"{enc_boundary}\"\r\n\r\n"
        ));
        headers.push_str(&enc_body);
        return Ok(headers);
    }

    let mut rel_rand = [0u8; 12];
    getrandom::fill(&mut rel_rand).map_err(|e| Error::Crypto(format!("OS RNG failure: {e}")))?;
    let rel_boundary = format!("pqmail-rel-{}", hex::encode(rel_rand));

    headers.push_str(&format!(
        "Content-Type: multipart/related; type=\"multipart/encrypted\"; boundary=\"{rel_boundary}\"\r\n\r\n"
    ));
    headers.push_str(&format!(
        "--{rel_boundary}\r\n\
Content-Type: multipart/encrypted; protocol=\"{MEDIA_TYPE_ENCRYPTED_CONTROL}\"; boundary=\"{enc_boundary}\"\r\n\
\r\n\
{enc_body}\r\n"
    ));
    for blob in params.sibling_blobs {
        headers.push_str(&format!(
            "--{rel_boundary}\r\n\
Content-Type: application/octet-stream\r\n\
Content-ID: <{}>\r\n\
Content-Transfer-Encoding: base64\r\n\
\r\n\
{}\r\n",
            blob.content_id,
            fold_base64_crlf(&blob.ciphertext)
        ));
    }
    headers.push_str(&format!("--{rel_boundary}--\r\n"));
    Ok(headers)
}

#[derive(Debug, Clone)]
struct MimeEntity<'a> {
    headers: BTreeMap<String, String>,
    content_type: String,
    media_type: String,
    body: &'a str,
}

fn parse_mime_entity(raw: &str) -> Result<MimeEntity<'_>> {
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .ok_or_else(|| Error::Mime("missing MIME header terminator".into()))?;
    let mut unfolded = Vec::<String>::new();
    for line in head.split("\r\n") {
        if (line.starts_with(' ') || line.starts_with('\t')) && !unfolded.is_empty() {
            let last = unfolded.last_mut().expect("non-empty");
            last.push(' ');
            last.push_str(line.trim_start_matches([' ', '\t']));
        } else if !line.is_empty() {
            if unfolded.len() >= MAX_MIME_HEADERS {
                return Err(Error::Mime("too many MIME headers".into()));
            }
            unfolded.push(line.to_owned());
        }
    }
    let mut headers = BTreeMap::new();
    for line in unfolded {
        let Some((name, val)) = line.split_once(':') else {
            return Err(Error::Mime(format!("malformed MIME header: {line}")));
        };
        let key = name.trim().to_ascii_lowercase();
        let val = val.trim().to_owned();
        headers
            .entry(key)
            .and_modify(|existing: &mut String| {
                existing.push('\n');
                existing.push_str(&val);
            })
            .or_insert(val);
    }
    let content_type = headers
        .get("content-type")
        .cloned()
        .ok_or_else(|| Error::Mime("missing Content-Type header".into()))?;
    let media_type = mime_media_type(&content_type).to_ascii_lowercase();
    Ok(MimeEntity {
        headers,
        content_type,
        media_type,
        body,
    })
}

fn mime_media_type(content_type: &str) -> &str {
    content_type.split(';').next().unwrap_or("").trim()
}

// Recognize the declaration independently of the limits on parsing a PQMail entity.
fn declared_content_type(head: &str) -> Option<String> {
    let mut lines = head.split("\r\n");
    let value = lines.find_map(|line| {
        let (name, value) = line.split_once(':')?;
        (!line.starts_with([' ', '\t']) && name.trim().eq_ignore_ascii_case("content-type"))
            .then_some(value.trim())
    })?;
    let mut value = value.to_owned();
    for line in lines.take_while(|line| line.starts_with([' ', '\t'])) {
        value.push(' ');
        value.push_str(line.trim_start_matches([' ', '\t']));
    }
    Some(value)
}

fn extract_param<'a>(header_value: &'a str, param_name: &str) -> Option<&'a str> {
    for part in header_value.split(';').skip(1) {
        let trimmed = part.trim();
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(param_name) {
            let val = v.trim();
            if val.len() >= 2 && val.starts_with('"') && val.ends_with('"') {
                return Some(&val[1..val.len() - 1]);
            }
            return Some(val);
        }
    }
    None
}

fn visit_mime_parts<'a>(
    content_type: &str,
    body: &'a str,
    mut visit: impl FnMut(&'a str) -> Result<ControlFlow<()>>,
) -> Result<()> {
    let boundary = extract_param(content_type, "boundary")
        .ok_or_else(|| Error::Mime("missing MIME boundary parameter".into()))?;
    let delim = format!("--{boundary}");
    let close = format!("--{boundary}--");
    let mut current_start: Option<usize> = None;
    let mut pos = 0usize;

    while pos <= body.len() {
        let line_end = body[pos..]
            .find("\r\n")
            .map(|rel| pos + rel)
            .unwrap_or(body.len());
        let line = &body[pos..line_end];
        if line == delim || line == close {
            if let Some(start) = current_start {
                // Trim the CRLF immediately preceding the boundary delimiter.
                let slice = body[start..pos]
                    .strip_suffix("\r\n")
                    .unwrap_or(&body[start..pos]);
                if visit(slice)?.is_break() {
                    return Ok(());
                }
            }
            if line == close {
                return Ok(());
            }
            current_start = Some((line_end + 2).min(body.len()));
        }
        if line_end == body.len() {
            break;
        }
        pos = line_end + 2;
    }
    Err(Error::Mime("missing closing MIME boundary".into()))
}

fn split_mime_parts<'a>(entity: &MimeEntity<'a>, max_parts: usize) -> Result<Vec<MimeEntity<'a>>> {
    let mut parts = Vec::new();
    visit_mime_parts(&entity.content_type, entity.body, |part| {
        if parts.len() >= max_parts {
            return Err(Error::Mime("too many MIME parts".into()));
        }
        parts.push(parse_mime_entity(part)?);
        Ok(ControlFlow::Continue(()))
    })?;
    Ok(parts)
}

fn decode_binary_part(part: &MimeEntity<'_>) -> Result<Vec<u8>> {
    if part.media_type != "application/octet-stream" {
        return Err(Error::Mime(format!(
            "expected application/octet-stream, got {}",
            part.media_type
        )));
    }
    let cte = part
        .headers
        .get("content-transfer-encoding")
        .map(|s| s.trim().to_ascii_lowercase())
        .unwrap_or_default();
    if cte != "base64" {
        return Err(Error::Mime(format!(
            "expected base64 Content-Transfer-Encoding, got {cte}"
        )));
    }
    let compact: String = part
        .body
        .chars()
        .filter(|c| !c.is_ascii_whitespace())
        .collect();
    BASE64
        .decode(compact.as_bytes())
        .map_err(|_| Error::Mime("invalid base64 in MIME binary part".into()))
}

/// Extract an SMTP addr-spec from an RFC 5322 `From` header value (e.g.
/// `"Alice <alice@example.com>"` or `"alice@example.com"`).
pub fn extract_addr_spec(header: &str) -> Result<&str> {
    let trimmed = header.trim();
    if let (Some(lt), Some(gt)) = (trimmed.rfind('<'), trimmed.rfind('>'))
        && lt < gt
    {
        return Ok(trimmed[lt + 1..gt].trim());
    }
    if trimmed.contains('@') {
        return Ok(trimmed);
    }
    Err(Error::Mime(format!(
        "unable to extract mailbox address from header: {header}"
    )))
}

/// Parse an RFC 1847 / RFC 2387 PQMail MIME message without decrypting it yet.
pub fn parse_pqmail_mime(raw_eml: &str) -> Result<ParsedPqmailMime> {
    let message = parse_mime_entity(raw_eml)?;
    let (enc_root, blob_entities) = if message.media_type == "multipart/related" {
        let rel_type = extract_param(&message.content_type, "type")
            .unwrap_or("")
            .to_ascii_lowercase();
        if rel_type != "multipart/encrypted" {
            return Err(Error::Mime(
                "multipart/related missing type=\"multipart/encrypted\"".into(),
            ));
        }
        let parts = split_mime_parts(&message, MAX_MIME_PARTS + 1)?;
        if parts.is_empty() {
            return Err(Error::Mime("empty multipart/related".into()));
        }
        let mut iter = parts.into_iter();
        let first = iter.next().expect("non-empty");
        (first, iter.collect::<Vec<_>>())
    } else {
        (message.clone(), Vec::new())
    };

    if enc_root.media_type != "multipart/encrypted" {
        return Err(Error::Mime(format!(
            "expected multipart/encrypted, got {}",
            enc_root.media_type
        )));
    }
    let protocol = extract_param(&enc_root.content_type, "protocol")
        .unwrap_or("")
        .to_ascii_lowercase();
    if protocol != MEDIA_TYPE_ENCRYPTED_CONTROL {
        return Err(Error::Mime(format!(
            "expected protocol=\"{MEDIA_TYPE_ENCRYPTED_CONTROL}\", got {protocol}"
        )));
    }
    let parts = split_mime_parts(&enc_root, 2)?;
    if parts.len() != 2 {
        return Err(Error::Mime(format!(
            "RFC 1847 multipart/encrypted must have 2 parts, got {}",
            parts.len()
        )));
    }
    if parts[0].media_type != MEDIA_TYPE_ENCRYPTED_CONTROL {
        return Err(Error::Mime(format!(
            "RFC 1847 part 1 must be {MEDIA_TYPE_ENCRYPTED_CONTROL}"
        )));
    }
    if parts[0].body.trim() != "Version: 1" {
        return Err(Error::Mime(
            "RFC 1847 control part must be 'Version: 1'".into(),
        ));
    }
    let envelope_bytes = decode_binary_part(&parts[1])?;

    let mut sibling_blobs = Vec::with_capacity(blob_entities.len());
    let mut seen_cids = HashSet::with_capacity(blob_entities.len());
    for blob in blob_entities {
        let cid_raw = blob
            .headers
            .get("content-id")
            .map(String::as_str)
            .unwrap_or("");
        let cid = cid_raw
            .trim()
            .strip_prefix('<')
            .and_then(|s| s.strip_suffix('>'))
            .unwrap_or("")
            .to_owned();
        if cid.is_empty() || !seen_cids.insert(cid.clone()) {
            return Err(Error::Mime("missing or duplicate MIME Content-ID".into()));
        }
        let ciphertext = decode_binary_part(&blob)?;
        sibling_blobs.push(MimeBlobPart {
            content_id: cid,
            ciphertext,
        });
    }

    Ok(ParsedPqmailMime {
        outer_message_id: message.headers.get("message-id").cloned(),
        outer_from: message.headers.get("from").cloned(),
        headers: message.headers,
        envelope_bytes,
        sibling_blobs,
    })
}

/// Recognize the PQMail control protocol before decoding any ciphertext.
pub fn declares_pqmail(raw: &str) -> bool {
    let Some((head, body)) = raw.split_once("\r\n\r\n") else {
        return false;
    };
    let Some(content_type) = declared_content_type(head) else {
        return false;
    };
    let encrypted = |content_type: &str| {
        mime_media_type(content_type).eq_ignore_ascii_case("multipart/encrypted")
            && extract_param(content_type, "protocol")
                .is_some_and(|v| v.eq_ignore_ascii_case(MEDIA_TYPE_ENCRYPTED_CONTROL))
    };
    if !mime_media_type(&content_type).eq_ignore_ascii_case("multipart/related") {
        return encrypted(&content_type);
    }
    let mut declared = false;
    let _ = visit_mime_parts(&content_type, body, |part| {
        declared = part
            .split_once("\r\n\r\n")
            .and_then(|(head, _)| declared_content_type(head))
            .as_deref()
            .is_some_and(encrypted);
        Ok(ControlFlow::Break(()))
    });
    declared
}

/// Detect whether raw MIME text appears to be a `PQMail/1` encrypted message
/// (useful for inbound MTA pass-through and dual-format client routing).
pub fn is_pqmail_mime(raw_eml: &str) -> bool {
    parse_pqmail_mime(raw_eml).is_ok()
}

/// Parse, decrypt, verify outer `From` consistency (preventing display-spoofing),
/// and decrypt any sibling `mime_cid` attachments referenced by the manifest.
pub fn open_pqmail_mime(
    raw_eml: &str,
    recipient_address: &str,
    recipient_key: &EncryptionPrivateKey,
    sender_bundle: &VerifiedKeyBundle,
    verify_opts: ManifestVerifyOptions,
) -> Result<OpenedPqmailMime> {
    let parsed = parse_pqmail_mime(raw_eml)?;
    let opened = open_envelope(
        &parsed.envelope_bytes,
        recipient_address,
        recipient_key,
        sender_bundle,
        verify_opts,
    )?;

    let outer_from_raw = parsed
        .outer_from
        .as_deref()
        .ok_or_else(|| Error::Mime("missing outer From header".into()))?;
    let outer_from = normalize_smtp(extract_addr_spec(outer_from_raw)?)?;
    let inner_from = parse_wire_mailto(&opened.verified.manifest.from.uri)?;
    if !outer_from.same_mailbox(&inner_from) {
        return Err(Error::Mime("outer From spoofing detected".into()));
    }

    let mut blob_by_cid: HashMap<&str, &[u8]> = HashMap::with_capacity(parsed.sibling_blobs.len());
    for blob in &parsed.sibling_blobs {
        if blob.content_id.is_empty()
            || blob_by_cid
                .insert(blob.content_id.as_str(), blob.ciphertext.as_slice())
                .is_some()
        {
            return Err(Error::Mime("missing or duplicate MIME Content-ID".into()));
        }
    }
    let mut seen_refs: HashMap<&str, &EncryptedBlobRef> = HashMap::new();
    let mut decrypted_blobs = BTreeMap::new();
    for part in &opened.verified.manifest.parts {
        let PartData::Blob(blob_ref) = &part.data else {
            continue;
        };
        let Some(cid) = &blob_ref.source.mime_cid else {
            continue;
        };
        if let Some(prev_ref) = seen_refs.get(cid.as_str()) {
            if *prev_ref != blob_ref.as_ref() {
                return Err(Error::Mime(format!(
                    "conflicting blob metadata for cid {cid}"
                )));
            }
            continue;
        }
        let ciphertext = blob_by_cid
            .get(cid.as_str())
            .ok_or_else(|| Error::Mime(format!("missing MIME attachment for cid {cid}")))?;
        let plaintext = open_blob(ciphertext, blob_ref)?;
        seen_refs.insert(cid.as_str(), blob_ref.as_ref());
        decrypted_blobs.insert(cid.clone(), plaintext);
    }

    Ok(OpenedPqmailMime {
        outer_message_id: parsed.outer_message_id,
        outer_from,
        opened,
        decrypted_blobs,
    })
}
