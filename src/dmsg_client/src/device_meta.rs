//! End-to-end encrypted device display metadata (`kind = "device_meta"`).
//!
//! Human-readable device names and platform labels never appear in plaintext on
//! the `dmsg_user` canister (`DeviceInput` stays strictly cryptographic). Instead,
//! each device's optional display name and platform travel inside encrypted
//! pairing/invitation tokens and are persisted as `kind = "device_meta"` content
//! objects sealed under the account's content root (`VRK_g`).

use crate::{
    Client,
    codec::{canonical, decode, sha256},
    content::record,
    hold::{Hold, Unlocked},
    now_ms,
};
use dmsg_types::{Error, Hash, Result, ensure, ensure_valid, user::MAX_DEVICES};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Synced content object kind for encrypted per-device display metadata.
pub const DEVICE_META_KIND: &str = "device_meta";

/// Canonical schema format identifier inside each encrypted device metadata payload.
pub const DEVICE_META_FORMAT: &str = "dmsg-device-meta/1";

/// Maximum UTF-8 byte length of a device display name.
pub const MAX_DEVICE_LABEL_BYTES: usize = 80;

/// Maximum UTF-8 byte length of a device platform label.
pub const MAX_DEVICE_PLATFORM_BYTES: usize = 40;

const PENDING_META_PREFIX: &str = "device-meta-pending:";

/// Host-supplied local device display defaults (e.g. `"MacBook Pro"`, `"macOS"`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct LocalDeviceHint {
    /// Human-readable local device name or model.
    pub label: Option<String>,
    /// Short OS / platform label (`macOS`, `iOS`, `Android`, `Windows`, `Linux`).
    pub platform: Option<String>,
}

/// Encrypted device metadata record persisted inside a `kind = "device_meta"` object.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceMetaRecord {
    /// Format identifier (`dmsg-device-meta/1`).
    pub format: String,
    /// Lowercase 64-character hex device identifier.
    pub device_id: String,
    /// Optional user-editable device name.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Optional platform or model summary (`macOS`, `iOS`, `Android`, etc.).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub platform: Option<String>,
    /// Last modification timestamp in Unix milliseconds.
    pub updated_at: u64,
}

/// Compile-time platform family label for this binary.
#[must_use]
pub fn default_platform_label() -> &'static str {
    if cfg!(target_os = "macos") {
        "macOS"
    } else if cfg!(target_os = "ios") {
        "iOS"
    } else if cfg!(target_os = "android") {
        "Android"
    } else if cfg!(target_os = "windows") {
        "Windows"
    } else if cfg!(target_os = "linux") {
        "Linux"
    } else {
        std::env::consts::OS
    }
}

/// Sanitize and bound an optional device display label; empty strings clear it.
///
/// # Errors
/// Rejects control characters or strings exceeding [`MAX_DEVICE_LABEL_BYTES`].
pub fn clean_device_label(raw: Option<&str>) -> Result<Option<String>> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    ensure(
        trimmed.len() <= MAX_DEVICE_LABEL_BYTES,
        Error::QuotaExceeded,
    )?;
    ensure_valid(!trimmed.chars().any(char::is_control), "device label")?;
    Ok(Some(trimmed.to_string()))
}

/// Sanitize and bound an optional platform label; empty strings clear it.
///
/// # Errors
/// Rejects control characters or strings exceeding [`MAX_DEVICE_PLATFORM_BYTES`].
pub fn clean_device_platform(raw: Option<&str>) -> Result<Option<String>> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    ensure(
        trimmed.len() <= MAX_DEVICE_PLATFORM_BYTES,
        Error::QuotaExceeded,
    )?;
    ensure_valid(!trimmed.chars().any(char::is_control), "device platform")?;
    Ok(Some(trimmed.to_string()))
}

/// Deterministic 64-character lowercase hex content object ID for `device_id`.
#[must_use]
pub fn device_meta_object_id(device_id: &Hash) -> String {
    let tag = format!("dmsg/device-meta-id/1:{}", hex::encode(**device_id));
    hex::encode(*sha256(tag.as_bytes()))
}

fn env_hostname() -> Option<String> {
    ["HOSTNAME", "COMPUTERNAME"]
        .into_iter()
        .find_map(|key| std::env::var(key).ok())
        .map(|raw| {
            let trimmed = raw.trim();
            trimmed
                .strip_suffix(".local")
                .unwrap_or(trimmed)
                .trim()
                .to_string()
        })
        .and_then(|s| clean_device_label(Some(&s)).ok().flatten())
}

fn pending_key(device_id: &Hash) -> String {
    format!("{PENDING_META_PREFIX}{}", hex::encode(**device_id))
}

impl Client {
    /// Keep what the host calls this device. It belongs to the installation,
    /// so it stays while logins and accounts select other workspaces; a name
    /// the person sets is the device's synced record, which wins over it.
    ///
    /// # Errors
    /// Returns validation errors.
    pub fn set_local_device_hint(
        &mut self,
        label: Option<&str>,
        platform: Option<&str>,
    ) -> Result<LocalDeviceHint> {
        self.device_hint = LocalDeviceHint {
            label: clean_device_label(label)?,
            platform: clean_device_platform(platform)?,
        };
        Ok(self.local_device_hint())
    }

    /// The host's hint, falling back to environment hostname and OS family.
    pub(crate) fn local_device_hint(&self) -> LocalDeviceHint {
        let hint = self.device_hint.clone();
        LocalDeviceHint {
            label: hint.label.or_else(env_hostname),
            platform: hint
                .platform
                .or_else(|| Some(default_platform_label().to_string())),
        }
    }

    /// Read all decrypted per-device metadata records currently known in this workspace,
    /// combining synced `device_meta` content objects, staged pending entries and this
    /// device's own local fallback.
    pub fn device_meta_map(&self) -> BTreeMap<Hash, DeviceMetaRecord> {
        let mut out = BTreeMap::new();
        if let (Ok(roots), Ok(rows)) = (
            self.roots(),
            self.workspace.store.head_objects(DEVICE_META_KIND),
        ) {
            for row in rows {
                let Ok(obj) = record(&row) else {
                    continue;
                };
                if obj.tombstone {
                    continue;
                }
                let Ok(bytes) = obj.open(self.environment(), roots) else {
                    continue;
                };
                let Ok(meta) = decode::<DeviceMetaRecord>(&bytes, crate::content::MAX_OBJECT)
                else {
                    continue;
                };
                if meta.format != DEVICE_META_FORMAT {
                    continue;
                }
                let Ok(raw) = hex::decode(&meta.device_id) else {
                    continue;
                };
                let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice()) else {
                    continue;
                };
                let id = Hash::new(arr);
                if out
                    .get(&id)
                    .is_none_or(|prev: &DeviceMetaRecord| meta.updated_at >= prev.updated_at)
                {
                    out.insert(id, meta);
                }
            }
        }
        if let Ok(keys) = self.keys()
            && let Ok(pending) = self.workspace.private_after::<DeviceMetaRecord>(
                keys,
                PENDING_META_PREFIX,
                "",
                MAX_DEVICES * 2,
            )
        {
            for meta in pending {
                if let Ok(raw) = hex::decode(&meta.device_id)
                    && let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice())
                {
                    let id = Hash::new(arr);
                    if out
                        .get(&id)
                        .is_none_or(|prev| meta.updated_at >= prev.updated_at)
                    {
                        out.insert(id, meta);
                    }
                }
            }
        }
        let own = self.workspace.meta.device_id;
        let hint = self.local_device_hint();
        out.entry(own)
            .and_modify(|entry| {
                if entry.platform.is_none() {
                    entry.platform = hint.platform.clone();
                }
                if entry.updated_at == 0 && entry.label.is_none() {
                    entry.label = hint.label.clone();
                }
            })
            .or_insert_with(|| DeviceMetaRecord {
                format: DEVICE_META_FORMAT.into(),
                device_id: hex::encode(*own),
                label: hint.label,
                platform: hint.platform,
                updated_at: 0,
            });
        out
    }

    /// Persist or stage encrypted display metadata for `device_id`.
    ///
    /// Writes a synced `device_meta` content object immediately when the content
    /// root is open on a cloud account; otherwise stages it under `LDK` so
    /// [`Self::flush_pending_device_meta`] commits it once root setup/rotation finishes.
    pub fn record_device_meta(
        &self,
        device_id: Hash,
        label: Option<&str>,
        platform: Option<&str>,
    ) -> Result<DeviceMetaRecord> {
        let keys = self.keys()?;
        let clean_label = clean_device_label(label)?;
        let existing = self.device_meta_map().remove(&device_id);
        let clean_platform = match platform {
            Some(_) => clean_device_platform(platform)?,
            None => existing.as_ref().and_then(|e| e.platform.clone()),
        };
        let now = now_ms();
        let meta = DeviceMetaRecord {
            format: DEVICE_META_FORMAT.into(),
            device_id: hex::encode(*device_id),
            label: clean_label,
            platform: clean_platform,
            updated_at: now,
        };
        if !self.is_local() && self.roots().is_ok() {
            self.migrate_short_device_meta()?;
            self.write_device_meta_object(device_id, &meta)?;
            let _ = self.workspace.delete_private(&pending_key(&device_id));
        } else {
            self.workspace
                .put_private(keys, &pending_key(&device_id), &meta)?;
        }
        Ok(meta)
    }

    /// Migrate any `device_meta` objects written under the legacy 32-hex ID from
    /// `2.3.0-beta.1` onto the full 64-hex [`device_meta_object_id`] and remove
    /// the invalid rows, heads and sync jobs so queued uploads recover cleanly.
    fn migrate_short_device_meta(&self) -> Result<usize> {
        let stale: Vec<crate::store::ObjectRow> = self
            .workspace
            .store
            .objects_of_kind(DEVICE_META_KIND)?
            .into_iter()
            .filter(|row| crate::upload::hex_id(&row.item).is_err())
            .collect();
        if stale.is_empty() {
            return Ok(0);
        }
        let mut rescued: BTreeMap<Hash, DeviceMetaRecord> = BTreeMap::new();
        if let Ok(roots) = self.roots() {
            for row in &stale {
                let Ok(obj) = record(row) else {
                    continue;
                };
                if obj.tombstone {
                    continue;
                }
                let Ok(bytes) = obj.open(self.environment(), roots) else {
                    continue;
                };
                let Ok(meta) = decode::<DeviceMetaRecord>(&bytes, crate::content::MAX_OBJECT)
                else {
                    continue;
                };
                if meta.format != DEVICE_META_FORMAT {
                    continue;
                }
                let Ok(raw) = hex::decode(&meta.device_id) else {
                    continue;
                };
                let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice()) else {
                    continue;
                };
                let id = Hash::new(arr);
                if rescued
                    .get(&id)
                    .is_none_or(|prev| meta.updated_at >= prev.updated_at)
                {
                    rescued.insert(id, meta);
                }
            }
        }
        let mut written = 0usize;
        self.workspace.store.atomic(|store| {
            for (device_id, meta) in rescued {
                let id = device_meta_object_id(&device_id);
                let has_newer = store
                    .head(&id)?
                    .and_then(|rev| store.object(&format!("{id}:{rev}")).ok().flatten())
                    .and_then(|row| record(&row).ok())
                    .filter(|obj| !obj.tombstone)
                    .and_then(|obj| {
                        let roots = self.roots().ok()?;
                        let bytes = obj.open(self.environment(), roots).ok()?;
                        decode::<DeviceMetaRecord>(&bytes, crate::content::MAX_OBJECT).ok()
                    })
                    .is_some_and(|prev| {
                        prev.updated_at > meta.updated_at
                            || (prev.label == meta.label && prev.platform == meta.platform)
                    });
                if !has_newer {
                    self.write_device_meta_object(device_id, &meta)?;
                    written += 1;
                }
            }
            for row in &stale {
                store.delete_object(&row.key)?;
                store.delete_job(&row.key)?;
                store.delete_head(&row.item)?;
            }
            Ok(())
        })?;
        Ok(written)
    }

    fn write_device_meta_object(&self, device_id: Hash, meta: &DeviceMetaRecord) -> Result<()> {
        let id = device_meta_object_id(&device_id);
        let parent = self.workspace.store.head(&id)?;
        if let Some(rev) = &parent
            && let Some(row) = self.workspace.store.object(&format!("{id}:{rev}"))?
            && let Ok(obj) = record(&row)
            && !obj.tombstone
            && let Ok(roots) = self.roots()
            && let Ok(bytes) = obj.open(self.environment(), roots)
            && let Ok(prev) = decode::<DeviceMetaRecord>(&bytes, crate::content::MAX_OBJECT)
            && prev.label == meta.label
            && prev.platform == meta.platform
        {
            return Ok(());
        }
        let payload = canonical(meta);
        self.write(DEVICE_META_KIND, id, parent, false, &payload, None)?;
        Ok(())
    }

    /// Flush any `LDK`-staged device metadata records into synced `device_meta`
    /// content objects once the content root is open, and publish what the host
    /// calls this device while it has no record yet.
    pub fn flush_pending_device_meta(&self) -> Result<usize> {
        if self.is_local() || self.roots().is_err() {
            return Ok(0);
        }
        let mut written = self.migrate_short_device_meta()?;
        let keys = self.keys()?;
        let pending: Vec<DeviceMetaRecord> =
            self.workspace
                .private_after(keys, PENDING_META_PREFIX, "", MAX_DEVICES * 2)?;
        for meta in pending {
            if let Ok(raw) = hex::decode(&meta.device_id)
                && let Ok(arr) = <[u8; 32]>::try_from(raw.as_slice())
            {
                let device_id = Hash::new(arr);
                self.write_device_meta_object(device_id, &meta)?;
                self.workspace.delete_private(&pending_key(&device_id))?;
                written += 1;
            }
        }
        let own = self.workspace.meta.device_id;
        if self.device_hint != LocalDeviceHint::default()
            && self
                .workspace
                .store
                .head(&device_meta_object_id(&own))?
                .is_none()
        {
            let hint = self.local_device_hint();
            let meta = DeviceMetaRecord {
                format: DEVICE_META_FORMAT.into(),
                device_id: hex::encode(*own),
                label: hint.label,
                platform: hint.platform,
                updated_at: now_ms(),
            };
            self.write_device_meta_object(own, &meta)?;
            written += 1;
        }
        Ok(written)
    }
}

/// Rename a device of the unlocked account and queue its encrypted `device_meta`
/// object for cross-device sync. Passing `None` or an empty string clears the
/// custom name while preserving any recorded platform label.
///
/// # Errors
/// Rejects locked workspaces, unknown devices and invalid labels.
pub async fn set_device_label<H: Hold>(
    h: &H,
    device_id: Hash,
    label: Option<&str>,
) -> Result<DeviceMetaRecord> {
    let h = Unlocked::new(h).await?;
    let clean = clean_device_label(label)?;
    let needs_refresh = h
        .with(|c| {
            Ok(c.security
                .as_ref()
                .is_none_or(|sec| !sec.devices.contains_key(&device_id)))
        })
        .await?;
    if needs_refresh {
        let _ = crate::account::refreshed_security(&h).await?;
    }
    h.with(|c| {
        if device_id != c.workspace.meta.device_id {
            ensure(
                c.security
                    .as_ref()
                    .is_some_and(|sec| sec.devices.contains_key(&device_id)),
                Error::NotFound,
            )?;
        }
        c.record_device_meta(device_id, clean.as_deref(), None)
    })
    .await
}
