//! ICP-certified HTTP and direct CertifiedBatch queries for principal documents.
//!
//! Every HTTP response is certified as response-only with all headers, so an
//! HTTP gateway rejects any document, 404, domain list or favicon this canister
//! did not commit. Under `http_expr`, the first segment of each certified
//! expression path is a key of a stable-memory certified map holding that
//! segment's subtree hash: one per account document (20-byte canonical Xid),
//! `.well-known` for the domain list, `favicon.ico` for the fixed icon and
//! `<*>` for the fallback 404. Under `documents`, raw 12-byte account IDs map
//! to `leaf_hash(document)` for independent browser and native verification.
//!
//! Both trees use `CompactCertMap` on new installs (`memory(8..=9)` and
//! `memory(10..=11)`) and support zero-downtime incremental migration from
//! legacy `CertMap` (`memory(2..=3)` and `memory(4..=5)`).
use crate::store::{Memory, memory};
use dmsg_protocol::sha256;
use dmsg_runtime::cert_map::{CertMap, CompactCertMap};
use dmsg_types::*;
use ic_certification::hash_tree::{fork_hash, leaf_hash};
use ic_certification::{HashTree, fork, labeled, labeled_hash, leaf, pruned};
use ic_http_certification::{
    CERTIFICATE_EXPRESSION_HEADER_NAME, DefaultCelBuilder, DefaultResponseCertification,
    DefaultResponseOnlyCelExpression, HttpRequest, HttpResponse, StatusCode,
    filter_response_headers, response_headers_hash, utils::add_v2_certificate_header,
};
use ic_stable_structures::Memory as StableMemory;
use std::{cell::RefCell, sync::LazyLock};

const IC_DOMAINS_FIRST: &str = ".well-known";
const IC_DOMAINS_SECOND: &str = "ic-domains";
const FAVICON_SEG: &str = "favicon.ico";
const EXACT_TERM: &[u8] = b"<$>";
const WILDCARD_TERM: &[u8] = b"<*>";
const FAVICON: &[u8] = include_bytes!("../assets/favicon.ico");
const NOT_FOUND: &[u8] =
    br#"{"error":{"code":"not_found","message":"principal document not found"}}"#;

const PATH_PREFIX: &[u8] = b"http_expr";
const DOCUMENT_PREFIX: &[u8] = b"documents";

static CEL: LazyLock<DefaultResponseOnlyCelExpression<'static>> = LazyLock::new(|| {
    DefaultCelBuilder::response_only_certification()
        .with_response_certification(DefaultResponseCertification::response_header_exclusions(
            vec![],
        ))
        .build()
});
static CEL_STR: LazyLock<String> = LazyLock::new(|| CEL.to_string());
static CEL_EXPR_HASH: LazyLock<[u8; 32]> =
    LazyLock::new(|| sha256(CEL_STR.as_bytes()).into_array());
static EMPTY_LEAF_HASH: LazyLock<[u8; 32]> = LazyLock::new(|| leaf_hash(&[]));
static DOC_HEADERS_HASH: LazyLock<[u8; 32]> =
    LazyLock::new(|| headers_hash_of(&document_response(Vec::new())));
static DOMAINS_HEADERS_HASH: LazyLock<[u8; 32]> = LazyLock::new(|| {
    headers_hash_of(&response(
        StatusCode::OK,
        "text/plain",
        "public, max-age=300",
        Vec::new(),
    ))
});
static NOT_FOUND_RESPONSE_HASH: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let hdr = headers_hash_of(&not_found_response());
    response_hash_for(&hdr, &sha256(NOT_FOUND).into_array())
});
static NOT_FOUND_SUBTREE_HASH: LazyLock<[u8; 32]> =
    LazyLock::new(|| response_only_chain_hash(&NOT_FOUND_RESPONSE_HASH));
static FAVICON_RESPONSE_HASH: LazyLock<[u8; 32]> = LazyLock::new(|| {
    let hdr = headers_hash_of(&favicon_response());
    response_hash_for(&hdr, &sha256(FAVICON).into_array())
});
static FAVICON_SUBTREE_HASH: LazyLock<[u8; 32]> = LazyLock::new(|| {
    labeled_hash(
        EXACT_TERM,
        &response_only_chain_hash(&FAVICON_RESPONSE_HASH),
    )
});

/// Persisted state of the zero-downtime incremental migration from legacy
/// [`CertMap`] to [`CompactCertMap`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) enum CertMigration {
    /// Pre-schema-8 canister before compact certification tree migration starts.
    #[default]
    Legacy,
    /// Dual-writing keys `<= cursor` while copying legacy leaves into `CompactCertMap`.
    Migrating { cursor: Option<Vec<u8>> },
    /// Fully served from `CompactCertMap`.
    Ready,
}

/// Certification tree facade supporting zero-downtime incremental migration
/// from legacy [`CertMap`] to two-memory [`CompactCertMap`].
pub(crate) struct MigratingCertMap<M: StableMemory> {
    legacy: Option<CertMap<M>>,
    compact: CompactCertMap<M>,
    mode: CertMigration,
}

impl<M: StableMemory> MigratingCertMap<M> {
    fn new_15(compact_nodes: M, compact_leaves: M) -> Self {
        Self {
            legacy: None,
            compact: CompactCertMap::new_15(compact_nodes, compact_leaves),
            mode: CertMigration::Ready,
        }
    }

    fn new_32(compact_nodes: M, compact_leaves: M) -> Self {
        Self {
            legacy: None,
            compact: CompactCertMap::new_32(compact_nodes, compact_leaves),
            mode: CertMigration::Ready,
        }
    }

    fn resume(&mut self, mode: CertMigration, legacy_leaves: M, legacy_nodes: M) {
        self.legacy =
            (mode != CertMigration::Ready).then(|| CertMap::new(legacy_leaves, legacy_nodes));
        self.mode = mode;
    }

    fn legacy(&self) -> &CertMap<M> {
        self.legacy.as_ref().expect("legacy migration active")
    }

    fn legacy_mut(&mut self) -> &mut CertMap<M> {
        self.legacy.as_mut().expect("legacy migration active")
    }

    fn root_hash(&self) -> [u8; 32] {
        match self.mode {
            CertMigration::Ready => self.compact.root_hash(),
            CertMigration::Legacy | CertMigration::Migrating { .. } => self.legacy().root_hash(),
        }
    }

    fn set(&mut self, key: Vec<u8>, child: [u8; 32]) -> bool {
        match &self.mode {
            CertMigration::Ready => self.compact.set(key, child),
            CertMigration::Legacy => self.legacy_mut().set(key, child),
            CertMigration::Migrating { cursor } => {
                let mirror = cursor
                    .as_ref()
                    .is_some_and(|bound| key.as_slice() <= bound.as_slice());
                let changed = self.legacy_mut().set(key.clone(), child);
                if changed && mirror {
                    self.compact.set(key, child);
                }
                changed
            }
        }
    }

    fn witness(&self, keys: &[&[u8]], child: impl FnMut(&[u8]) -> HashTree) -> HashTree {
        match self.mode {
            CertMigration::Ready => self.compact.witness(keys, child),
            CertMigration::Legacy | CertMigration::Migrating { .. } => {
                self.legacy().witness(keys, child)
            }
        }
    }

    /// Copy up to `max_leaves` legacy certified entries into `CompactCertMap`,
    /// stopping early when `within_budget()` returns false. Once exhausted,
    /// verifies `len()` and `root_hash()` equality before O(1) legacy cleanup.
    fn step_migration(
        &mut self,
        max_leaves: usize,
        within_budget: impl Fn() -> bool,
    ) -> CertMigration {
        let mut cursor = match &self.mode {
            CertMigration::Ready => return CertMigration::Ready,
            CertMigration::Legacy => None,
            CertMigration::Migrating { cursor } => cursor.clone(),
        };
        if cursor.is_none() && self.legacy().is_empty() {
            self.legacy = None;
            self.mode = CertMigration::Ready;
            return CertMigration::Ready;
        }
        let page = self
            .legacy()
            .leaves_page(cursor.as_deref(), max_leaves.saturating_add(1));
        let mut has_more = page.len() > max_leaves;
        for (processed, (key, child_hash)) in page.into_iter().take(max_leaves).enumerate() {
            if processed > 0 && !within_budget() {
                has_more = true;
                break;
            }
            self.compact.set(key.clone(), child_hash);
            cursor = Some(key);
        }
        if has_more {
            self.mode = CertMigration::Migrating { cursor };
        } else {
            assert_eq!(
                self.compact.len(),
                self.legacy().len(),
                "compact cert count mismatch"
            );
            assert_eq!(
                self.compact.root_hash(),
                self.legacy().root_hash(),
                "compact cert root mismatch"
            );
            self.legacy_mut().clear_fast();
            self.legacy = None;
            self.mode = CertMigration::Ready;
        }
        self.mode.clone()
    }
}

/// Precomputed body and certification hashes for `/.well-known/ic-domains`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct DomainsCert {
    body: Vec<u8>,
    response_hash: [u8; 32],
    subtree_hash: [u8; 32],
}

pub(crate) fn build_domains_cert(custom_domains: &[String]) -> DomainsCert {
    let body = custom_domains.join("\n").into_bytes();
    let body_hash = sha256(&body).into_array();
    let response_hash = response_hash_for(&DOMAINS_HEADERS_HASH, &body_hash);
    let subtree_hash = labeled_hash(
        IC_DOMAINS_SECOND.as_bytes(),
        &labeled_hash(EXACT_TERM, &response_only_chain_hash(&response_hash)),
    );
    DomainsCert {
        body,
        response_hash,
        subtree_hash,
    }
}

thread_local! {
    static DOCUMENTS: RefCell<MigratingCertMap<Memory>> =
        RefCell::new(MigratingCertMap::new_15(memory(10), memory(11)));
    static TREE: RefCell<MigratingCertMap<Memory>> =
        RefCell::new(MigratingCertMap::new_32(memory(8), memory(9)));
}

pub(crate) fn resume_cert_maps(http_mode: CertMigration, doc_mode: CertMigration) {
    TREE.with_borrow_mut(|tree| tree.resume(http_mode, memory(2), memory(3)));
    DOCUMENTS.with_borrow_mut(|tree| tree.resume(doc_mode, memory(4), memory(5)));
}

pub(crate) fn step_http_cert_migration(
    max_leaves: usize,
    within_budget: impl Fn() -> bool,
) -> CertMigration {
    TREE.with_borrow_mut(|tree| tree.step_migration(max_leaves, within_budget))
}

pub(crate) fn step_doc_cert_migration(
    max_leaves: usize,
    within_budget: impl Fn() -> bool,
) -> CertMigration {
    DOCUMENTS.with_borrow_mut(|tree| tree.step_migration(max_leaves, within_budget))
}

pub(crate) fn http_cert_pages() -> u64 {
    memory(8).size() + memory(9).size()
}

pub(crate) fn doc_cert_pages() -> u64 {
    memory(10).size() + memory(11).size()
}

fn headers_hash_of(resp: &HttpResponse<'static>) -> [u8; 32] {
    let filtered = filter_response_headers(resp, &CEL.response);
    let status = u64::from(resp.status_code().as_u16());
    response_headers_hash(&status, &filtered)
}

fn response_hash_for(headers_hash: &[u8; 32], body_hash: &[u8; 32]) -> [u8; 32] {
    let mut combined = [0u8; 64];
    combined[..32].copy_from_slice(headers_hash);
    combined[32..].copy_from_slice(body_hash);
    sha256(&combined).into_array()
}

fn response_only_chain_hash(resp_hash: &[u8; 32]) -> [u8; 32] {
    labeled_hash(
        CEL_EXPR_HASH.as_slice(),
        &labeled_hash(b"", &labeled_hash(resp_hash, &EMPTY_LEAF_HASH)),
    )
}

fn response_only_chain_tree(resp_hash: [u8; 32]) -> HashTree {
    labeled(
        *CEL_EXPR_HASH,
        labeled(b"", labeled(resp_hash, leaf(Vec::new()))),
    )
}

fn doc_response_hash(document_digest: Hash) -> [u8; 32] {
    response_hash_for(&DOC_HEADERS_HASH, &document_digest.into_array())
}

fn doc_subtree_hash(document_digest: Hash) -> [u8; 32] {
    labeled_hash(
        EXACT_TERM,
        &response_only_chain_hash(&doc_response_hash(document_digest)),
    )
}

fn doc_subtree(document_digest: Hash) -> HashTree {
    labeled(
        EXACT_TERM,
        response_only_chain_tree(doc_response_hash(document_digest)),
    )
}

fn response(
    status: StatusCode,
    content_type: &str,
    cache: &str,
    body: Vec<u8>,
) -> HttpResponse<'static> {
    HttpResponse::builder()
        .with_status_code(status)
        .with_headers(vec![
            ("content-type".into(), content_type.into()),
            ("cache-control".into(), cache.into()),
            ("access-control-allow-origin".into(), "*".into()),
            ("x-content-type-options".into(), "nosniff".into()),
            (CERTIFICATE_EXPRESSION_HEADER_NAME.into(), CEL_STR.clone()),
        ])
        .with_body(body)
        .build()
}

fn document_response(document: Vec<u8>) -> HttpResponse<'static> {
    response(
        StatusCode::OK,
        "application/json",
        "public, max-age=30",
        document,
    )
}

fn not_found_response() -> HttpResponse<'static> {
    response(
        StatusCode::NOT_FOUND,
        "application/json",
        "no-store",
        NOT_FOUND.to_vec(),
    )
}

fn domains_response(domains_cert: &DomainsCert) -> HttpResponse<'static> {
    response(
        StatusCode::OK,
        "text/plain",
        "public, max-age=300",
        domains_cert.body.clone(),
    )
}

fn favicon_response() -> HttpResponse<'static> {
    response(
        StatusCode::OK,
        "image/x-icon",
        "public, max-age=86400",
        FAVICON.to_vec(),
    )
}

pub(crate) fn publish() {
    let root = fork_hash(
        &DOCUMENTS.with_borrow(|tree| labeled_hash(DOCUMENT_PREFIX, &tree.root_hash())),
        &TREE.with_borrow(|tree| labeled_hash(PATH_PREFIX, &tree.root_hash())),
    );
    #[cfg(target_arch = "wasm32")]
    ic_cdk::api::certified_data_set(root);
    #[cfg(not(target_arch = "wasm32"))]
    let _ = root;
}

/// Replace the certified document and HTTP response of one account, publishing
/// the combined root once.
pub(crate) fn certify_document(id: &AccountId, document_digest: Hash, document: &[u8]) {
    let mut changed =
        DOCUMENTS.with_borrow_mut(|tree| tree.set(id.as_slice().to_vec(), leaf_hash(document)));
    changed |= recertify_document_http(id, document_digest);
    if changed {
        publish();
    }
}

/// Update only an account's `http_expr` subtree hash without calling `publish`.
pub(crate) fn recertify_document_http(id: &AccountId, document_digest: Hash) -> bool {
    let key = id.to_string().into_bytes();
    let hash = doc_subtree_hash(document_digest);
    TREE.with_borrow_mut(|tree| tree.set(key, hash))
}

/// Populate the query certification branch from an existing record's exact HTTP body.
pub(crate) fn certify_document_body(key: &[u8], document: &[u8]) {
    DOCUMENTS.with_borrow_mut(|tree| tree.set(key.to_vec(), leaf_hash(document)));
}

/// Replace the certified domain list.
pub(crate) fn certify_domains(domains_cert: &DomainsCert) {
    if TREE.with_borrow_mut(|tree| {
        tree.set(
            IC_DOMAINS_FIRST.as_bytes().to_vec(),
            domains_cert.subtree_hash,
        )
    }) {
        publish();
    }
}

/// Certify the fallback 404, domain list and favicon, publishing the root once.
/// Existing document hashes stay untouched in stable memory.
pub(crate) fn certify_fixed(domains_cert: &DomainsCert) {
    // Warm this in replicated state so read-only traffic after an upgrade
    // reuses the header hash even before the next publication.
    LazyLock::force(&DOC_HEADERS_HASH);
    TREE.with_borrow_mut(|tree| {
        tree.set(WILDCARD_TERM.to_vec(), *NOT_FOUND_SUBTREE_HASH);
        tree.set(
            IC_DOMAINS_FIRST.as_bytes().to_vec(),
            domains_cert.subtree_hash,
        );
        tree.set(FAVICON_SEG.as_bytes().to_vec(), *FAVICON_SUBTREE_HASH);
    });
    publish();
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Route {
    Account(AccountId),
    Domains,
    Favicon,
    NotFound,
}

/// Route using the same segment normalization as `ic-http-certification`:
/// consecutive slashes are collapsed, a trailing slash stays distinct, and
/// deep paths short-circuit after inspecting at most three non-empty segments.
fn parse_route(path: &str) -> Route {
    if path.ends_with('/') {
        return Route::NotFound;
    }
    let mut segments = path.split('/').filter(|s| !s.is_empty());
    match (segments.next(), segments.next(), segments.next()) {
        (Some(IC_DOMAINS_FIRST), Some(IC_DOMAINS_SECOND), None) => Route::Domains,
        (Some(FAVICON_SEG), None, None) => Route::Favicon,
        (Some(seg), None, None) if seg.len() == 20 => seg
            .parse::<AccountId>()
            .ok()
            .filter(|id| id.to_string() == seg)
            .map_or(Route::NotFound, Route::Account),
        _ => Route::NotFound,
    }
}

/// Distinct first segments under `http_expr` required for a certified 404
/// fallback witness. Mathematically equivalent to deduplicating `[<*>, req[1]]`
/// with the first segments of `more_specific_wildcards_for(req, [<*>])`.
/// Only the first nonempty segment is needed, with at most three borrowed keys.
fn fallback_keys(path: &str) -> ([&[u8]; 3], usize) {
    let mut out = [WILDCARD_TERM; 3];
    let mut len = 1;
    let (first, needs_root_dir) = match path.split('/').find(|s| !s.is_empty()) {
        Some(seg) => (seg.as_bytes(), true),
        None if path.ends_with('/') => (b"".as_slice(), false),
        None => (EXACT_TERM, false),
    };
    if first != WILDCARD_TERM {
        out[len] = first;
        len += 1;
    }
    if needs_root_dir {
        out[len] = b"";
        len += 1;
    }
    (out, len)
}

/// Select the stored response for a request path and attach its v2 certificate.
///
/// `load_doc` is called at most once (only on a canonical `/<account_id>` route).
/// `load_digest` is called at most once on a 404 fallback under a published
/// account segment (e.g. `/<account_id>/x`), reading only fixed metadata.
pub(crate) fn serve(
    request: &HttpRequest<'static>,
    domains_cert: &DomainsCert,
    load_doc: impl Fn(&AccountId) -> Option<(Vec<u8>, Hash)>,
    load_digest: impl Fn(&AccountId) -> Option<Hash>,
) -> HttpResponse<'static> {
    let path = request.get_path().unwrap_or_default();
    let route = parse_route(&path);
    let (expr_path, mut response, hit_doc, fallback) = match route {
        Route::Account(id) => match load_doc(&id) {
            Some((document, digest)) => {
                let text = id.to_string();
                (
                    vec!["http_expr".into(), text, "<$>".into()],
                    document_response(document),
                    Some((id, digest)),
                    false,
                )
            }
            None => (
                vec!["http_expr".into(), "<*>".into()],
                not_found_response(),
                None,
                true,
            ),
        },
        Route::Domains => (
            vec![
                "http_expr".into(),
                IC_DOMAINS_FIRST.into(),
                IC_DOMAINS_SECOND.into(),
                "<$>".into(),
            ],
            domains_response(domains_cert),
            None,
            false,
        ),
        Route::Favicon => (
            vec!["http_expr".into(), FAVICON_SEG.into(), "<$>".into()],
            favicon_response(),
            None,
            false,
        ),
        Route::NotFound => (
            vec!["http_expr".into(), "<*>".into()],
            not_found_response(),
            None,
            true,
        ),
    };
    let witness = witness(
        &path,
        expr_path[1].as_bytes(),
        fallback,
        hit_doc,
        domains_cert,
        &load_digest,
    );
    // Depend on batch time so the replica query cache never serves an expired
    // `data_certificate` across HTTP gateway freshness windows with no writes.
    #[cfg(target_arch = "wasm32")]
    let _certificate_batch_time = ic_cdk::api::time();
    if let Some(certificate) = ic_cdk::api::data_certificate() {
        add_v2_certificate_header(&certificate, &mut response, &witness, &expr_path);
    }
    response
}

fn witness(
    path: &str,
    first_segment: &[u8],
    fallback_response: bool,
    hit_doc: Option<(AccountId, Hash)>,
    domains_cert: &DomainsCert,
    load_digest: &impl Fn(&AccountId) -> Option<Hash>,
) -> HashTree {
    let (fb_keys, fb_len) = if fallback_response {
        fallback_keys(path)
    } else {
        ([first_segment, b"", b""], 1)
    };
    let keys = &fb_keys[..fb_len];
    let child = |key: &[u8]| {
        if key == WILDCARD_TERM {
            return response_only_chain_tree(*NOT_FOUND_RESPONSE_HASH);
        }
        if key == IC_DOMAINS_FIRST.as_bytes() {
            return labeled(
                IC_DOMAINS_SECOND.as_bytes(),
                labeled(
                    EXACT_TERM,
                    response_only_chain_tree(domains_cert.response_hash),
                ),
            );
        }
        if key == FAVICON_SEG.as_bytes() {
            return labeled(EXACT_TERM, response_only_chain_tree(*FAVICON_RESPONSE_HASH));
        }
        let id = std::str::from_utf8(key)
            .ok()
            .and_then(|text| text.parse::<AccountId>().ok())
            .expect("certified account segment");
        let digest = match hit_doc {
            Some((hit_id, hit_digest)) if hit_id == id => hit_digest,
            _ => load_digest(&id).expect("certified document"),
        };
        doc_subtree(digest)
    };
    fork(
        pruned(DOCUMENTS.with_borrow(|tree| labeled_hash(DOCUMENT_PREFIX, &tree.root_hash()))),
        labeled(
            PATH_PREFIX,
            TREE.with_borrow(|tree| tree.witness(keys, child)),
        ),
    )
}

/// Return the exact same JSON bytes as certified HTTP responses for one or more
/// accounts (1..=64, bounded by `MAX_CERTIFIED_RESPONSE_BYTES`), lazily loading
/// document payloads only for keys present in the certification tree.
pub(crate) fn document_batches(
    canister: candid::Principal,
    ids: &[AccountId],
    load_doc: impl Fn(&AccountId) -> Option<Vec<u8>>,
) -> Result<CertifiedBatch> {
    let certificate = dmsg_runtime::query_certificate()?;
    let keys = ids.iter().map(|id| id.to_vec()).collect();
    let http_root = TREE.with_borrow(|tree| labeled_hash(PATH_PREFIX, &tree.root_hash()));
    dmsg_runtime::certified_batch(canister, keys, certificate, |key| {
        let mut loaded = None;
        let proof = DOCUMENTS.with_borrow(|tree| {
            tree.witness(&[key], |key| {
                let id = AccountId(key.try_into().expect("12-byte account key"));
                let bytes = load_doc(&id).expect("certified document");
                loaded = Some(bytes.clone());
                leaf(bytes)
            })
        });
        (
            loaded,
            fork(labeled(DOCUMENT_PREFIX, proof), pruned(http_root)),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ic_certification::SubtreeLookupResult;
    use ic_http_certification::{
        HttpCertification, HttpCertificationPath, HttpCertificationTree,
        HttpCertificationTreeEntry, utils::more_specific_wildcards_for,
    };
    use std::cell::Cell;
    use std::collections::BTreeSet;

    fn reference_subtree(
        path: HttpCertificationPath<'static>,
        resp: &HttpResponse<'static>,
        digest: Option<Hash>,
    ) -> HashTree {
        let cert = HttpCertification::response_only(&CEL, resp, digest.map(Hash::into_array))
            .expect("certifiable response");
        let entry = HttpCertificationTreeEntry::new(path.clone(), cert);
        let seg = path.to_expr_path().swap_remove(1).into_bytes();
        let mut tree = HttpCertificationTree::default();
        tree.insert(&entry);
        match tree.as_hash_tree().lookup_subtree([PATH_PREFIX, &seg]) {
            SubtreeLookupResult::Found(child) => child,
            _ => unreachable!(),
        }
    }

    #[test]
    fn routing_matches_certification_segments_and_keeps_trailing_slash() {
        let id = AccountId([9; 12]);
        assert_eq!(parse_route(""), Route::NotFound);
        assert_eq!(parse_route("/"), Route::NotFound);
        assert_eq!(parse_route("///"), Route::NotFound);
        assert_eq!(parse_route(&format!("/{id}")), Route::Account(id));
        assert_eq!(parse_route(&format!("//{id}")), Route::Account(id));
        assert_eq!(parse_route(&format!("///{id}")), Route::Account(id));
        assert_eq!(parse_route(&format!("/{id}/")), Route::NotFound);
        assert_eq!(parse_route(&format!("//{id}//")), Route::NotFound);
        assert_eq!(parse_route(&format!("/{id}/x")), Route::NotFound);
        assert_eq!(
            parse_route(&format!("/{}", id.to_string().to_uppercase())),
            Route::NotFound
        );
        assert_eq!(parse_route("/.well-known/ic-domains"), Route::Domains);
        assert_eq!(parse_route("/.well-known//ic-domains"), Route::Domains);
        assert_eq!(parse_route("/.well-known/ic-domains/"), Route::NotFound);
        assert_eq!(parse_route("/favicon.ico"), Route::Favicon);
        assert_eq!(parse_route("//favicon.ico"), Route::Favicon);
        assert_eq!(parse_route("/favicon.ico/"), Route::NotFound);
    }

    #[test]
    fn fallback_keys_match_more_specific_wildcards_without_duplicates() {
        let id = AccountId([9; 12]);
        let deep = format!("/{id}{}", "/a".repeat(250));
        let fallback_expr: Vec<Vec<u8>> = HttpCertificationPath::wildcard("")
            .to_expr_path()
            .into_iter()
            .map(String::into_bytes)
            .collect();
        for path in [
            "",
            "/",
            "///",
            "foo",
            "/unknown",
            "/a/b/c",
            "/a/b/c/",
            "/<*>",
            "/<*>/x",
            "/<$>",
            "/<$>/x",
            &format!("/{id}/"),
            &format!("/{id}/<$>"),
            &format!("/{id}/<*>"),
            "/.well-known",
            "/.well-known/x",
            "/.well-known/ic-domains/",
            "/favicon.ico/",
            "/favicon.ico/missing",
            deep.as_str(),
        ] {
            let req: Vec<Vec<u8>> = HttpCertificationPath::exact(path)
                .to_expr_path()
                .into_iter()
                .map(String::into_bytes)
                .collect();
            let mut expected = BTreeSet::new();
            expected.insert(WILDCARD_TERM.to_vec());
            expected.insert(req[1].clone());
            for more in more_specific_wildcards_for(&req, &fallback_expr) {
                if let Some(first) = more.into_iter().next() {
                    expected.insert(first);
                }
            }
            let (raw, len) = fallback_keys(path);
            let actual: BTreeSet<Vec<u8>> = raw[..len].iter().map(|s| s.to_vec()).collect();
            assert_eq!(actual.len(), len, "duplicate key for {path}");
            assert_eq!(actual, expected, "mismatch for {path}");
        }
    }

    #[test]
    fn fallback_witness_proves_more_specific_paths_absent_with_single_load() {
        use ic_certification::hash_tree::SubtreeLookupResult::*;
        let domains = build_domains_cert(&["id.dmsg.test".to_string()]);
        certify_fixed(&domains);
        let id = AccountId([9; 12]);
        let digest = sha256(b"{}");
        certify_document(&id, digest, b"{}");
        let loads = Cell::new(0usize);
        let load_digest = |found: &AccountId| {
            loads.set(loads.get() + 1);
            (*found == id).then_some(digest)
        };
        let root = fork_hash(
            &DOCUMENTS.with_borrow(|tree| labeled_hash(DOCUMENT_PREFIX, &tree.root_hash())),
            &TREE.with_borrow(|tree| labeled_hash(PATH_PREFIX, &tree.root_hash())),
        );
        let fallback = HttpCertificationPath::wildcard("");
        let deep = format!("/{id}{}", "/seg".repeat(500));
        for path in [
            "/unknown",
            "/",
            "/a/b",
            &format!("/{id}/"),
            "/.well-known/x",
            "/favicon.ico/",
            "/favicon.ico/missing",
            "/<*>",
            "/<$>",
            deep.as_str(),
        ] {
            loads.set(0);
            let tree = witness(path, WILDCARD_TERM, true, None, &domains, &load_digest);
            assert!(loads.get() <= 1, "{path} loaded {} times", loads.get());
            assert_eq!(tree.digest(), root, "{path}");
            let request = HttpCertificationPath::exact(path.to_string()).to_expr_path();
            let lookup =
                |parts: Vec<String>| tree.lookup_subtree(parts.iter().map(|p| p.as_bytes()));
            assert!(matches!(lookup(request.clone()), Absent), "{path} exact");
            assert!(
                matches!(lookup(fallback.to_expr_path()), Found(_)),
                "{path} fallback"
            );
        }
        // Hit response must reuse the already-loaded digest without calling load_digest.
        loads.set(0);
        let hit_tree = witness(
            &format!("/{id}"),
            id.to_string().as_bytes(),
            false,
            Some((id, digest)),
            &domains,
            &load_digest,
        );
        assert_eq!(loads.get(), 0);
        assert_eq!(hit_tree.digest(), root);
    }

    #[test]
    fn precomputed_subtrees_match_reference_http_certification_tree() {
        let id = AccountId([9; 12]);
        for body in [
            vec![],
            br#"{"controllers":[]}"#.to_vec(),
            vec![b'a'; 65_536],
        ] {
            let digest = sha256(&body);
            let expected = reference_subtree(
                HttpCertificationPath::exact(format!("/{id}")),
                &document_response(body),
                None,
            );
            assert_eq!(doc_subtree_hash(digest), expected.digest());
            assert_eq!(doc_subtree(digest).digest(), expected.digest());
        }
        let domains = build_domains_cert(&["id.dmsg.test".into(), "id2.dmsg.test".into()]);
        assert_eq!(
            domains.subtree_hash,
            reference_subtree(
                HttpCertificationPath::exact("/.well-known/ic-domains"),
                &domains_response(&domains),
                None,
            )
            .digest()
        );
        assert_eq!(
            *FAVICON_SUBTREE_HASH,
            reference_subtree(
                HttpCertificationPath::exact("/favicon.ico"),
                &favicon_response(),
                None,
            )
            .digest()
        );
        assert_eq!(
            *NOT_FOUND_SUBTREE_HASH,
            reference_subtree(
                HttpCertificationPath::wildcard(""),
                &not_found_response(),
                None,
            )
            .digest()
        );
    }

    /// Upgrades keep each document's certified hash, and a query rebuilds the
    /// response and asserts it against that hash. If this value changes
    /// (headers, the certification expression or an `ic-http-certification`
    /// upgrade), the same release must recertify every published document.
    #[test]
    fn document_response_certification_is_pinned() {
        let digest = Hash::new([7; 32]);
        assert_eq!(
            dmsg_runtime::admin::hex(&doc_subtree_hash(digest)),
            "2ccb4966542398b9c91eaa28c4d2df6b4d4ec85733fa1382fb0bdbf90811578d"
        );
    }
}
