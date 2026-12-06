//! Post-quantum account state, separate `DEVICE_PQ_KEYS` stable table, and
//! independent `pq/<account>` certified-leaf builders.
//!
//! Keeping PQ state in dedicated stable memories (`memory(11)` and
//! `memory(12)`) leaves `ACCOUNTS`, `SecuritySnapshot` (schema 4/5),
//! `Device`, and `devices_root` byte-identical for legacy cross-account readers.

use crate::stable_codec::DevicePqKeyEntryRepr;
use crate::state::AccountState;
use crate::store::{DEVICE_PQ_KEYS, PQ_ACCOUNTS};
use dmsg_protocol::{pq_keys_root, pq_recovery_kit_digest};
use dmsg_runtime::storage::MapExt;
use dmsg_types::{user::*, *};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Local stable-storage wrapper for [`DevicePqKeyEntry`].
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct StoredDevicePqKey(pub(crate) DevicePqKeyEntry);

/// Persistent per-account post-quantum policy and root-history invariants.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub(crate) struct AccountPqState {
    pub(crate) content_recovery: ContentRecoveryMode,
    pub(crate) pq_lock: bool,
    pub(crate) pq_root_strict: bool,
    pub(crate) pq_since_generation: Option<u64>,
    pub(crate) content_root_reset_generation: Option<u64>,
    /// Generation eligible for post-recovery `ResetContentRoot`; cleared once
    /// the recovered device commits or resets the root.
    pub(crate) post_recovery_reset_generation: Option<u64>,
    /// Offline recovery kit digest actually sealed into the currently committed root.
    pub(crate) offline_recovery_committed_digest: Option<Hash>,
    /// Cached `pq_keys_root` over active devices' PQ commitments (absent on pre-schema-21 rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) pq_keys_root: Option<Hash>,
    /// Cached `offline_recovery_digest` of `content_recovery` (absent on pre-schema-21 rows).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) offline_recovery_digest: Option<Hash>,
    /// Inline active device PQ commitments (absent on pre-schema-22 rows).
    /// Avoids scanning 3.2 KiB `DEVICE_PQ_KEYS` rows for commitment queries and policy checks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) commitments: Option<BTreeMap<Hash, DevicePqCommitment>>,
}

impl AccountPqState {
    /// Whether every vault device must hold an X-Wing key under this policy.
    pub(crate) fn requires_pq_device(&self, takeover_enabled: bool) -> bool {
        requires_pq_device(self.pq_lock, &self.content_recovery, takeover_enabled)
    }

    pub(crate) fn default_for(account: &AccountState) -> Self {
        Self {
            content_recovery: if account.recovery_enabled.unwrap_or(true) {
                ContentRecoveryMode::VetKdClassic
            } else {
                ContentRecoveryMode::None
            },
            pq_lock: false,
            pq_root_strict: false,
            pq_since_generation: None,
            content_root_reset_generation: None,
            post_recovery_reset_generation: None,
            offline_recovery_committed_digest: None,
            pq_keys_root: None,
            offline_recovery_digest: None,
            commitments: None,
        }
    }

    pub(crate) fn set_content_recovery(&mut self, mode: ContentRecoveryMode) {
        self.content_recovery = mode;
        self.offline_recovery_digest = self.compute_offline_recovery_digest();
    }

    pub(crate) fn compute_offline_recovery_digest(&self) -> Option<Hash> {
        match &self.content_recovery {
            ContentRecoveryMode::OfflinePqKit {
                kit_id,
                suite,
                rk_pub,
            } => Some(pq_recovery_kit_digest(
                kit_id.as_ref(),
                suite,
                rk_pub.as_slice(),
            )),
            ContentRecoveryMode::None | ContentRecoveryMode::VetKdClassic => None,
        }
    }

    pub(crate) fn offline_recovery_digest(&self) -> Option<Hash> {
        match &self.content_recovery {
            ContentRecoveryMode::OfflinePqKit { .. } => self
                .offline_recovery_digest
                .or_else(|| self.compute_offline_recovery_digest()),
            ContentRecoveryMode::None | ContentRecoveryMode::VetKdClassic => None,
        }
    }
}

/// Transactional in-memory view of an account's PQ state and device PQ keys.
///
/// Pure mutation functions operate on a cloned `PqContext` and only persist
/// back to stable storage once every check succeeds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct PqContext {
    pub(crate) state: Option<AccountPqState>,
    /// Loaded or newly staged raw device PQ key entries (may be sparse when
    /// loaded from inline `state.commitments` or when raw blobs are off-chain).
    pub(crate) device_keys: BTreeMap<Hash, DevicePqKeyEntry>,
    /// Authoritative active PQ key commitments independent of raw blob storage.
    pub(crate) commitments: BTreeMap<Hash, DevicePqCommitment>,
    /// Devices revoked in this transaction whose `DEVICE_PQ_KEYS` rows must be deleted.
    pub(crate) removed_devices: Vec<Hash>,
    /// Set by `complete_recovery` to clear every prior device's `DEVICE_PQ_KEYS` row.
    pub(crate) cleared_all: bool,
}

impl PqContext {
    pub(crate) fn effective(&self, account: &AccountState) -> AccountPqState {
        self.state
            .clone()
            .unwrap_or_else(|| AccountPqState::default_for(account))
    }

    pub(crate) fn commitment(&self, device_id: &Hash) -> Option<DevicePqCommitment> {
        if let Some(c) = self.commitments.get(device_id) {
            return Some(c.clone());
        }
        self.device_keys
            .get(device_id)
            .map(commitment_from_entry)
    }

    pub(crate) fn has_device_key(&self, device_id: &Hash) -> bool {
        self.commitments.contains_key(device_id) || self.device_keys.contains_key(device_id)
    }

    pub(crate) fn has_sig_key(&self, device_id: &Hash) -> bool {
        self.commitments
            .get(device_id)
            .is_some_and(|c| c.sig_digest.is_some())
            || self
                .device_keys
                .get(device_id)
                .is_some_and(|e| e.sig_digest.is_some() || e.sig_pub.is_some())
    }

    pub(crate) fn kem_commitment(&self, device_id: &Hash) -> Option<(&str, Hash)> {
        if let Some(c) = self.commitments.get(device_id) {
            return Some((c.kem_suite.as_str(), c.kem_digest));
        }
        self.device_keys
            .get(device_id)
            .map(|e| (e.kem_suite.as_str(), e.kem_digest))
    }

    pub(crate) fn set_entry(&mut self, device_id: Hash, entry: DevicePqKeyEntry) {
        self.commitments
            .insert(device_id, commitment_from_entry(&entry));
        self.device_keys.insert(device_id, entry);
        self.removed_devices.retain(|id| *id != device_id);
    }

    pub(crate) fn set_signing_commitment(
        &mut self,
        device_id: Hash,
        suite: String,
        public_key: serde_bytes::ByteBuf,
        sig_digest: Hash,
        now: u64,
        by: Hash,
    ) {
        if let Some(c) = self.commitments.get_mut(&device_id) {
            c.sig_suite = Some(suite.clone());
            c.sig_digest = Some(sig_digest);
        } else if let Some(entry) = self.device_keys.get(&device_id) {
            let mut c = commitment_from_entry(entry);
            c.sig_suite = Some(suite.clone());
            c.sig_digest = Some(sig_digest);
            self.commitments.insert(device_id, c);
        }
        if let Some(entry) = self.device_keys.get_mut(&device_id) {
            entry.sig_suite = Some(suite);
            entry.sig_pub = Some(public_key);
            entry.sig_digest = Some(sig_digest);
            entry.registered_at = now;
            entry.registered_by = by;
        }
    }

    pub(crate) fn remove_device(&mut self, device_id: &Hash) {
        self.commitments.remove(device_id);
        self.device_keys.remove(device_id);
        if !self.removed_devices.contains(device_id) {
            self.removed_devices.push(*device_id);
        }
    }

    pub(crate) fn clear_all_devices(&mut self) {
        self.commitments.clear();
        self.device_keys.clear();
        self.removed_devices.clear();
        self.cleared_all = true;
    }

    pub(crate) fn active_commitments(
        &self,
        account: &AccountState,
    ) -> BTreeMap<Hash, DevicePqCommitment> {
        account
            .devices
            .iter()
            .filter(|(_, d)| d.revoked_at.is_none())
            .filter_map(|(id, _)| self.commitment(id).map(|c| (*id, c)))
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn snapshot(&self, account: &AccountState) -> Option<PqSnapshot> {
        let pq = self.state.as_ref()?;
        Some(build_snapshot(
            account,
            pq,
            &self.active_commitments(account),
        ))
    }
}

fn commitment_from_entry(entry: &DevicePqKeyEntry) -> DevicePqCommitment {
    DevicePqCommitment {
        kem_suite: entry.kem_suite.clone(),
        kem_digest: entry.kem_digest,
        sig_suite: entry.sig_suite.clone(),
        sig_digest: entry.sig_digest,
    }
}

/// Policies older clients cannot serve as vault devices: `pq_lock`, an offline
/// kit (only `RootBundle v4` carries it) and takeover without vetKD (they read
/// `recovery_enabled` as the combined takeover/vetKD switch and would wrap a
/// vetKD envelope the home rejects).
pub(crate) fn requires_pq_device(
    pq_lock: bool,
    content_recovery: &ContentRecoveryMode,
    takeover_enabled: bool,
) -> bool {
    pq_lock
        || match content_recovery {
            ContentRecoveryMode::OfflinePqKit { .. } => true,
            ContentRecoveryMode::None => takeover_enabled,
            ContentRecoveryMode::VetKdClassic => false,
        }
}

pub(crate) fn device_pq_key(account_id: &AccountId, device_id: &Hash) -> Vec<u8> {
    [account_id.as_slice(), device_id.as_slice()].concat()
}

pub(crate) fn load_state(account_id: &AccountId) -> Option<AccountPqState> {
    PQ_ACCOUNTS.with_borrow(|t| t.load(account_id.as_slice()))
}

pub(crate) fn load_device_pq_key(
    account_id: &AccountId,
    device_id: &Hash,
) -> Option<DevicePqKeyEntry> {
    DEVICE_PQ_KEYS
        .with_borrow(|t| t.load(&device_pq_key(account_id, device_id)))
        .map(|repr| repr.into_entry(*device_id))
}

/// Active PQ commitment for one device, avoiding `DEVICE_PQ_KEYS` reads once
/// `AccountPqState.commitments` is populated.
pub(crate) fn device_pq_commitment(
    account_id: &AccountId,
    device_id: &Hash,
) -> Option<DevicePqCommitment> {
    let state = load_state(account_id)?;
    if let Some(commitments) = state.commitments {
        return commitments.get(device_id).cloned();
    }
    load_device_pq_key(account_id, device_id).as_ref().map(commitment_from_entry)
}

fn scan_active_commitments(account: &AccountState) -> BTreeMap<Hash, DevicePqCommitment> {
    let mut commitments = BTreeMap::new();
    DEVICE_PQ_KEYS.with_borrow(|t| {
        for (device_id, device) in &account.devices {
            if device.revoked_at.is_some() {
                continue;
            }
            if let Some(repr) = t.load(&device_pq_key(&account.account_id, device_id)) {
                let entry = repr.into_entry(*device_id);
                commitments.insert(
                    *device_id,
                    DevicePqCommitment {
                        kem_suite: entry.kem_suite,
                        kem_digest: entry.kem_digest,
                        sig_suite: entry.sig_suite,
                        sig_digest: entry.sig_digest,
                    },
                );
            }
        }
    });
    commitments
}

pub(crate) fn command_uses_pq(command: &AccountCommand) -> bool {
    matches!(
        command,
        AccountCommand::AddDevice { .. }
            | AccountCommand::AddSuccessor { .. }
            | AccountCommand::RevokeDevice { .. }
            | AccountCommand::SetDeviceCapabilities { .. }
            | AccountCommand::SetRecoveryPolicy { .. }
            | AccountCommand::CommitRoot { .. }
            | AccountCommand::SetDevicePqKey { .. }
            | AccountCommand::SetDevicePqSigningKey { .. }
            | AccountCommand::SetPqRecoveryPolicy { .. }
            | AccountCommand::ResetContentRoot { .. }
    )
}

pub(crate) fn load_context_for_command(
    account: &AccountState,
    command: &AccountCommand,
    store_pq_blobs: bool,
) -> PqContext {
    let Some(state) = load_state(&account.account_id) else {
        return PqContext::default();
    };
    if let Some(commitments) = state.commitments.clone() {
        let mut device_keys = BTreeMap::new();
        // When raw blobs remain enabled, load only the single target device row
        // so rotating KEM keeps `sig_pub` and updating signing keeps `kem_pub`.
        if store_pq_blobs
            && let AccountCommand::SetDevicePqKey { device_id, .. }
            | AccountCommand::SetDevicePqSigningKey { device_id, .. } = command
            && commitments.contains_key(device_id)
            && let Some(entry) = load_device_pq_key(&account.account_id, device_id)
        {
            device_keys.insert(*device_id, entry);
        }
        return PqContext {
            state: Some(state),
            device_keys,
            commitments,
            removed_devices: Vec::new(),
            cleared_all: false,
        };
    }
    load_context_with_state(account, state)
}

pub(crate) fn load_context(account: &AccountState) -> PqContext {
    let Some(state) = load_state(&account.account_id) else {
        return PqContext::default();
    };
    load_context_with_state(account, state)
}

fn load_context_with_state(account: &AccountState, state: AccountPqState) -> PqContext {
    let mut device_keys = BTreeMap::new();
    DEVICE_PQ_KEYS.with_borrow(|t| {
        for (device_id, device) in &account.devices {
            if device.revoked_at.is_some() {
                continue;
            }
            if let Some(repr) = t.load(&device_pq_key(&account.account_id, device_id)) {
                device_keys.insert(*device_id, repr.into_entry(*device_id));
            }
        }
    });
    let commitments = state.commitments.clone().unwrap_or_else(|| {
        device_keys
            .iter()
            .map(|(id, entry)| (*id, commitment_from_entry(entry)))
            .collect()
    });
    PqContext {
        state: Some(state),
        device_keys,
        commitments,
        removed_devices: Vec::new(),
        cleared_all: false,
    }
}

/// Keep cached commitment digests and inline commitments on `AccountPqState` in
/// sync with active devices and `content_recovery` so reads avoid scanning `DEVICE_PQ_KEYS`.
pub(crate) fn sync_cached_digests(account: &AccountState, ctx: &mut PqContext) {
    if ctx.state.is_none() {
        return;
    }
    let active = ctx.active_commitments(account);
    let root = pq_keys_root(&active);
    if let Some(state) = ctx.state.as_mut() {
        state.pq_keys_root = Some(root);
        state.offline_recovery_digest = state.compute_offline_recovery_digest();
        state.commitments = Some(active);
    }
}

#[cfg(test)]
pub(crate) fn persist_context(
    account: &AccountState,
    before: &PqContext,
    after: &mut PqContext,
) -> bool {
    persist_context_with_blobs(account, before, after, true)
}

/// Persist changed PQ state and (when `store_pq_blobs` is true) changed raw
/// `DEVICE_PQ_KEYS` rows. When `store_pq_blobs` is false, raw blobs are never
/// written and any rotated/revoked/cleared device's stale blob is removed.
pub(crate) fn persist_context_with_blobs(
    account: &AccountState,
    before: &PqContext,
    after: &mut PqContext,
    store_pq_blobs: bool,
) -> bool {
    sync_cached_digests(account, after);
    let account_id = &account.account_id;
    let mut changed = false;
    match &after.state {
        Some(state) => {
            if before.state.as_ref() != Some(state) {
                PQ_ACCOUNTS.with_borrow_mut(|t| t.put(account_id.as_slice(), state));
                changed = true;
            }
        }
        None => {
            if before.state.is_some() {
                PQ_ACCOUNTS.with_borrow_mut(|t| t.delete(account_id.as_slice()));
                changed = true;
            }
        }
    }
    DEVICE_PQ_KEYS.with_borrow_mut(|t| {
        if after.cleared_all {
            for device_id in before.commitments.keys().chain(before.device_keys.keys()) {
                let key = device_pq_key(account_id, device_id);
                if t.contains(&key) {
                    t.delete(&key);
                    changed = true;
                }
            }
        }
        for device_id in &after.removed_devices {
            let key = device_pq_key(account_id, device_id);
            if t.contains(&key) {
                t.delete(&key);
                changed = true;
            }
        }
        for device_id in before.device_keys.keys() {
            if !after.device_keys.contains_key(device_id)
                && !after.removed_devices.contains(device_id)
            {
                t.delete(&device_pq_key(account_id, device_id));
                changed = true;
            }
        }
        for (device_id, entry) in &after.device_keys {
            if before.device_keys.get(device_id) != Some(entry) {
                let key = device_pq_key(account_id, device_id);
                if store_pq_blobs {
                    t.put(&key, &DevicePqKeyEntryRepr::for_store(entry));
                    changed = true;
                } else if t.contains(&key) {
                    t.delete(&key);
                    changed = true;
                }
            }
        }
        if !store_pq_blobs {
            for (device_id, c) in &after.commitments {
                if before.commitments.get(device_id) != Some(c) {
                    let key = device_pq_key(account_id, device_id);
                    if t.contains(&key) {
                        t.delete(&key);
                        changed = true;
                    }
                }
            }
        }
    });
    changed
}

/// Bounded maintenance cleanup that backfills inline `AccountPqState.commitments`
/// for legacy pre-schema-22 rows before deleting up to 64 raw `DEVICE_PQ_KEYS` blobs.
/// Callers must enforce admin authority and `!cfg.store_pq_blobs`.
pub(crate) fn prune_device_pq_blobs(after: Vec<u8>) -> Option<Vec<u8>> {
    use std::ops::Bound::{Excluded, Unbounded};
    let keys: Vec<Vec<u8>> = DEVICE_PQ_KEYS.with_borrow(|t| {
        t.keys_range((Excluded(after), Unbounded))
            .take(64)
            .collect()
    });
    let mut cursor = None;
    let mut backfilled: Option<AccountId> = None;
    for key in keys {
        if cursor.is_some() && crate::store::prune_budget_exceeded() {
            break;
        }
        if key.len() >= 12
            && let Ok(raw) = <[u8; 12]>::try_from(&key[..12])
        {
            let account_id = AccountId(raw);
            if backfilled != Some(account_id) {
                if let (Ok(account), Some(mut state)) =
                    (crate::store::load(&account_id), load_state(&account_id))
                    && (state.commitments.is_none() || state.pq_keys_root.is_none())
                {
                    let active = state
                        .commitments
                        .clone()
                        .unwrap_or_else(|| scan_active_commitments(&account));
                    state.pq_keys_root = Some(pq_keys_root(&active));
                    state.offline_recovery_digest = state.compute_offline_recovery_digest();
                    state.commitments = Some(active);
                    PQ_ACCOUNTS.with_borrow_mut(|t| t.put(account_id.as_slice(), &state));
                }
                backfilled = Some(account_id);
            }
        }
        DEVICE_PQ_KEYS.with_borrow_mut(|t| t.delete(&key));
        cursor = Some(key);
    }
    cursor
}

pub(crate) fn build_snapshot(
    account: &AccountState,
    pq: &AccountPqState,
    commitments: &BTreeMap<Hash, DevicePqCommitment>,
) -> PqSnapshot {
    build_snapshot_with_root(account, pq, pq_keys_root(commitments))
}

pub(crate) fn build_snapshot_with_root(
    account: &AccountState,
    pq: &AccountPqState,
    keys_root: Hash,
) -> PqSnapshot {
    PqSnapshot {
        schema: PQ_SNAPSHOT_SCHEMA,
        account_id: account.account_id,
        home_user: account.home_user,
        security_epoch: account.security_epoch,
        content_root_generation: account.current_root.as_ref().map_or(0, |r| r.generation),
        pq_keys_root: keys_root,
        pq_lock: pq.pq_lock,
        pq_root_strict: pq.pq_root_strict,
        pq_since_generation: pq.pq_since_generation,
        offline_recovery_digest: pq.offline_recovery_digest(),
        content_root_reset_generation: pq.content_root_reset_generation,
    }
}

pub(crate) fn snapshot_for_stored(account: &AccountState) -> Option<PqSnapshot> {
    let pq = load_state(&account.account_id)?;
    let keys_root = match pq.pq_keys_root {
        Some(root) => root,
        None => match &pq.commitments {
            Some(commitments) => pq_keys_root(commitments),
            None => pq_keys_root(&scan_active_commitments(account)),
        },
    };
    Some(build_snapshot_with_root(account, &pq, keys_root))
}

/// Active PQ snapshot and commitments without raw public-key blobs.
/// Uses inline `AccountPqState.commitments` when populated (zero `DEVICE_PQ_KEYS` reads).
pub(crate) fn commitments_bundle(account: &AccountState) -> DevicePqKeysBundle {
    let Some(pq) = load_state(&account.account_id) else {
        return DevicePqKeysBundle {
            snapshot: None,
            commitments: BTreeMap::new(),
            keys: Vec::new(),
        };
    };
    let commitments = pq
        .commitments
        .clone()
        .unwrap_or_else(|| scan_active_commitments(account));
    let keys_root = pq
        .pq_keys_root
        .unwrap_or_else(|| pq_keys_root(&commitments));
    let snapshot = Some(build_snapshot_with_root(account, &pq, keys_root));
    DevicePqKeysBundle {
        snapshot,
        commitments,
        keys: Vec::new(),
    }
}

pub(crate) fn keys_bundle(account: &AccountState, device_ids: &[Hash]) -> DevicePqKeysBundle {
    if !device_ids.is_empty() {
        let Some(pq) = load_state(&account.account_id) else {
            return DevicePqKeysBundle {
                snapshot: None,
                commitments: BTreeMap::new(),
                keys: Vec::new(),
            };
        };
        if let Some(commitments) = pq.commitments.clone() {
            let keys_root = pq
                .pq_keys_root
                .unwrap_or_else(|| pq_keys_root(&commitments));
            let snapshot = Some(build_snapshot_with_root(account, &pq, keys_root));
            let mut seen = Vec::with_capacity(device_ids.len().min(MAX_DEVICES));
            let mut keys = Vec::with_capacity(device_ids.len().min(MAX_DEVICES));
            for id in device_ids.iter().take(MAX_DEVICES) {
                if seen.contains(id) {
                    continue;
                }
                seen.push(*id);
                if commitments.contains_key(id)
                    && account
                        .devices
                        .get(id)
                        .is_some_and(|d| d.revoked_at.is_none())
                    && let Some(entry) = load_device_pq_key(&account.account_id, id)
                {
                    keys.push(entry);
                }
            }
            return DevicePqKeysBundle {
                snapshot,
                commitments,
                keys,
            };
        }
    }
    let ctx = load_context(account);
    let commitments = ctx.active_commitments(account);
    let snapshot = ctx
        .state
        .as_ref()
        .map(|pq| build_snapshot(account, pq, &commitments));
    let keys = if device_ids.is_empty() {
        account
            .devices
            .iter()
            .filter(|(_, d)| d.revoked_at.is_none())
            .filter_map(|(id, _)| ctx.device_keys.get(id).cloned())
            .collect()
    } else {
        let mut seen = Vec::with_capacity(device_ids.len().min(MAX_DEVICES));
        let mut out = Vec::with_capacity(device_ids.len().min(MAX_DEVICES));
        for id in device_ids.iter().take(MAX_DEVICES) {
            if seen.contains(id) {
                continue;
            }
            seen.push(*id);
            if account
                .devices
                .get(id)
                .is_some_and(|d| d.revoked_at.is_none())
                && let Some(entry) = ctx.device_keys.get(id)
            {
                out.push(entry.clone());
            }
        }
        out
    };
    DevicePqKeysBundle {
        snapshot,
        commitments,
        keys,
    }
}

pub(crate) fn account_info(account: &AccountState) -> AccountPqInfo {
    let ctx = load_context(account);
    let pq = ctx.effective(account);
    let offline_recovery_digest = pq.offline_recovery_digest();
    let device_keys = account
        .devices
        .iter()
        .filter(|(_, d)| d.revoked_at.is_none())
        .filter_map(|(id, _)| ctx.device_keys.get(id).cloned())
        .collect();
    AccountPqInfo {
        account_id: account.account_id,
        home_user: account.home_user,
        takeover_enabled: account.recovery_enabled.unwrap_or(true),
        recovery_delay_ms: account.recovery_delay_ms,
        content_recovery: pq.content_recovery,
        pq_lock: pq.pq_lock,
        pq_root_strict: pq.pq_root_strict,
        pq_since_generation: pq.pq_since_generation,
        offline_recovery_digest,
        content_root_reset_generation: pq.content_root_reset_generation,
        post_recovery_reset_generation: pq.post_recovery_reset_generation,
        device_keys,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{account, recovery};
    use candid::Principal;
    use dmsg_protocol::*;
    use dmsg_runtime::storage::{compact_bytes, compact_from_bytes};
    use dmsg_types::billing::PlanId;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_bytes::ByteBuf;

    fn p(n: u8) -> Principal {
        Principal::from_slice(&[n, 1])
    }

    fn sign(key: &SigningKey, msg: &[u8]) -> Ed25519Signature {
        key.sign(msg).to_bytes().into()
    }

    fn synthetic_xwing_pub(seed: u8) -> Vec<u8> {
        // Every 12-bit coefficient in [0..1152] is < 3329; X25519 tail nonzero.
        let mut pub_key = vec![0u8; XWING_PUBLIC_LEN];
        for chunk in pub_key[..1152].as_chunks_mut::<3>().0 {
            chunk[0] = seed;
            chunk[1] = 0x01;
            chunk[2] = seed.wrapping_add(1) & 0x0f;
        }
        pub_key[1152..1184].fill(seed.wrapping_add(7));
        pub_key[1184..1216].fill(seed.max(1));
        pub_key
    }

    fn device_input(
        id: u8,
        key: &SigningKey,
        role: ControllerRole,
        caps: Vec<Capability>,
    ) -> DeviceInput {
        DeviceInput {
            device_id: Hash::new([id; 32]),
            signing_pub: Hash::new(key.verifying_key().to_bytes()),
            hpke_pub: Hash::new([id.wrapping_add(100); 32]),
            role,
            capabilities: caps,
        }
    }

    fn create_account_state(admin_key: &SigningKey) -> AccountState {
        let device = device_input(
            1,
            admin_key,
            ControllerRole::Administrator,
            vec![
                Capability::ContentSign,
                Capability::VaultUnlock,
                Capability::RootManage,
                Capability::FormalApprove,
            ],
        );
        let op_id = Hash::new([9; 32]);
        let expires_at = 1_000 + 60_000;
        let proof = sign(
            admin_key,
            digest(
                "dmsg/create-account/v1",
                &(p(2), p(1), &device, op_id, expires_at),
            )
            .as_slice(),
        );
        let input = CreateAccount {
            device,
            op_id,
            expires_at,
            proof,
            admission: None,
            root_op_id: None,
        };
        account::create(p(2), p(3), AccountId([1; 12]), p(1), &input, 1_000).unwrap()
    }

    struct Actor<'a> {
        caller: Principal,
        device_id: Hash,
        key: &'a SigningKey,
    }

    fn mutate(
        s: &mut AccountState,
        pq: &mut PqContext,
        actor: &Actor<'_>,
        command: AccountCommand,
        req_id: u8,
        now: u64,
    ) -> Result<OperationReceipt> {
        let seq = s.devices[&actor.device_id].next_sequence;
        let mut approval = Approval {
            device_id: actor.device_id,
            security_epoch: s.security_epoch,
            sequence: seq,
            request_id: Hash::new([req_id; 32]),
            expires_at: now + 60_000,
            signature: [0; 64].into(),
            hardware: None,
        };
        let payload = (&s.account_version, &command);
        let msg = approval_message(
            s.home_user,
            &s.account_id,
            "dmsg/account/v2",
            &payload,
            &approval,
        );
        approval.signature = sign(actor.key, msg.as_slice());
        let mutation = AccountMutation {
            account_id: s.account_id,
            expected_version: s.account_version,
            command,
            approval,
        };
        account::apply_with_pq(s, pq, actor.caller, &mutation, now, p(7), &PlanId::Pro)
    }

    fn reserve_and_commit_v4(
        s: &mut AccountState,
        pq: &mut PqContext,
        actor: &Actor<'_>,
        req_base: u8,
        now: u64,
        reset: bool,
    ) -> Result<u64> {
        let expected_gen = s.current_root.as_ref().map_or(0, |r| r.generation);
        let slot_op = Hash::new([req_base; 32]);
        mutate(
            s,
            pq,
            actor,
            AccountCommand::ReserveRoot {
                expected_generation: expected_gen,
                op_id: slot_op,
            },
            req_base,
            now,
        )?;
        let generation = s.root_slot.as_ref().unwrap().generation;
        let eff = pq.effective(s);
        let has_vetkd = matches!(eff.content_recovery, ContentRecoveryMode::VetKdClassic);
        let entries: Vec<(Hash, String, Hash)> = s
            .root_recipients()
            .into_iter()
            .map(|id| {
                if let Some(entry) = pq.device_keys.get(&id) {
                    (id, entry.kem_suite.clone(), entry.kem_digest)
                } else {
                    (
                        id,
                        CLASSIC_HPKE_SUITE.to_string(),
                        sha256(s.devices[&id].input.hpke_pub.as_slice()),
                    )
                }
            })
            .collect();
        let refs: Vec<(Hash, &str, Hash)> = entries
            .iter()
            .map(|(id, suite, digest)| (*id, suite.as_str(), *digest))
            .collect();
        let recipients_digest =
            root_recipients_digest_v3(&refs, generation, has_vetkd, eff.offline_recovery_digest());
        let body_digest = Hash::new([req_base.wrapping_add(10); 32]);
        let root = ContentRootRef {
            generation,
            suite: ROOT_SUITE_V4.into(),
            recovery_enabled: Some(has_vetkd),
            bundle_digest: root_bundle_digest(recipients_digest, body_digest),
            recipients_digest,
            body_digest,
        };
        let cmd = if reset {
            AccountCommand::ResetContentRoot {
                expected_generation: expected_gen,
                op_id: slot_op,
                root,
            }
        } else {
            AccountCommand::CommitRoot {
                expected_generation: expected_gen,
                op_id: slot_op,
                root,
            }
        };
        mutate(s, pq, actor, cmd, req_base + 1, now + 1)?;
        Ok(generation)
    }

    #[test]
    fn strict_v4_auto_enables_and_downgrade_resets_pq_since_generation() {
        let admin_key = SigningKey::from_bytes(&[1; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let mut pq = PqContext::default();

        // Register X-Wing key; SecuritySnapshot stays schema 5 & DeviceInput stays unchanged!
        let before_input = s.devices[&admin_id].input.clone();
        let pk = synthetic_xwing_pub(11);
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(pk.clone()),
            },
            10,
            2_000,
        )
        .unwrap();
        let sec_snap = s.snapshot("https://dmsg.test/u/");
        assert_eq!(sec_snap.schema, 5);
        assert_eq!(s.devices[&admin_id].input, before_input);
        assert_eq!(sec_snap.devices_root, digest("dmsg/devices/v1", &s.devices));
        let pq_snap = pq.snapshot(&s).unwrap();
        match_pq_snapshot(&sec_snap, &pq_snap).unwrap();
        assert!(!pq_snap.pq_root_strict);
        assert_eq!(pq_snap.pq_since_generation, None);

        // Commit v4 root on default recovery-disabled account -> automatically strict PQ!
        let g1 = reserve_and_commit_v4(&mut s, &mut pq, &admin, 20, 3_000, false).unwrap();
        assert_eq!(g1, 1);
        let pq_snap = pq.snapshot(&s).unwrap();
        assert!(pq_snap.pq_root_strict);
        assert_eq!(pq_snap.pq_since_generation, Some(1));

        // Lock the account with pq_lock = true.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: false,
                delay_ms: 3 * DAY,
                content_recovery: ContentRecoveryMode::None,
                pq_lock: true,
            },
            30,
            4_000,
        )
        .unwrap();
        assert!(pq.snapshot(&s).unwrap().pq_lock);

        // While locked: legacy SetRecoveryPolicy { enabled: true } MUST fail!
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetRecoveryPolicy {
                    enabled: true,
                    delay_ms: 3 * DAY,
                },
                31,
                5_000,
            ),
            Err(Error::Forbidden)
        );

        // While locked: committing a classical v3 root MUST fail!
        let slot_op = Hash::new([32; 32]);
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::ReserveRoot {
                expected_generation: 1,
                op_id: slot_op,
            },
            32,
            5_500,
        )
        .unwrap();
        let v3_recip = root_recipients_digest_v2(&s.root_recipients(), 2, false);
        let v3_body = Hash::new([33; 32]);
        let v3_root = ContentRootRef {
            generation: 2,
            suite: "dmsg-root-v3".into(),
            recovery_enabled: Some(false),
            bundle_digest: root_bundle_digest(v3_recip, v3_body),
            recipients_digest: v3_recip,
            body_digest: v3_body,
        };
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::CommitRoot {
                    expected_generation: 1,
                    op_id: slot_op,
                    root: v3_root.clone(),
                },
                33,
                5_600,
            ),
            Err(Error::Forbidden)
        );

        // Unlock pq_lock and downgrade by committing classical v3 -> pq_since_generation resets to None!
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: false,
                delay_ms: 3 * DAY,
                content_recovery: ContentRecoveryMode::None,
                pq_lock: false,
            },
            34,
            6_000,
        )
        .unwrap();
        let slot_op2 = Hash::new([35; 32]);
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::ReserveRoot {
                expected_generation: 1,
                op_id: slot_op2,
            },
            35,
            6_100,
        )
        .unwrap();
        let g3 = s.root_slot.as_ref().unwrap().generation;
        let v3_recip2 = root_recipients_digest_v2(&s.root_recipients(), g3, false);
        let v3_root2 = ContentRootRef {
            generation: g3,
            suite: "dmsg-root-v3".into(),
            recovery_enabled: Some(false),
            bundle_digest: root_bundle_digest(v3_recip2, v3_body),
            recipients_digest: v3_recip2,
            body_digest: v3_body,
        };
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::CommitRoot {
                expected_generation: 1,
                op_id: slot_op2,
                root: v3_root2,
            },
            36,
            6_200,
        )
        .unwrap();
        let downgraded = pq.snapshot(&s).unwrap();
        assert!(!downgraded.pq_root_strict);
        assert_eq!(downgraded.pq_since_generation, None);
    }

    #[test]
    fn offline_pq_kit_delayed_takeover_and_reset_content_root_flow() {
        let admin_key = SigningKey::from_bytes(&[2; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let mut pq = PqContext::default();

        // Register PQ key & commit initial v4 root.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(21)),
            },
            40,
            2_000,
        )
        .unwrap();
        reserve_and_commit_v4(&mut s, &mut pq, &admin, 41, 3_000, false).unwrap();

        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: true,
                delay_ms: 3 * DAY,
                content_recovery: ContentRecoveryMode::None,
                pq_lock: false,
            },
            35,
            3_100,
        )
        .unwrap();
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetRecoveryPolicy {
                    enabled: true,
                    delay_ms: 4 * DAY,
                },
                36,
                3_200
            ),
            Err(Error::Forbidden)
        );

        // Configure OfflinePqKit + takeover_enabled + pq_lock.
        let kit_id = serde_bytes::ByteArray::new([0x55; 16]);
        let rk_pub = synthetic_xwing_pub(99);
        let expected_kit_digest = pq_recovery_kit_digest(kit_id.as_ref(), XWING_SUITE, &rk_pub);
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: true,
                delay_ms: DAY,
                content_recovery: ContentRecoveryMode::OfflinePqKit {
                    kit_id,
                    suite: XWING_SUITE.into(),
                    rk_pub: ByteBuf::from(rk_pub),
                },
                pq_lock: true,
            },
            43,
            4_000,
        )
        .unwrap();
        assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);
        assert_eq!(
            pq.snapshot(&s).unwrap().offline_recovery_digest,
            Some(expected_kit_digest)
        );

        // Before committing a root containing the offline kit envelope, begin_recovery must require rekey.
        let new_key = SigningKey::from_bytes(&[3; 32]);
        let new_device = device_input(
            2,
            &new_key,
            ControllerRole::Administrator,
            vec![
                Capability::ContentSign,
                Capability::VaultUnlock,
                Capability::RootManage,
            ],
        );
        let rec_req = RecoveryRequest {
            op_id: Hash::new([50; 32]),
            new_auth: p(1),
            device: new_device.clone(),
            expires_at: 5_000 + 3 * DAY,
        };
        let rec_proof = sign(
            &new_key,
            recovery_device_message(s.home_user, &s.account_id, &rec_req).as_slice(),
        );
        assert_eq!(
            recovery::begin_recovery_with_pq(
                &mut s,
                &pq,
                p(1),
                &rec_req,
                rec_proof.as_slice(),
                5_000
            ),
            Err(Error::RekeyRequired)
        );

        // Commit v4 root carrying the OfflinePqKit envelope -> recovery is now active & strict!
        let g2 = reserve_and_commit_v4(&mut s, &mut pq, &admin, 44, 5_100, false).unwrap();
        assert_eq!(g2, 2);
        assert!(pq.snapshot(&s).unwrap().pq_root_strict);

        // Delayed takeover completes after waiting period -> old device PQ keys cleared, reset unlocked.
        recovery::begin_recovery_with_pq(&mut s, &pq, p(1), &rec_req, rec_proof.as_slice(), 6_000)
            .unwrap();
        recovery::complete_recovery_with_pq(&mut s, &mut pq, p(1), rec_req.op_id, 6_000 + DAY)
            .unwrap();
        assert!(pq.device_keys.is_empty());
        assert_eq!(s.completed_recovery.as_ref().unwrap().root_generation, None);
        assert_eq!(
            pq.state.as_ref().unwrap().post_recovery_reset_generation,
            Some(2)
        );

        // New device registers its X-Wing key (allowed even while pq_lock == true).
        let new_id = new_device.device_id;
        let recovered = Actor {
            caller: p(1),
            device_id: new_id,
            key: &new_key,
        };
        mutate(
            &mut s,
            &mut pq,
            &recovered,
            AccountCommand::SetDevicePqKey {
                device_id: new_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(77)),
            },
            51,
            6_000 + DAY + 10,
        )
        .unwrap();

        // Suppose user lost paper card -> explicitly executes ResetContentRoot!
        let g3 =
            reserve_and_commit_v4(&mut s, &mut pq, &recovered, 52, 6_000 + DAY + 20, true).unwrap();
        assert_eq!(g3, 3);
        let snap = pq.snapshot(&s).unwrap();
        assert!(snap.pq_root_strict);
        assert_eq!(snap.pq_since_generation, Some(3));
        assert_eq!(snap.content_root_reset_generation, Some(3));
        assert_eq!(
            pq.state.as_ref().unwrap().post_recovery_reset_generation,
            None
        );
        assert_eq!(s.vault_write_state, VaultWriteState::Ready);

        // StableCodec round-trip for AccountPqState and DevicePqKeyEntry.
        let stored_state = pq.state.as_ref().unwrap();
        assert_eq!(
            compact_from_bytes::<AccountPqState>(&compact_bytes(stored_state)),
            *stored_state
        );
        let stored_key = StoredDevicePqKey(pq.device_keys.get(&new_id).unwrap().clone());
        assert_eq!(
            compact_from_bytes::<StoredDevicePqKey>(&compact_bytes(&stored_key)),
            stored_key
        );
    }

    #[test]
    fn pq_signing_key_registration_hybrid_attestation_and_anti_stripping() {
        let admin_key = SigningKey::from_bytes(&[5; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let mut pq = PqContext::default();

        let pq_signer = cose2::ml_dsa::MlDsaSigner::from_seed(
            cose2::iana::AlgorithmML_DSA_65,
            &[0x5a; 32],
            None,
        )
        .unwrap();
        let pq_sig_pub = pq_signer.public_key();
        let pop_msg = pq_signing_key_message(
            s.home_user,
            &s.account_id,
            admin_id,
            MLDSA65_SUITE,
            &pq_sig_pub,
        );
        let pop = pq_signer.sign_deterministic(pop_msg.as_slice()).unwrap();

        // Registering PQ signing key before KEM key is rejected.
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetDevicePqSigningKey {
                    device_id: admin_id,
                    suite: MLDSA65_SUITE.into(),
                    public_key: ByteBuf::from(pq_sig_pub.clone()),
                    proof: ByteBuf::from(pop.clone()),
                },
                60,
                2_000,
            ),
            Err(Error::Forbidden)
        );

        // Register X-Wing KEM key first, then reject bad PoP, then accept valid ML-DSA-65 PoP.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(33)),
            },
            61,
            2_100,
        )
        .unwrap();

        let mut bad_pop = pop.clone();
        bad_pop[0] ^= 0xff;
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetDevicePqSigningKey {
                    device_id: admin_id,
                    suite: MLDSA65_SUITE.into(),
                    public_key: ByteBuf::from(pq_sig_pub.clone()),
                    proof: ByteBuf::from(bad_pop),
                },
                62,
                2_200,
            ),
            Err(Error::IntegrityFailed)
        );

        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqSigningKey {
                device_id: admin_id,
                suite: MLDSA65_SUITE.into(),
                public_key: ByteBuf::from(pq_sig_pub.clone()),
                proof: ByteBuf::from(pop),
            },
            63,
            2_300,
        )
        .unwrap();

        let commitments = pq.active_commitments(&s);
        let c = commitments.get(&admin_id).unwrap();
        assert_eq!(c.sig_suite.as_deref(), Some(MLDSA65_SUITE));
        assert_eq!(
            c.sig_digest,
            Some(pq_sig_key_digest(MLDSA65_SUITE, &pq_sig_pub))
        );

        // Rotating KEM key preserves the registered ML-DSA-65 signing key.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(34)),
            },
            64,
            2_400,
        )
        .unwrap();
        assert_eq!(
            pq.device_keys[&admin_id]
                .sig_pub
                .as_ref()
                .map(|b| b.as_slice()),
            Some(pq_sig_pub.as_slice())
        );

        // Build a formal document statement and verify anti-stripping + hybrid attestation + schema 3 receipt.
        #[allow(deprecated)]
        let init = UserInit {
            environment: Environment::Local,
            issuer_namespace: "https://dmsg.test/u/".into(),
            home_cose: p(3),
            handle_canister: p(4),
            payment_canister: Principal::anonymous(),
            commerce_canister: p(6),
            membership_canister: p(7),
            max_accounts: 100,
            daily_new_accounts: 100,
            principal_origin: "https://id.dmsg.test".into(),
            directory_canister: p(8),
            governance: p(9),
            admission_key: None,
        };
        let stmt = Statement {
            issuer: account_issuer(&init.issuer_namespace, &s.account_id),
            subject: Some("release/v3".into()),
            issued_at: Some(1_800_000_000),
            content: StatementContent::Text("hybrid certified statement".into()),
        };
        let origin = "https://dmsg.test";
        let now = 2_500;
        let seq = s.devices[&admin_id].next_sequence;
        let req_id = execution_request_id(&s.account_id, s.security_epoch, admin_id, seq);

        // Anti-stripping: classical-only request from a device with registered PQ signing key MUST fail.
        let classic_prep =
            prepare_attestation(&stmt, &s.devices[&admin_id].input.signing_pub).unwrap();
        let classic_sig = sign(&admin_key, &classic_prep.to_be_signed);
        let mut classic_approval = Approval {
            device_id: admin_id,
            security_epoch: s.security_epoch,
            sequence: seq,
            request_id: req_id,
            expires_at: now + MINUTE,
            signature: Default::default(),
            hardware: None,
        };
        classic_approval.signature = sign(
            &admin_key,
            approval_message(
                s.home_user,
                &s.account_id,
                ATTEST_APPROVAL_DOMAIN,
                &attest_approval_command(&stmt, origin, &classic_sig),
                &classic_approval,
            )
            .as_slice(),
        );
        let classic_fp = digest(
            "dmsg/attest-request/v1",
            &(
                &s.account_id,
                &stmt,
                origin,
                &classic_sig,
                &classic_approval,
            ),
        );
        assert_eq!(
            crate::execution::check_attestation(
                &s,
                p(1),
                &s.account_id,
                &stmt,
                origin,
                &classic_sig,
                None,
                Some(&pq_sig_pub),
                &classic_approval,
                classic_fp,
                now,
                &init,
            )
            .err(),
            Some(Error::Forbidden)
        );

        // Hybrid request succeeds and produces schema 3 ExecutionReceipt.
        let hybrid_prep =
            prepare_hybrid_attestation(&stmt, &s.devices[&admin_id].input.signing_pub, &pq_sig_pub)
                .unwrap();
        let ed_sig = sign(&admin_key, &hybrid_prep.classical_to_be_signed);
        let pq_sig = pq_signer
            .sign_deterministic(&hybrid_prep.pq_to_be_signed)
            .unwrap();
        let mut hybrid_approval = Approval {
            device_id: admin_id,
            security_epoch: s.security_epoch,
            sequence: seq,
            request_id: req_id,
            expires_at: now + MINUTE,
            signature: Default::default(),
            hardware: None,
        };
        hybrid_approval.signature = sign(
            &admin_key,
            approval_message(
                s.home_user,
                &s.account_id,
                ATTEST_APPROVAL_DOMAIN_V2,
                &attest_approval_command_v2(&stmt, origin, &ed_sig, &pq_sig),
                &hybrid_approval,
            )
            .as_slice(),
        );
        let hybrid_fp = digest(
            "dmsg/attest-request/v2",
            &(
                &s.account_id,
                &stmt,
                origin,
                &ed_sig,
                serde_bytes::Bytes::new(&pq_sig),
                &hybrid_approval,
            ),
        );
        let checked = crate::execution::check_attestation(
            &s,
            p(1),
            &s.account_id,
            &stmt,
            origin,
            &ed_sig,
            Some(&pq_sig),
            Some(&pq_sig_pub),
            &hybrid_approval,
            hybrid_fp,
            now,
            &init,
        )
        .unwrap();
        let execution = crate::execution::commit_attestation(
            &mut s,
            &hybrid_approval,
            origin.into(),
            &ed_sig,
            Some(&pq_sig),
            checked,
            hybrid_fp,
            now,
        )
        .unwrap();
        let receipt = crate::execution::receipt(&execution, &init.issuer_namespace).unwrap();
        assert_eq!(receipt.schema, 3);
        let crate::state::ExecutionRecord::Attestation(att) = &execution.record else {
            panic!()
        };
        match_execution_receipt(&att.artifact, &receipt).unwrap();

        // Compact stable round-trip for both StoredDevicePqKey (with sig_pub) and hybrid AuthorizedExecution.
        let stored_key = StoredDevicePqKey(pq.device_keys[&admin_id].clone());
        assert_eq!(
            compact_from_bytes::<StoredDevicePqKey>(&compact_bytes(&stored_key)),
            stored_key
        );
        assert_eq!(
            compact_from_bytes::<crate::state::AuthorizedExecution>(&compact_bytes(&execution)),
            execution
        );
    }

    #[test]
    fn takeover_without_vetkd_requires_pq_vault_devices() {
        let admin_key = SigningKey::from_bytes(&[12; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let mut pq = PqContext::default();
        let takeover_only = AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: true,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::None,
            pq_lock: false,
        };
        // An older vault device would wrap a vetKD envelope the home rejects.
        assert_eq!(
            mutate(&mut s, &mut pq, &admin, takeover_only.clone(), 10, 2_000),
            Err(Error::Forbidden)
        );
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(31)),
            },
            11,
            2_100,
        )
        .unwrap();
        mutate(&mut s, &mut pq, &admin, takeover_only, 12, 2_200).unwrap();

        // From now on a vault device joins only with its X-Wing key.
        let member_key = SigningKey::from_bytes(&[13; 32]);
        let member = device_input(
            2,
            &member_key,
            ControllerRole::Member,
            vec![Capability::ContentSign, Capability::VaultUnlock],
        );
        let add = |s: &AccountState, req: u8, key: Option<Vec<u8>>| {
            let proof = sign(
                &member_key,
                digest(
                    "dmsg/add-device/v1",
                    &(
                        s.home_user,
                        &s.account_id,
                        &member,
                        s.account_version,
                        Hash::new([req; 32]),
                    ),
                )
                .as_slice(),
            );
            AccountCommand::AddDevice {
                device: member.clone(),
                proof,
                pq_public_key: key.map(ByteBuf::from),
            }
        };
        let classic = add(&s, 13, None);
        assert_eq!(
            mutate(&mut s, &mut pq, &admin, classic, 13, 2_300),
            Err(Error::Forbidden)
        );
        let upgraded = add(&s, 14, Some(synthetic_xwing_pub(32)));
        mutate(&mut s, &mut pq, &admin, upgraded, 14, 2_400).unwrap();
        assert!(pq.device_keys.contains_key(&member.device_id));
    }

    #[test]
    fn certified_leaf_dispatches_on_key_length() {
        let admin_key = SigningKey::from_bytes(&[14; 32]);
        let mut s = create_account_state(&admin_key);
        // An ID whose leading timestamp bytes spell `pq/` is still an account leaf.
        s.account_id = AccountId(*b"pq/012345678");
        crate::store::save_account(&s);
        let namespace = "https://dmsg.test/u/";
        assert_eq!(
            crate::api::certified_leaf(namespace, s.account_id.as_slice()),
            Some(canonical(&s.snapshot(namespace)))
        );
        let pq_key = pq_leaf_key(&s.account_id);
        assert_eq!(crate::api::certified_leaf(namespace, &pq_key), None);
        let state = AccountPqState::default_for(&s);
        PQ_ACCOUNTS.with_borrow_mut(|t| t.put(s.account_id.as_slice(), &state));
        assert_eq!(
            crate::api::certified_leaf(namespace, &pq_key),
            snapshot_for_stored(&s).map(|pq| canonical(&pq))
        );
        assert_eq!(crate::api::certified_leaf(namespace, b"pq/short"), None);
    }

    #[test]
    fn smooth_rollout_first_enrollment_preserves_epoch_and_enforces_lock_guards() {
        let admin_key = SigningKey::from_bytes(&[9; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let mut pq = PqContext::default();
        let initial_epoch = s.security_epoch;
        let initial_version = s.account_version;

        // First-time KEM enrollment preserves security_epoch and VaultWriteState::Ready,
        // while still bumping account_version.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(41)),
            },
            100,
            2_000,
        )
        .unwrap();
        assert_eq!(s.security_epoch, initial_epoch);
        assert_eq!(s.account_version, initial_version + 1);
        assert_eq!(s.vault_write_state, VaultWriteState::Uninitialized);

        // First-time ML-DSA-65 signing key enrollment also preserves security_epoch.
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &[42; 32], None)
                .unwrap();
        let pq_sig_pub = pq_signer.public_key();
        let pop = pq_signer
            .sign_deterministic(
                pq_signing_key_message(
                    s.home_user,
                    &s.account_id,
                    admin_id,
                    MLDSA65_SUITE,
                    &pq_sig_pub,
                )
                .as_slice(),
            )
            .unwrap();
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqSigningKey {
                device_id: admin_id,
                suite: MLDSA65_SUITE.into(),
                public_key: ByteBuf::from(pq_sig_pub),
                proof: ByteBuf::from(pop),
            },
            101,
            2_100,
        )
        .unwrap();
        assert_eq!(s.security_epoch, initial_epoch);
        assert_eq!(s.account_version, initial_version + 2);

        // Commit a strict v4 root.
        let g1 = reserve_and_commit_v4(&mut s, &mut pq, &admin, 110, 2_200, false).unwrap();
        assert_eq!(g1, 1);

        // Add a non-VaultUnlock member device without a PQ key, then enable pq_lock.
        let member_key = SigningKey::from_bytes(&[10; 32]);
        let member_id = Hash::new([10; 32]);
        let member_input = DeviceInput {
            device_id: member_id,
            signing_pub: Hash::new(member_key.verifying_key().to_bytes()),
            hpke_pub: Hash::new([10; 32]),
            role: ControllerRole::Member,
            capabilities: vec![Capability::ContentSign],
        };
        let add_req_id = Hash::new([120; 32]);
        let member_proof = sign(
            &member_key,
            digest(
                "dmsg/add-device/v1",
                &(
                    s.home_user,
                    &s.account_id,
                    &member_input,
                    s.account_version,
                    add_req_id,
                ),
            )
            .as_slice(),
        );
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::AddDevice {
                pq_public_key: None,
                device: member_input,
                proof: member_proof,
            },
            120,
            2_300,
        )
        .unwrap();
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetPqRecoveryPolicy {
                takeover_enabled: true,
                delay_ms: 3 * DAY,
                content_recovery: ContentRecoveryMode::OfflinePqKit {
                    kit_id: serde_bytes::ByteArray::new([0x55; 16]),
                    suite: XWING_SUITE.into(),
                    rk_pub: ByteBuf::from(synthetic_xwing_pub(43)),
                },
                pq_lock: true,
            },
            121,
            2_400,
        )
        .unwrap();

        // Legacy SetRecoveryPolicy MUST NOT overwrite OfflinePqKit!
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetRecoveryPolicy {
                    enabled: false,
                    delay_ms: 3 * DAY,
                },
                122,
                2_500,
            ),
            Err(Error::Forbidden)
        );
        // SetRecoveryDelay still works safely on an OfflinePqKit account.
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetRecoveryDelay { delay_ms: 4 * DAY },
            123,
            2_600,
        )
        .unwrap();
        assert_eq!(s.recovery_delay_ms, 4 * DAY);

        // Under pq_lock == true, granting VaultUnlock to a device lacking a PQ key MUST fail.
        assert_eq!(
            mutate(
                &mut s,
                &mut pq,
                &admin,
                AccountCommand::SetDeviceCapabilities {
                    device_id: member_id,
                    capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
                },
                124,
                2_700,
            ),
            Err(Error::Forbidden)
        );

        // Recommit v4 root so vault_write_state is Ready before testing key rotation.
        let _g2 = reserve_and_commit_v4(&mut s, &mut pq, &admin, 130, 2_800, false).unwrap();
        assert_eq!(s.vault_write_state, VaultWriteState::Ready);

        // First-time PQ enrollment for the member device keeps security_epoch & Ready intact!
        let epoch_before_member_pq = s.security_epoch;
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: member_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(44)),
            },
            140,
            2_900,
        )
        .unwrap();
        assert_eq!(s.security_epoch, epoch_before_member_pq);
        assert_eq!(s.vault_write_state, VaultWriteState::Ready);

        // Now granting VaultUnlock to member succeeds under pq_lock == true!
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDeviceCapabilities {
                device_id: member_id,
                capabilities: vec![Capability::ContentSign, Capability::VaultUnlock],
            },
            141,
            3_000,
        )
        .unwrap();

        // Rotating an existing PQ KEM key MUST bump security_epoch and require rekey.
        let _g3 = reserve_and_commit_v4(&mut s, &mut pq, &admin, 150, 3_100, false).unwrap();
        let epoch_before_rotate = s.security_epoch;
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(45)),
            },
            160,
            3_200,
        )
        .unwrap();
        assert_eq!(s.security_epoch, epoch_before_rotate + 1);
        assert_eq!(s.vault_write_state, VaultWriteState::RekeyRequired);

        // Rotating an existing ML-DSA-65 signing key MUST bump security_epoch.
        let pq_signer2 =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &[46; 32], None)
                .unwrap();
        let pq_sig_pub2 = pq_signer2.public_key();
        let pop2 = pq_signer2
            .sign_deterministic(
                pq_signing_key_message(
                    s.home_user,
                    &s.account_id,
                    admin_id,
                    MLDSA65_SUITE,
                    &pq_sig_pub2,
                )
                .as_slice(),
            )
            .unwrap();
        let epoch_before_sig_rotate = s.security_epoch;
        mutate(
            &mut s,
            &mut pq,
            &admin,
            AccountCommand::SetDevicePqSigningKey {
                device_id: admin_id,
                suite: MLDSA65_SUITE.into(),
                public_key: ByteBuf::from(pq_sig_pub2),
                proof: ByteBuf::from(pop2),
            },
            161,
            3_300,
        )
        .unwrap();
        assert_eq!(s.security_epoch, epoch_before_sig_rotate + 1);
    }

    #[test]
    fn cached_pq_digests_match_legacy_fallback_and_deduplicate_keys_bundle() {
        let admin_key = SigningKey::from_bytes(&[71; 32]);
        let admin_id = Hash::new([1; 32]);
        let admin = Actor {
            caller: p(1),
            device_id: admin_id,
            key: &admin_key,
        };
        let mut s = create_account_state(&admin_key);
        let before = PqContext::default();
        let mut after = before.clone();

        // Missing KEM key fails before verifying ML-DSA proof of possession.
        assert_eq!(
            mutate(
                &mut s,
                &mut after,
                &admin,
                AccountCommand::SetDevicePqSigningKey {
                    device_id: admin_id,
                    suite: MLDSA65_SUITE.into(),
                    public_key: ByteBuf::from(vec![0u8; 32]),
                    proof: ByteBuf::from(vec![0u8; 32]),
                },
                1,
                2_000,
            ),
            Err(Error::Forbidden)
        );

        mutate(
            &mut s,
            &mut after,
            &admin,
            AccountCommand::SetDevicePqKey {
                device_id: admin_id,
                suite: XWING_SUITE.into(),
                public_key: ByteBuf::from(synthetic_xwing_pub(72)),
            },
            2,
            2_100,
        )
        .unwrap();
        assert!(persist_context(&s, &before, &mut after));
        let cached_state = load_state(&s.account_id).unwrap();
        assert!(cached_state.pq_keys_root.is_some());
        // No-op re-persist writes nothing.
        let same_before = after.clone();
        assert!(!persist_context(&s, &same_before, &mut after));

        let from_cache = snapshot_for_stored(&s).unwrap();
        assert_eq!(Some(from_cache.clone()), after.snapshot(&s));

        // Pre-schema-22 row without cached digests/commitments falls back cleanly to scanning DEVICE_PQ_KEYS.
        let mut legacy = cached_state.clone();
        legacy.pq_keys_root = None;
        legacy.offline_recovery_digest = None;
        legacy.commitments = None;
        PQ_ACCOUNTS.with_borrow_mut(|t| t.put(s.account_id.as_slice(), &legacy));
        assert_eq!(snapshot_for_stored(&s).unwrap(), from_cache);
        let legacy_commitments = commitments_bundle(&s);
        assert_eq!(legacy_commitments.snapshot, Some(from_cache.clone()));
        assert!(legacy_commitments.keys.is_empty());
        assert_eq!(legacy_commitments.commitments.len(), 1);

        // Restoring cached inline commitments skips DEVICE_PQ_KEYS on commitment-only commands and queries.
        PQ_ACCOUNTS.with_borrow_mut(|t| t.put(s.account_id.as_slice(), &cached_state));
        let fast_commitments = commitments_bundle(&s);
        assert_eq!(fast_commitments, legacy_commitments);
        let ro_cmd = AccountCommand::SetPqRecoveryPolicy {
            takeover_enabled: true,
            delay_ms: 3 * DAY,
            content_recovery: ContentRecoveryMode::None,
            pq_lock: true,
        };
        let ro_ctx = load_context_for_command(&s, &ro_cmd, true);
        assert!(ro_ctx.device_keys.is_empty());
        assert!(ro_ctx.has_device_key(&admin_id));
        let mut ro_after = ro_ctx.clone();
        mutate(&mut s, &mut ro_after, &admin, ro_cmd, 3, 2_200).unwrap();
        assert!(persist_context(&s, &ro_ctx, &mut ro_after));
        // Raw DEVICE_PQ_KEYS entry must survive a commitment-only persist untouched.
        assert_eq!(
            load_device_pq_key(&s.account_id, &admin_id)
                .unwrap()
                .device_id,
            admin_id
        );

        // keys_bundle deduplicates repeated device IDs and reads selectively from inline commitments.
        let bundle = keys_bundle(&s, &[admin_id, admin_id, Hash::new([99; 32])]);
        assert_eq!(bundle.keys.len(), 1);
        assert_eq!(bundle.keys[0].device_id, admin_id);
        assert_eq!(bundle.commitments, fast_commitments.commitments);

        // Pruning raw blobs backfills legacy commitments: None rows before deleting DEVICE_PQ_KEYS.
        crate::store::save_account(&s);
        let mut uncached = load_state(&s.account_id).unwrap();
        uncached.commitments = None;
        uncached.pq_keys_root = None;
        PQ_ACCOUNTS.with_borrow_mut(|t| t.put(s.account_id.as_slice(), &uncached));
        assert!(prune_device_pq_blobs(Vec::new()).is_some());
        assert!(load_device_pq_key(&s.account_id, &admin_id).is_none());
        let after_prune = commitments_bundle(&s);
        assert_eq!(after_prune.commitments, fast_commitments.commitments);
        assert!(after_prune.keys.is_empty());
        // Full keys_bundle(account, &[]) keeps exact certified commitments even with empty blobs.
        let empty_blobs = keys_bundle(&s, &[]);
        assert_eq!(empty_blobs.commitments, fast_commitments.commitments);
        assert!(empty_blobs.keys.is_empty());

        // Off-chain mode (store_pq_blobs = false) supports signing enrollment & KEM rotation with 0 blobs written.
        let pq_signer =
            cose2::ml_dsa::MlDsaSigner::from_seed(cose2::iana::AlgorithmML_DSA_65, &[88; 32], None)
                .unwrap();
        let sig_pub = pq_signer.public_key();
        let pop = pq_signer
            .sign_deterministic(
                pq_signing_key_message(s.home_user, &s.account_id, admin_id, MLDSA65_SUITE, &sig_pub)
                    .as_slice(),
            )
            .unwrap();
        let sig_cmd = AccountCommand::SetDevicePqSigningKey {
            device_id: admin_id,
            suite: MLDSA65_SUITE.into(),
            public_key: ByteBuf::from(sig_pub),
            proof: ByteBuf::from(pop),
        };
        let sig_before = load_context_for_command(&s, &sig_cmd, false);
        let mut sig_after = sig_before.clone();
        mutate(&mut s, &mut sig_after, &admin, sig_cmd, 4, 2_300).unwrap();
        assert!(persist_context_with_blobs(&s, &sig_before, &mut sig_after, false));
        assert!(load_device_pq_key(&s.account_id, &admin_id).is_none());
        assert!(
            device_pq_commitment(&s.account_id, &admin_id)
                .unwrap()
                .sig_digest
                .is_some()
        );
    }
}
