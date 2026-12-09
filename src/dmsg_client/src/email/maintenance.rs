//! Synced-before-publish `EmailKeyRecord` & `EmailKeyDescriptor` maintenance pipeline.
//!
//! Mirrors `inbox::maintenance` (`prepare` before content upload -> `finish` asserts
//! `row.state == SYNCED` before publishing to `InboxDO`), while deliberately decoupling
//! `EmailKeyDescriptor` from pure `security_epoch` changes (EMAIL-D05).

use super::*;
use crate::account::Security;
use crate::hold::{Hold, Unlocked};
use dmsg_types::user::{Capability, ControllerRole, VaultWriteState};

const EMAIL_KEY_CHECKED_META: &str = "email-key-security-v2";
const GRACE_WINDOW_MS: u64 = 24 * 60 * 60 * 1000;
/// Unix seconds at which this device publishes the `PQMail/1` directory bundles again; set
/// whenever it publishes them.
pub(super) const PQMAIL_RENEW_META: &str = "pqmail-directory-renew-at";

/// Pending `EmailKeyDescriptor` publish deferred until content sync confirms `EMAIL_KEY_KIND` is `SYNCED`.
#[derive(Clone, Debug)]
pub(crate) struct EmailKeyRefresh {
    stamp: (u64, u64, u64),
    email_key_gen: u64,
    grace_prev_gen: Option<u64>,
    grace_until_ms: Option<u64>,
}

pub(super) fn is_root_administrator(security: &Security, device_id: &Hash) -> bool {
    security
        .devices
        .get(device_id)
        .filter(|d| d.revoked_at.is_none())
        .is_some_and(|d| {
            d.input.role == ControllerRole::Administrator
                && d.input.capabilities.contains(&Capability::RootManage)
                && d.input.capabilities.contains(&Capability::VaultUnlock)
        })
}

/// An epoch change warrants checking the signer's authority and the devices holding the key.
/// The descriptor itself remains bound only to the root generation.
fn email_key_stamp(security: &Security, current_gen: u64) -> (u64, u64, u64) {
    (
        security.snapshot.security_epoch,
        security.snapshot.content_root_generation,
        current_gen,
    )
}

/// Called after pulling content and before uploading in `sync.rs`.
///
/// Handles all 5 EMAIL-D05 triggers:
/// 1. Initial `EmailKeyRecord` creation (`gen = 1`, archiving legacy `INBOX_KEY`/`INBOX_PQ_KEY` read-only)
/// 2. `content_root_generation` advanced (rotates if PQ status or root reset requires, otherwise refreshes binding)
/// 3. Pure `security_epoch` change -> **no-op**
/// 4. Previous descriptor signer revoked or lost `root_manage` -> re-signs with this `root_administrator`
/// 5. This device upgraded to ML-DSA-65 -> re-signs hybrid Tag 98 descriptor
pub(crate) async fn prepare<H: Hold>(h: &H) -> Result<Option<EmailKeyRefresh>> {
    let h = Unlocked::new(h).await?;
    let Some((security, device_id, local_ring)) = h
        .with(|c| {
            let security = c.fresh()?;
            let device_id = c.device_id()?;
            if security.snapshot.vault_write_state != VaultWriteState::Ready
                || c.roots()?.generation != security.snapshot.content_root_generation
                || !is_root_administrator(&security, &device_id)
            {
                return Ok(None);
            }
            let ring = c.email_key_record()?;
            let current_gen = ring.as_ref().map_or(0, |r| r.current_gen);
            if current_gen > 0
                && c.workspace
                    .store
                    .meta::<(u64, u64, u64)>(EMAIL_KEY_CHECKED_META)?
                    == Some(email_key_stamp(&security, current_gen))
            {
                return Ok(None);
            }
            Ok(Some((security, device_id, ring)))
        })
        .await?
    else {
        return Ok(None);
    };

    // Inspect remote EmailKeyDescriptor to check if publishing or rotation is needed.
    let relay = h.with(|c| Ok(c.relay())).await?;
    let remote = match operations::public_email_key(&relay, &h.account).await {
        Ok(descriptor) => descriptor,
        // A descriptor bound to an earlier root is no longer served.
        Err(Error::RekeyRequired) => None,
        Err(error) => return Err(error),
    };
    let remote_gen = remote
        .as_ref()
        .and_then(|v| v["email_key_gen"].as_u64())
        .unwrap_or(0);
    let remote_bound_root = remote
        .as_ref()
        .and_then(|v| v["bound_root_generation"].as_u64())
        .unwrap_or(0);
    let remote_pq_signed = remote
        .as_ref()
        .and_then(|v| v["post_quantum_signed"].as_bool())
        .unwrap_or(false);
    let remote_signer_active = remote
        .as_ref()
        .and_then(|v| v["signer_device_id"].as_str())
        .and_then(|s| hex::decode(s).ok())
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .is_some_and(|id| is_root_administrator(&security, &Hash::new(id)));

    let device_has_pq_sig = security
        .pq_commitments
        .get(&device_id)
        .and_then(|c| c.sig_digest)
        .is_some();

    let current_vault_devices: BTreeSet<String> = security
        .devices
        .iter()
        .filter(|(_, d)| {
            d.revoked_at.is_none() && d.input.capabilities.contains(&Capability::VaultUnlock)
        })
        .map(|(id, _)| hex::encode(id.as_slice()))
        .collect();

    let needs_rotate = match &local_ring {
        None => false,
        Some(ring) => {
            // Rotate email key on all 4 automatic EMAIL-D04 triggers:
            // (1) VaultUnlock device revoked, (2) VaultUnlock capability removed,
            // (3) recovery/content root reset, (4) classic -> strict PQ root upgrade.
            // Adding a new device keeps prior VaultUnlock devices as a subset -> re-signs bound_root only!
            let active = ring.keys.iter().find(|k| k.r#gen == ring.current_gen);
            let created_root = active.map_or(0, |k| k.created_root_generation);
            let vault_device_removed = active.is_some_and(|entry| {
                !entry.vault_unlock_devices.is_empty()
                    && entry
                        .vault_unlock_devices
                        .iter()
                        .any(|id| !current_vault_devices.contains(id))
            });
            let pq_upgrade_needed = security
                .pq
                .as_ref()
                .and_then(|p| p.pq_since_generation)
                .is_some_and(|since| {
                    created_root < since && security.snapshot.content_root_generation >= since
                });
            let reset_occurred = security
                .pq
                .as_ref()
                .and_then(|p| p.content_root_reset_generation)
                .is_some_and(|reset_gen| created_root < reset_gen);
            vault_device_removed || pq_upgrade_needed || reset_occurred
        }
    };

    let current_gen = local_ring.as_ref().map_or(0, |r| r.current_gen);
    let needs_publish = local_ring.is_none()
        || needs_rotate
        || remote_gen == 0
        || remote_gen != current_gen
        || remote_bound_root != security.snapshot.content_root_generation
        || !remote_signer_active
        || (device_has_pq_sig && !remote_pq_signed);

    let prev_gen = local_ring.as_ref().map(|r| r.current_gen);
    let observed = email_key_stamp(&security, current_gen);
    let next = h
        .with(|c| {
            let live = c.fresh()?;
            let gen_now = c.email_key_record()?.map_or(0, |r| r.current_gen);
            ensure(
                email_key_stamp(&live, gen_now) == observed,
                Error::VersionConflict,
            )?;
            let (ring, _) = c.ensure_email_key_ring(needs_rotate)?;
            let stamp = email_key_stamp(&live, ring.current_gen);
            if !needs_publish {
                c.workspace.store.set_meta(EMAIL_KEY_CHECKED_META, &stamp)?;
            }
            Ok((ring.current_gen, stamp))
        })
        .await?;
    if !needs_publish {
        return Ok(None);
    }
    let (grace_prev_gen, grace_until_ms) = if needs_rotate && let Some(prev) = prev_gen {
        (Some(prev), Some(now_ms() + GRACE_WINDOW_MS))
    } else {
        (None, None)
    };

    Ok(Some(EmailKeyRefresh {
        stamp: next.1,
        email_key_gen: next.0,
        grace_prev_gen,
        grace_until_ms,
    }))
}

/// Called AFTER content upload finishes in `sync.rs`.
///
/// Strictly enforces synced-before-publish: refuses to publish `EmailKeyDescriptor`
/// until the `EMAIL_KEY_KIND` vault object is confirmed `SYNCED` in `AccountDO`.
pub(crate) async fn finish<H: Hold>(raw_h: &H, refresh: EmailKeyRefresh) -> Result<()> {
    let h = Unlocked::new(raw_h).await?;
    let ready = h
        .with(|c| {
            let security = c.fresh()?;
            let gen_now = c.email_key_record()?.ok_or(Error::NotFound)?.current_gen;
            if gen_now != refresh.email_key_gen
                || email_key_stamp(&security, gen_now) != refresh.stamp
            {
                return Ok(false);
            }
            let id = email_key_object(&h.account.to_string());
            let (row, _) = c.current(&id)?;
            Ok(row.state == crate::store::SYNCED)
        })
        .await?;
    if !ready {
        return Ok(());
    }

    match operations::publish_email_key(&h, refresh.grace_prev_gen, refresh.grace_until_ms).await {
        Ok(_) => {
            h.with(|c| {
                c.workspace
                    .store
                    .set_meta(EMAIL_KEY_CHECKED_META, &refresh.stamp)
            })
            .await
        }
        Err(Error::VersionConflict) => Ok(()),
        Err(err) => Err(err),
    }
}

fn remote_descriptor_usable(descriptor: &serde_json::Value, security: &Security) -> bool {
    let bound_ok = descriptor["bound_root_generation"].as_u64()
        == Some(security.snapshot.content_root_generation);
    let signer_ok = descriptor["signer_device_id"]
        .as_str()
        .and_then(|s| hex::decode(s).ok())
        .and_then(|b| <[u8; 32]>::try_from(b.as_slice()).ok())
        .is_some_and(|id| is_root_administrator(security, &Hash::new(id)));
    bound_ok && signer_ok
}

async fn remote_email_key_ready<H: Hold>(
    h: &Unlocked<'_, H>,
    relay: &crate::cloud::Cloud,
) -> Result<bool> {
    match operations::public_email_key(relay, &h.account).await {
        Ok(Some(descriptor)) => {
            h.with(|c| Ok(remote_descriptor_usable(&descriptor, &c.fresh()?)))
                .await
        }
        Ok(None) | Err(Error::RekeyRequired) => Ok(false),
        Err(error) => Err(error),
    }
}

/// Best-effort publication of the account's `EmailKeyDescriptor` so support
/// can reply by encrypted email even when feedback is sent before the first
/// automatic sync finishes.
pub(crate) async fn ensure_published_for_reply<H: Hold>(h: &Unlocked<'_, H>) -> Result<()> {
    let Some(relay) = h
        .with(|c| {
            let security = c.fresh()?;
            let device_id = c.device_id()?;
            if security.snapshot.vault_write_state != VaultWriteState::Ready
                || c.roots()?.generation != security.snapshot.content_root_generation
                || !is_root_administrator(&security, &device_id)
            {
                return Ok(None);
            }
            let current_gen = c.email_key_record()?.map_or(0, |r| r.current_gen);
            let synced = current_gen > 0
                && c.current(&email_key_object(&h.account.to_string()))
                    .is_ok_and(|(row, _)| row.state == crate::store::SYNCED);
            if synced
                && c.workspace
                    .store
                    .meta::<(u64, u64, u64)>(EMAIL_KEY_CHECKED_META)?
                    == Some(email_key_stamp(&security, current_gen))
            {
                return Ok(None);
            }
            Ok(Some(c.relay()))
        })
        .await?
    else {
        return Ok(());
    };
    if remote_email_key_ready(h, &relay).await? {
        return Ok(());
    }
    // Run one content sync pass so pull -> prepare -> push -> finish creates,
    // uploads (`SYNCED`), and publishes the key without conflicting with peers.
    crate::sync::sync(h).await?;

    let publish_stamp = h
        .with(|c| {
            let security = c.fresh()?;
            let device_id = c.device_id()?;
            if security.snapshot.vault_write_state != VaultWriteState::Ready
                || c.roots()?.generation != security.snapshot.content_root_generation
                || !is_root_administrator(&security, &device_id)
            {
                return Ok(None);
            }
            let Some(ring) = c.email_key_record()? else {
                return Ok(None);
            };
            let stamp = email_key_stamp(&security, ring.current_gen);
            let synced = c
                .current(&email_key_object(&h.account.to_string()))
                .is_ok_and(|(row, _)| row.state == crate::store::SYNCED);
            if !synced
                || c.workspace
                    .store
                    .meta::<(u64, u64, u64)>(EMAIL_KEY_CHECKED_META)?
                    == Some(stamp)
            {
                return Ok(None);
            }
            Ok(Some(stamp))
        })
        .await?;
    let Some(stamp) = publish_stamp else {
        return Ok(());
    };
    if remote_email_key_ready(h, &relay).await? {
        return Ok(());
    }
    match operations::publish_email_key(h, None, None).await {
        Ok(_) => {
            h.with(|c| c.workspace.store.set_meta(EMAIL_KEY_CHECKED_META, &stamp))
                .await
        }
        Err(Error::VersionConflict) => Ok(()),
        Err(err) => Err(err),
    }
}

/// Called after sync. Directory bundles expire, so the root administrator device that last
/// published them publishes them again when due. Any other administrator device publishes
/// them first, or takes over once the synced bundle state shows the renewal is overdue.
pub(crate) async fn renew_pqmail_directory<H: Hold>(raw_h: &H) -> Result<()> {
    let h = Unlocked::new(raw_h).await?;
    let now = (now_ms() / 1000) as i64;
    let due = h
        .with(|c| {
            let security = c.fresh()?;
            let synced = c
                .current(&email_key_object(&h.account.to_string()))
                .is_ok_and(|(row, _)| row.state == crate::store::SYNCED);
            let due = match c.workspace.store.meta::<i64>(PQMAIL_RENEW_META)? {
                Some(at) => at <= now || c.synced_directory_bundles_due(now, false)?,
                None => c.synced_directory_bundles_due(now, true)?,
            };
            Ok(synced && due && is_root_administrator(&security, &c.device_id()?))
        })
        .await?;
    if !due {
        return Ok(());
    }
    match operations::publish_pqmail_bundles(&h).await {
        // Another administrator device published a newer bundle; reschedule locally.
        Err(Error::VersionConflict) => {
            h.with(|c| c.workspace.store.delete_meta(PQMAIL_RENEW_META))
                .await
        }
        result => result,
    }
}
