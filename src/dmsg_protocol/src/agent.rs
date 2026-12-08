//! Agent Delegation 1.0 rules for self-held controllers and principal publication.
//!
//! Principal documents follow the pinned `agent-protocols` SDK. This module
//! validates controller state, renders the principal document the directory
//! serves and routes accounts to their user homes. Delegation events are
//! signed by the client and checked by the delegation service against the
//! published document; nothing here authorizes an event.
use crate::*;
use agent_protocols::{delegation as sdk, identity as sdk_id};
use dmsg_types::{agent::*, *};
use std::collections::BTreeSet;

/// Maximum display label length in bytes (64).
pub const MAX_CONTROLLER_NAME_BYTES: usize = 64;
/// Maximum scopes in a restricted ceiling (8).
pub const MAX_CEILING_SCOPES: usize = 8;
/// Maximum audiences in a restricted ceiling (4).
pub const MAX_CEILING_AUDIENCES: usize = 4;
/// Maximum bytes of one scope string (64).
pub const MAX_SCOPE_BYTES: usize = 64;
/// Maximum bytes of one audience string (256).
pub const MAX_AUDIENCE_BYTES: usize = 256;
/// Maximum serialized principal, controller-source or delegation-service origin (512 bytes).
pub const MAX_PRINCIPAL_ORIGIN_BYTES: usize = 512;
/// Maximum directory profile prefix (2 KiB).
pub const MAX_DIRECTORY_URL_BYTES: usize = 2_048;
/// Maximum principal document (64 KiB), including future retirement fields.
pub const MAX_PRINCIPAL_DOCUMENT_BYTES: usize = 65_536;

fn validate_metadata_url(value: &str) -> Result<()> {
    validate_document_url_bytes(value, 2048)?;
    let parsed = url::Url::parse(value).map_err(|_| invalid("principal URL"))?;
    ensure_valid(
        parsed.scheme() == "https"
            && parsed.host_str().is_some()
            && parsed.username().is_empty()
            && parsed.password().is_none(),
        "principal URL",
    )
}

fn validate_metadata_fields(document: &sdk::PrincipalDocument) -> Result<Vec<u8>> {
    let text = |value: &Option<String>, max: usize, multiline: bool| {
        value.as_ref().is_none_or(|s| {
            s.chars().count() <= max
                && !s
                    .chars()
                    .any(|c| c.is_control() && !(multiline && c == '\n'))
        })
    };
    ensure_valid(text(&document.name, 80, false), "principal name")?;
    ensure_valid(
        text(&document.description, 2000, true),
        "principal description",
    )?;
    if let Some(avatar) = &document.avatar_url {
        validate_metadata_url(avatar)?;
    }
    ensure(document.links.len() <= 100, Error::QuotaExceeded)?;
    for link in &document.links {
        ensure_valid(
            !link.name.trim().is_empty()
                && link.name.chars().count() <= 128
                && !link.name.chars().any(char::is_control)
                && !link.rel.is_empty()
                && link.rel.len() <= 64
                && !link.rel.chars().any(char::is_control),
            "principal link",
        )?;
        validate_metadata_url(&link.url)?;
    }
    // extra remains the SDK's open JSON object; dMsg's link_images extension
    // maps a link URL to its HTTPS image URL, preserving legacy artwork.
    if let Some(images) = document.extra.get("dmsg.link_images") {
        let images = images.as_object().ok_or_else(|| invalid("link images"))?;
        ensure(images.len() <= 100, Error::QuotaExceeded)?;
        let link_urls: BTreeSet<_> = document
            .links
            .iter()
            .map(|link| link.url.as_str())
            .collect();
        for (link, image) in images {
            ensure_valid(link_urls.contains(link.as_str()), "link image target")?;
            validate_metadata_url(image.as_str().ok_or_else(|| invalid("link image URL"))?)?;
        }
    }
    let metadata = serde_json::json!({
        "name": document.name, "description": document.description,
        "avatar_url": document.avatar_url, "links": document.links, "extra": document.extra,
    });
    let bytes = serde_jcs::to_vec(&metadata).map_err(|e| invalid(&e.to_string()))?;
    ensure(bytes.len() <= 32768, Error::QuotaExceeded)?;
    Ok(bytes)
}

/// Validate and retain only the editable members of the official document.
/// Identity and authority always come from the account and its controllers.
pub fn principal_metadata(document: &sdk::PrincipalDocument) -> Result<Vec<u8>> {
    let bytes = validate_metadata_fields(document)?;
    sdk_id::parse_strict_json(std::str::from_utf8(&bytes).expect("JCS UTF-8"))
        .map_err(sdk_error)?;
    Ok(bytes)
}

/// Read the bounded display members into the official document type using strict
/// I-JSON parsing on the raw input bytes (rejecting duplicate keys and unsafe numbers).
fn metadata_document(bytes: &[u8]) -> Result<sdk::PrincipalDocument> {
    ensure(bytes.len() <= 32768, Error::QuotaExceeded)?;
    let text = std::str::from_utf8(bytes).map_err(|_| invalid("principal metadata UTF-8"))?;
    let mut value = sdk_id::parse_strict_json(text).map_err(sdk_error)?;
    let fields = value
        .as_object_mut()
        .ok_or_else(|| invalid("principal metadata"))?;
    ensure_valid(
        fields
            .keys()
            .all(|k| ["name", "description", "avatar_url", "links", "extra"].contains(&k.as_str())),
        "principal metadata fields",
    )?;
    fields.insert("id".into(), "https://id.invalid/account".into());
    fields.insert("protocol".into(), AGENT_DELEGATION_PROTOCOL.into());
    fields.insert("controllers".into(), serde_json::json!([]));
    fields.insert("updated_at".into(), 0.into());
    let document: sdk::PrincipalDocument =
        serde_json::from_value(value).map_err(|e| invalid(&e.to_string()))?;
    validate_metadata_fields(&document)?;
    Ok(document)
}

fn sdk_error(error: agent_protocols::SdkError) -> Error {
    Error::InvalidInput(error.to_string())
}

fn millis(value: u64) -> Result<i64> {
    ensure_valid(value <= sdk_id::MAX_SAFE_NONCE, "timestamp")?;
    Ok(value as i64)
}

/// Validate a principal origin: an exact serialized HTTPS origin without a path.
///
/// # Errors
/// Anything else returns `Error::InvalidInput`.
pub fn validate_principal_origin(origin: &str) -> Result<()> {
    validate_document_url_bytes(origin, MAX_PRINCIPAL_ORIGIN_BYTES)?;
    sdk_id::validate_origin(origin).map_err(sdk_error)
}

fn validate_document_url_bytes(url: &str, limit: usize) -> Result<()> {
    // These public URLs need no JSON escaping, so their byte limits also bound
    // their contribution to a principal document. Encode special bytes in URLs.
    ensure_valid(
        url.len() <= limit
            && !url
                .bytes()
                .any(|b| b.is_ascii_control() || b == b'"' || b == b'\\'),
        "principal document URL",
    )
}

/// Canonical principal URL of an account: `origin/<account_id>`.
/// The origin must already satisfy [`validate_principal_origin`].
pub fn principal_id(origin: &str, account_id: &AccountId) -> String {
    format!("{origin}/{account_id}")
}

fn validate_authority(authority: &DelegationAuthority) -> Result<()> {
    let DelegationAuthority::Restricted { scopes, audiences } = authority else {
        return Ok(());
    };
    let unique = |values: &[String]| {
        let mut seen = BTreeSet::new();
        values.iter().all(|value| seen.insert(value))
    };
    ensure_valid(
        (1..=MAX_CEILING_SCOPES).contains(&scopes.len())
            && (1..=MAX_CEILING_AUDIENCES).contains(&audiences.len())
            && unique(scopes)
            && unique(audiences)
            && scopes
                .iter()
                .all(|s| s.len() <= MAX_SCOPE_BYTES && !s.trim().is_empty() && s != "*")
            && audiences.iter().all(|a| a.len() <= MAX_AUDIENCE_BYTES),
        "delegation ceiling",
    )?;
    for audience in audiences {
        sdk::validate_audience(audience).map_err(sdk_error)?;
    }
    Ok(())
}

/// Validate a controller label: 1..64 bytes, not blank, no control characters.
///
/// # Errors
/// Invalid labels return `Error::InvalidInput`.
pub fn validate_controller_name(name: &str) -> Result<()> {
    ensure_valid(
        !name.trim().is_empty()
            && name.len() <= MAX_CONTROLLER_NAME_BYTES
            && !name.chars().any(char::is_control),
        "controller name",
    )
}

/// Validate the invariants of a principal state before it is committed or published.
///
/// Generations are unique and ascending, record counts are bounded, a key
/// appears once, current records carry no retirement fields, retirement and
/// compromise intervals are ordered, and every timestamp is at or before
/// `updated_at`.
/// The document budget reserves the largest configured URLs, names and all
/// retirement/compromise fields, so later safety changes always remain publishable.
///
/// # Errors
/// Violations return `Error::InvalidInput` or, for count/byte limits, `Error::QuotaExceeded`.
pub fn validate_principal_state(state: &PrincipalState) -> Result<()> {
    validate_principal_state_with_metadata(state).map(|_| ())
}

fn validate_principal_state_with_metadata(
    state: &PrincipalState,
) -> Result<sdk::PrincipalDocument> {
    ensure(
        state.controllers.len() <= MAX_CONTROLLER_RECORDS
            && state
                .controllers
                .iter()
                .filter(|c| c.retired_at.is_none())
                .count()
                <= MAX_CURRENT_CONTROLLERS,
        Error::QuotaExceeded,
    )?;
    let metadata = metadata_document(&state.metadata)?;
    millis(state.updated_at)?;
    let mut keys = BTreeSet::new();
    for (index, c) in state.controllers.iter().enumerate() {
        ensure_valid(
            c.generation > 0
                && index
                    .checked_sub(1)
                    .is_none_or(|p| state.controllers[p].generation < c.generation)
                && keys.insert(c.public_key),
            "controller generation/key",
        )?;
        crate::validate_ed25519_key(c.public_key.as_slice())?;
        if let Some(name) = &c.name {
            validate_controller_name(name)?;
        }
        validate_authority(&c.delegation)?;
        ensure_valid(c.valid_from <= state.updated_at, "valid_from")?;
        match c.retired_at {
            Some(retired_at) => ensure_valid(
                c.valid_from <= retired_at
                    && retired_at <= state.updated_at
                    && c.invalid_from
                        .is_none_or(|t| c.valid_from <= t && t <= retired_at),
                "retirement interval",
            )?,
            None => ensure_valid(c.invalid_from.is_none(), "current controller")?,
        }
    }
    ensure(
        principal_document_size_bound(state) <= MAX_PRINCIPAL_DOCUMENT_BYTES,
        Error::QuotaExceeded,
    )?;
    Ok(metadata)
}

/// Conservative JCS byte budget after the count and field checks above.
/// 1 KiB covers the envelope syntax, account ID and full-width updated_at;
/// 512 bytes per controller covers syntax, Agent ID, a maximally escaped name
/// and three full-width timestamps. Variable immutable fields are added below.
fn principal_document_size_bound(state: &PrincipalState) -> usize {
    let mut bytes =
        1_024 + 2 * MAX_PRINCIPAL_ORIGIN_BYTES + 2 * MAX_DIRECTORY_URL_BYTES + state.metadata.len();
    for c in &state.controllers {
        bytes += 512 + MAX_PRINCIPAL_ORIGIN_BYTES;
        if let DelegationAuthority::Restricted { scopes, audiences } = &c.delegation {
            for value in scopes.iter().chain(audiences) {
                // Include the JSON quotes and separating comma without allocating.
                bytes += 3 + value
                    .bytes()
                    .map(|b| match b {
                        b'"' | b'\\' | b'\x08' | b'\t' | b'\n' | b'\x0c' | b'\r' => 2,
                        0..=0x1f => 6,
                        _ => 1,
                    })
                    .sum::<usize>();
            }
        }
    }
    bytes
}

fn principal_type(value: &PrincipalType) -> &'static str {
    match value {
        PrincipalType::Person => "person",
        PrincipalType::Organization => "organization",
        PrincipalType::Team => "team",
        PrincipalType::Project => "project",
        PrincipalType::Other => "other",
    }
}

/// Render the exact JCS principal document the directory serves for an account.
///
/// The document names `principal_origin/<account_id>` as its `id`, lists
/// current and retired hosted controllers with the configured `source`, the
/// configured `delegation_service` origin, the stable HTML alias and the
/// user's display fields and named links. It is checked with the SDK's
/// `validate_principal_document` before the bytes are returned.
///
/// # Errors
/// Invalid state or configuration returns `Error::InvalidInput` or `Error::QuotaExceeded`.
pub fn render_principal_document(
    config: &DirectoryInit,
    account_id: &AccountId,
    state: &PrincipalState,
) -> Result<Vec<u8>> {
    let metadata = validate_principal_state_with_metadata(state)?;
    let mut controllers = Vec::new();
    let mut retired_controllers = Vec::new();
    for c in &state.controllers {
        let record = sdk::Controller {
            id: sdk_id::AgentId::from_public_key(&c.public_key),
            source: config.controller_source.clone(),
            valid_from: millis(c.valid_from)?,
            name: c.name.clone(),
            delegation: Some(match &c.delegation {
                DelegationAuthority::Unrestricted => {
                    sdk::DelegationAuthority::Unrestricted("*".into())
                }
                DelegationAuthority::Restricted { scopes, audiences } => {
                    sdk::DelegationAuthority::Restricted(sdk::DelegationPolicy {
                        scopes: scopes.clone(),
                        audiences: audiences.clone(),
                    })
                }
            }),
            retired_at: c.retired_at.map(millis).transpose()?,
            invalid_from: c.invalid_from.map(millis).transpose()?,
        };
        if c.retired_at.is_some() {
            retired_controllers.push(record);
        } else {
            controllers.push(record);
        }
    }
    let profile_url = format!("{}{account_id}", config.profile_url_prefix);
    let document = sdk::PrincipalDocument {
        id: principal_id(&config.principal_origin, account_id),
        kind: Some(principal_type(&state.principal_type).into()),
        name: metadata.name,
        description: metadata.description,
        avatar_url: metadata.avatar_url,
        aliases: vec![profile_url],
        links: metadata.links,
        protocol: AGENT_DELEGATION_PROTOCOL.into(),
        controllers,
        retired_controllers,
        delegation_service: Some(config.delegation_service.clone()),
        updated_at: millis(state.updated_at)?,
        extra: metadata.extra,
    };
    sdk::validate_principal_document(&document).map_err(sdk_error)?;
    serde_jcs::to_vec(&document).map_err(|error| Error::InvalidInput(error.to_string()))
}

fn is_valid_dns_domain(domain: &str) -> bool {
    if domain.is_empty() || domain.len() > 253 || !domain.contains('.') {
        return false;
    }
    domain.split('.').all(|label| {
        let bytes = label.as_bytes();
        !bytes.is_empty()
            && bytes.len() <= 63
            && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
            && (bytes[bytes.len() - 1].is_ascii_lowercase()
                || bytes[bytes.len() - 1].is_ascii_digit())
            && bytes
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
    })
}

fn is_legacy_dns_domain(domain: &str) -> bool {
    !domain.is_empty()
        && domain.len() <= 253
        && domain
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-'))
}

/// Validate the domains served at `/.well-known/ic-domains`: at most eight
/// distinct lowercase multi-label DNS names (1..=253 bytes, RFC 1123 labels 1..=63 bytes).
pub fn validate_custom_domains(domains: &[String]) -> Result<()> {
    validate_domain_list(domains, None)
}

/// Validate a replacement list for an installed directory. Its permanent host
/// may have been admitted before the multi-label DNS requirement, while still
/// requiring the legacy lowercase DNS character set and length bounds.
pub fn validate_domain_replacement(domains: &[String], permanent_host: &str) -> Result<()> {
    ensure_valid(
        is_legacy_dns_domain(permanent_host) && domains.iter().any(|d| d == permanent_host),
        "principal origin domain",
    )?;
    validate_domain_list(domains, Some(permanent_host))
}

fn validate_domain_list(domains: &[String], permanent_host: Option<&str>) -> Result<()> {
    let mut seen = BTreeSet::new();
    ensure_valid(
        domains.len() <= 8
            && domains.iter().all(|d| {
                (Some(d.as_str()) == permanent_host || is_valid_dns_domain(d))
                    && seen.insert(d.as_str())
            }),
        "directory domains",
    )
}

/// Validate governance-configurable directory limits.
pub fn validate_directory_limits(limits: &DirectoryLimits) -> Result<()> {
    ensure_valid(
        limits.max_publications <= MAX_DIRECTORY_PUBLICATIONS
            && limits.min_liquid_cycles <= MAX_DIRECTORY_MIN_LIQUID_CYCLES,
        "directory limits",
    )
}

/// Extract the lowercase ASCII host from an HTTPS principal origin URL.
pub fn origin_host(origin: &str) -> Option<String> {
    url::Url::parse(origin)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
}

/// Validate a directory configuration without accessing any canister.
///
/// Requires a valid issuer namespace, user homes accepted by
/// [`validate_user_homes`], an authenticated governance Principal, HTTPS
/// origins for principals, controller source and the delegation service, an
/// HTTPS profile prefix ending in `/`, and domains accepted by
/// [`validate_custom_domains`]. Origins are at most 512 bytes and the profile
/// prefix at most 2 KiB, without JSON escape characters, matching the shared
/// principal-document byte budget.
///
/// # Errors
/// Invalid configuration returns `Error::InvalidInput`, `Error::AuthRequired`,
/// `Error::QuotaExceeded` or, for colliding home fingerprints, `Error::IntegrityFailed`.
pub fn validate_directory_init(config: &DirectoryInit) -> Result<()> {
    validate_custom_domains(&config.custom_domains)?;
    validate_directory_settings(config)
}

/// Recheck an installed configuration using the domain syntax accepted since
/// schema 6. Domain registration rules apply when governance replaces the list.
pub fn validate_stored_directory_init(config: &DirectoryInit) -> Result<()> {
    ensure_valid(
        config.custom_domains.len() <= 8
            && config
                .custom_domains
                .iter()
                .all(|d| is_legacy_dns_domain(d)),
        "directory domains",
    )?;
    validate_directory_settings(config)
}

fn validate_directory_settings(config: &DirectoryInit) -> Result<()> {
    validate_namespace(&config.issuer_namespace)?;
    validate_user_homes(
        &config.environment,
        &config.issuer_namespace,
        &config.user_homes,
    )?;
    authenticated(config.governance)?;
    validate_principal_origin(&config.principal_origin)?;
    validate_principal_origin(&config.controller_source)?;
    validate_principal_origin(&config.delegation_service)?;
    let url = &config.profile_url_prefix;
    validate_document_url_bytes(url, MAX_DIRECTORY_URL_BYTES)?;
    let parsed = url::Url::parse(url).map_err(|_| invalid("profile prefix"))?;
    ensure_valid(
        parsed.scheme() == "https"
            && parsed.as_str() == url.as_str()
            && parsed.query().is_none()
            && parsed.fragment().is_none()
            && url.ends_with('/'),
        "profile prefix",
    )
}

pub use crate::cose::{
    MAX_USER_HOMES, account_allocator_digest, account_home, allocated_by, check_user_home,
    is_account_home, validate_user_homes,
};

#[cfg(test)]
#[path = "agent_tests.rs"]
mod tests;
