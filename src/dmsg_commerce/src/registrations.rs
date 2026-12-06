//! Governance-owned public registrations; product delivery remains a separate authority.
use crate::store;
use candid::Principal;
use dmsg_protocol::{canonical, digest, integration::*};
use dmsg_runtime::admin::{self, Validation, hex, validation};
use dmsg_runtime::storage::{MapExt, Stored};
use dmsg_types::{integration::*, *};
use ic_stable_structures::{DefaultMemoryImpl, StableBTreeMap, memory_manager::VirtualMemory};
use std::{cell::RefCell, collections::BTreeMap};

type Memory = VirtualMemory<DefaultMemoryImpl>;
const MAX_APPS: u64 = 64;
const MAX_PRODUCTS: u64 = 256;
thread_local! {
    static APPS: RefCell<StableBTreeMap<Vec<u8>, Stored<AppRegistration>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(8)));
    static PRODUCTS: RefCell<StableBTreeMap<Vec<u8>, Stored<ProductRegistration>, Memory>> =
        RefCell::new(StableBTreeMap::init(store::memory(9)));
    // Append-only versioned product snapshots (`(digest(product_id), config_version)`) so
    // schema-9 orders store only `(product_id, config_version)` instead of repeating up to
    // 64 `beneficiary_authorities` principals per order.
    static PRODUCT_HISTORY: RefCell<
        StableBTreeMap<store::FixedKey<40>, Stored<ProductRegistration>, Memory>,
    > = RefCell::new(StableBTreeMap::init(store::memory(46)));
    // Bounded small tables (<= 64 apps, <= 256 products) mirrored on heap to avoid
    // repeated stable CBOR decodes on checkout, auth config, and query paths.
    static APP_CACHE: RefCell<Option<BTreeMap<String, AppRegistration>>> =
        const { RefCell::new(None) };
    static PRODUCT_CACHE: RefCell<Option<BTreeMap<String, ProductRegistration>>> =
        const { RefCell::new(None) };
    static PRODUCT_HISTORY_CACHE: RefCell<BTreeMap<[u8; 40], ProductRegistration>> =
        const { RefCell::new(BTreeMap::new()) };
}

fn product_version_key(product_id: &str, config_version: u64) -> [u8; 40] {
    let mut key = [0u8; 40];
    key[..32].copy_from_slice(digest("dmsg/registration/product-ver/v1", &product_id).as_slice());
    key[32..40].copy_from_slice(&config_version.to_be_bytes());
    key
}

/// Record an immutable product version snapshot and return whether `PRODUCT_HISTORY`
/// stores an exact byte-for-byte match for `(product_id, config_version)`.
pub(crate) fn intern_product(product: &ProductRegistration) -> bool {
    let key = product_version_key(&product.product_id, product.config_version);
    // ICRC treats an explicit zero subaccount and an omitted subaccount as equal.
    // The checkout commitment hashes their distinct serialized representations.
    let matches = |existing: &ProductRegistration| {
        existing == product && existing.merchant.subaccount == product.merchant.subaccount
    };
    if let Some(matched) = PRODUCT_HISTORY_CACHE.with_borrow(|c| c.get(&key).map(matches)) {
        return matched;
    }
    let stored = PRODUCT_HISTORY.with_borrow(|t| t.get(&store::FixedKey(key)).map(|v| v.0));
    if let Some(existing) = stored {
        let matched = matches(&existing);
        PRODUCT_HISTORY_CACHE.with_borrow_mut(|c| {
            if c.len() >= 512 {
                c.clear();
            }
            c.insert(key, existing);
        });
        return matched;
    }
    PRODUCT_HISTORY.with_borrow_mut(|t| {
        t.insert(store::FixedKey(key), Stored(product.clone()));
    });
    PRODUCT_HISTORY_CACHE.with_borrow_mut(|c| {
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(key, product.clone());
    });
    true
}

/// Resolve a versioned product snapshot stored in `PRODUCT_HISTORY`.
pub(crate) fn load_product_version(
    product_id: &str,
    config_version: u64,
) -> Option<ProductRegistration> {
    let key = product_version_key(product_id, config_version);
    if let Some(cached) = PRODUCT_HISTORY_CACHE.with_borrow(|c| c.get(&key).cloned()) {
        return Some(cached);
    }
    let loaded = PRODUCT_HISTORY.with_borrow(|t| t.get(&store::FixedKey(key)).map(|v| v.0))?;
    PRODUCT_HISTORY_CACHE.with_borrow_mut(|c| {
        if c.len() >= 512 {
            c.clear();
        }
        c.insert(key, loaded.clone());
    });
    Some(loaded)
}

fn ensure_caches() {
    APP_CACHE.with_borrow_mut(|cache| {
        if cache.is_none() {
            let map = APPS.with_borrow(|t| {
                t.page(vec![], MAX_APPS as usize)
                    .into_iter()
                    .map(|(_, app)| (app.app_id.clone(), app))
                    .collect()
            });
            *cache = Some(map);
        }
    });
    PRODUCT_CACHE.with_borrow_mut(|cache| {
        if cache.is_none() {
            let map = PRODUCTS.with_borrow(|t| {
                t.page(vec![], MAX_PRODUCTS as usize)
                    .into_iter()
                    .map(|(_, product)| (product.product_id.clone(), product))
                    .collect()
            });
            *cache = Some(map);
        }
    });
}

pub(crate) fn reload_caches() {
    APP_CACHE.with_borrow_mut(|c| *c = None);
    PRODUCT_CACHE.with_borrow_mut(|c| *c = None);
    PRODUCT_HISTORY_CACHE.with_borrow_mut(|c| c.clear());
    ensure_caches();
}

fn load_app(id: &str) -> Option<AppRegistration> {
    ensure_caches();
    APP_CACHE.with_borrow(|c| c.as_ref().and_then(|m| m.get(id).cloned()))
}

fn load_product(id: &str) -> Option<ProductRegistration> {
    ensure_caches();
    PRODUCT_CACHE.with_borrow(|c| c.as_ref().and_then(|m| m.get(id).cloned()))
}

fn app_key(id: &str) -> Vec<u8> {
    digest("dmsg/registration/app/v1", &id).to_vec()
}

fn product_key(id: &str) -> Vec<u8> {
    digest("dmsg/registration/product/v2", &id).to_vec()
}

fn check_app_update(old: Option<&AppRegistration>, next: &AppRegistration) -> Result<()> {
    validate_app(next)?;
    if let Some(old) = old {
        ensure(
            old.app_id == next.app_id
                && old.environment == next.environment
                && old.authentication_receiver == next.authentication_receiver
                && old.action_authority == next.action_authority,
            Error::IntegrityFailed,
        )?;
        ensure(
            old == next || old.config_version.checked_add(1) == Some(next.config_version),
            Error::VersionConflict,
        )
    } else {
        ensure(next.config_version == 1, Error::VersionConflict)
    }
}

fn check_product_update(
    old: Option<&ProductRegistration>,
    next: &ProductRegistration,
) -> Result<()> {
    validate_product(next)?;
    if let Some(old) = old {
        ensure(
            old.product_id == next.product_id
                && old.environment == next.environment
                && old.quote_authority == next.quote_authority
                // Existing subjects keep their authority; new homes are appended.
                && next
                    .beneficiary_authorities
                    .starts_with(&old.beneficiary_authorities)
                && old.adapter == next.adapter
                && old.subject_schema == next.subject_schema
                && old.subject_size == next.subject_size,
            Error::IntegrityFailed,
        )?;
        ensure(
            old == next || old.config_version.checked_add(1) == Some(next.config_version),
            Error::VersionConflict,
        )
    } else {
        ensure(next.config_version == 1, Error::VersionConflict)
    }
}

fn principals(list: &[Principal]) -> String {
    list.iter()
        .map(Principal::to_text)
        .collect::<Vec<_>>()
        .join(", ")
}

// Returns false when the same registration is already recorded.
fn check_app(app: &AppRegistration) -> Result<bool> {
    ensure(
        store::config(|c| c.environment == app.environment),
        Error::Forbidden,
    )?;
    let old = load_app(&app.app_id);
    check_app_update(old.as_ref(), app)?;
    ensure(
        old.is_some() || APPS.with_borrow(|t| t.len()) < MAX_APPS,
        Error::QuotaExceeded,
    )?;
    for id in &app.product_ids {
        load_product(id).ok_or(Error::NotFound)?;
    }
    Ok(old.as_ref() != Some(app))
}

/// Register or replace an app at the next config version. Every listed product
/// must already be registered.
#[ic_cdk::update]
fn register_integration_app(app: AppRegistration) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    if check_app(&app)? {
        APPS.with_borrow_mut(|t| t.put(app.app_id.as_bytes(), &app));
        APP_CACHE.with_borrow_mut(|c| {
            if let Some(m) = c.as_mut() {
                m.insert(app.app_id.clone(), app.clone());
            }
        });
        store::certify(app_key(&app.app_id), &app);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_register_integration_app(app: AppRegistration) -> Validation {
    validation(check_app(&app).map(|fresh| {
        format!(
            "Register app {} config version {}: origins [{}], products [{}], capabilities {:?}, profiles {:?}, authentication receiver {}, action authority {}, action schema {}, paused {}.{}",
            app.app_id,
            app.config_version,
            app.origins.join(", "),
            app.product_ids.join(", "),
            app.capabilities,
            app.profiles,
            app.authentication_receiver,
            app.action_authority,
            app.action_schema.as_ref().map_or("none".into(), |s| format!(
                "{} [{}]",
                hex(dmsg_protocol::app_action::action_schema_hash(s).as_slice()),
                s.commands
                    .iter()
                    .map(|c| c.name.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            )),
            app.paused,
            admin::unchanged(fresh, "Already registered"),
        )
    }))
}

// Returns false when the same registration is already recorded.
fn check_product(product: &ProductRegistration) -> Result<bool> {
    ensure(
        store::config(|c| c.environment == product.environment),
        Error::Forbidden,
    )?;
    let old = load_product(&product.product_id);
    check_product_update(old.as_ref(), product)?;
    ensure(
        old.is_some() || PRODUCTS.with_borrow(|t| t.len()) < MAX_PRODUCTS,
        Error::QuotaExceeded,
    )?;
    Ok(old.as_ref() != Some(product))
}

/// Register or replace a product at the next config version.
#[ic_cdk::update]
fn register_integration_product(product: ProductRegistration) -> Result<()> {
    store::check_admin(ic_cdk::api::msg_caller())?;
    if check_product(&product)? {
        PRODUCTS.with_borrow_mut(|t| t.put(product.product_id.as_bytes(), &product));
        PRODUCT_CACHE.with_borrow_mut(|c| {
            if let Some(m) = c.as_mut() {
                m.insert(product.product_id.clone(), product.clone());
            }
        });
        store::certify(product_key(&product.product_id), &product);
    }
    Ok(())
}

#[ic_cdk::query]
fn validate_register_integration_product(product: ProductRegistration) -> Validation {
    validation(check_product(&product).map(|fresh| {
        format!(
            "Register product {} config version {}: quote authority {}, beneficiary authorities [{}], adapter {}, subject {} ({} bytes), merchant {}, ledgers [{}], terms {}, paused {}.{}",
            product.product_id,
            product.config_version,
            product.quote_authority,
            principals(&product.beneficiary_authorities),
            product.adapter,
            product.subject_schema,
            product.subject_size,
            product.merchant,
            principals(&product.ledgers),
            hex(product.terms_hash.as_slice()),
            product.paused,
            admin::unchanged(fresh, "Already registered"),
        )
    }))
}

/// Replicated response used by the pinned user home during exact approval.
#[ic_cdk::update]
fn read_integration_configuration(
    app_id: String,
    product_id: Option<String>,
) -> Result<(AppRegistration, Option<ProductRegistration>)> {
    configuration(&app_id, product_id.as_deref())
}

pub(crate) fn configuration(
    app_id: &str,
    product_id: Option<&str>,
) -> Result<(AppRegistration, Option<ProductRegistration>)> {
    validate_identifier(app_id)?;
    let app = load_app(app_id).ok_or(Error::NotFound)?;
    let product = if let Some(id) = product_id {
        validate_identifier(id)?;
        ensure(app.product_ids.iter().any(|p| p == id), Error::Forbidden)?;
        Some(load_product(id).ok_or(Error::NotFound)?)
    } else {
        None
    };
    Ok((app, product))
}

/// The registered app and one of its products, as a checkout or adapter requires.
pub(crate) fn product_configuration(
    app_id: &str,
    product_id: &str,
) -> Result<(AppRegistration, ProductRegistration)> {
    let (app, product) = configuration(app_id, Some(product_id))?;
    Ok((app, product.ok_or(Error::NotFound)?))
}

/// Public, authenticated discovery. A paused configuration remains discoverable.
#[ic_cdk::query]
fn integration_configuration_certificate(
    app_id: String,
    product_id: Option<String>,
) -> Result<CertifiedBatch> {
    let (app, product) = configuration(&app_id, product_id.as_deref())?;
    let akey = app_key(&app_id);
    let mut keys = vec![akey.clone()];
    if let Some(id) = &product_id {
        keys.push(product_key(id));
    }
    store::CERT.with_borrow(|c| {
        c.batch(ic_cdk::api::canister_self(), keys, |key| {
            if key == akey.as_slice() {
                Some(canonical(&app))
            } else {
                product.as_ref().map(canonical)
            }
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::checkout_model::fixture::base as fixtures;

    #[test]
    fn registrations_reject_identity_replacement_and_support_idempotent_pause() {
        let old = fixtures::app();
        check_app_update(None, &old).unwrap();
        check_app_update(Some(&old), &old).unwrap();
        let mut next = old.clone();
        next.paused = true;
        assert_eq!(
            check_app_update(Some(&old), &next),
            Err(Error::VersionConflict)
        );
        next.config_version += 1;
        check_app_update(Some(&old), &next).unwrap();
        next.authentication_receiver = fixtures::principal(99);
        assert_eq!(
            check_app_update(Some(&old), &next),
            Err(Error::IntegrityFailed)
        );
        let old = fixtures::product();
        let mut next = old.clone();
        next.config_version += 1;
        next.paused = true;
        check_product_update(Some(&old), &next).unwrap();
        next.subject_schema = "different-v1".into();
        assert_eq!(
            check_product_update(Some(&old), &next),
            Err(Error::IntegrityFailed)
        );
        // Beneficiary authorities only grow, so existing subjects keep theirs.
        let mut next = old.clone();
        next.config_version += 1;
        next.beneficiary_authorities.push(fixtures::principal(77));
        check_product_update(Some(&old), &next).unwrap();
        let mut grown = next.clone();
        grown.config_version += 1;
        grown.beneficiary_authorities.remove(0);
        assert_eq!(
            check_product_update(Some(&next), &grown),
            Err(Error::IntegrityFailed)
        );
    }
}
