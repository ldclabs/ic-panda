//! Shared local LDK-sealed retry queue and dated receipt helpers.
//!
//! Centralizes early retry wakeup (`RetryCause::Unlock` / `RetryCause::Network`),
//! singleton backoff state wakeup, and aged idempotency receipt pruning across
//! channel outbox, email outbox/sent/mutation queues, and contact projections,
//! while isolating damaged local rows via [`Workspace::readable`].

use crate::retry::{Retry, RetryCause};
use crate::workspace::{Keys, Workspace, unreadable};
use dmsg_types::Result;
use serde::{Serialize, de::DeserializeOwned};

/// Scan all readable LDK-sealed records under `prefix`, invoke `wake` on each,
/// and persist only the records `wake` brought forward. Returns the count updated.
///
/// Damaged or unreadable rows are isolated via [`Workspace::readable`] so one
/// corrupt row never blocks the rest of the queue.
///
/// # Errors
/// Returns storage errors from SQLite.
pub(crate) fn retry_records_early<T>(
    workspace: &Workspace,
    keys: &Keys,
    prefix: &str,
    mut wake: impl FnMut(&mut T) -> bool,
) -> Result<usize>
where
    T: DeserializeOwned + Serialize,
{
    let mut updated = 0;
    for (name, mut record) in workspace.readable::<T>(keys, prefix)? {
        if wake(&mut record) {
            workspace.put_private(keys, &name, &record)?;
            updated += 1;
        }
    }
    Ok(updated)
}

/// Bring a singleton `(error_code, retry_at)` backoff record forward to `now`
/// when `cause` makes an immediate retry worthwhile.
///
/// # Errors
/// Returns storage errors from SQLite; an unreadable singleton is cleared so
/// the queue can recover cleanly.
pub(crate) fn retry_singleton_early(
    workspace: &Workspace,
    keys: &Keys,
    key: &str,
    cause: RetryCause,
    now: u64,
) -> Result<bool> {
    let current = match workspace.private::<(String, u64)>(keys, key) {
        Ok(value) => value,
        Err(error) if unreadable(&error) => {
            crate::diagnostic::Diagnostic::new("client", "corrupt").emit();
            workspace.delete_private(key)?;
            return Ok(false);
        }
        Err(error) => return Err(error),
    };
    let Some((code, retry_at)) = current else {
        return Ok(false);
    };
    if retry_at <= now || !Retry::of_code(&code).early(cause) {
        return Ok(false);
    }
    workspace.put_private(keys, key, &(code, now))?;
    Ok(true)
}

/// Prune LDK-sealed receipt records under `prefix` whose age exceeds `retain_ms`
/// and that `can_prune` approves, isolating unreadable rows so expired damaged
/// receipts do not accumulate forever.
///
/// `inspect` returns `Ok(Some(created_at))` when the receipt is eligible for
/// age-based deletion, or `Ok(None)` when the receipt must be retained (or was
/// migrated in place).
///
/// # Errors
/// Returns storage errors from SQLite.
pub(crate) fn prune_receipts<T>(
    workspace: &Workspace,
    keys: &Keys,
    prefix: &str,
    now: u64,
    retain_ms: u64,
    mut inspect: impl FnMut(&str, T) -> Result<Option<u64>>,
) -> Result<usize>
where
    T: DeserializeOwned + Serialize,
{
    let mut removed = 0;
    for name in workspace.store.sealed_keys(prefix)? {
        let timestamp = match workspace.private::<T>(keys, &name) {
            Ok(Some(record)) => match inspect(&name, record)? {
                Some(at) => at,
                None => continue,
            },
            Ok(None) => continue,
            Err(error) if unreadable(&error) => {
                crate::diagnostic::Diagnostic::new("client", "corrupt").emit();
                0
            }
            Err(error) => return Err(error),
        };
        if timestamp.saturating_add(retain_ms) <= now {
            workspace.delete_private(&name)?;
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;
    use dmsg_types::{Environment, Hash};

    #[test]
    fn early_retry_and_receipt_pruning_isolate_corrupt_rows() {
        let (ws, keys) = Workspace::fresh(
            Store::memory().unwrap(),
            &Environment::Local,
            1_000,
            Hash::new([7u8; 32]),
            None,
        );
        ws.put_private(
            &keys,
            "q:1",
            &(String::from("NETWORK_UNAVAILABLE"), 50_000u64),
        )
        .unwrap();
        ws.put_private(&keys, "q:2", &(String::from("SYNC_BUSY"), 50_000u64))
            .unwrap();
        ws.store.set_sealed("q:bad", "not-valid-cose").unwrap();

        let woke = retry_records_early::<(String, u64)>(&ws, &keys, "q:", |(code, at)| {
            if *at > 0 && Retry::of_code(code).early(RetryCause::Network) {
                *at = 0;
                true
            } else {
                false
            }
        })
        .unwrap();
        assert_eq!(woke, 1);
        assert_eq!(
            ws.private::<(String, u64)>(&keys, "q:1")
                .unwrap()
                .unwrap()
                .1,
            0
        );
        assert_eq!(
            ws.private::<(String, u64)>(&keys, "q:2")
                .unwrap()
                .unwrap()
                .1,
            50_000
        );

        ws.put_private(
            &keys,
            "single-retry",
            &(String::from("AUTH_REQUIRED"), 90_000u64),
        )
        .unwrap();
        assert!(
            !retry_singleton_early(&ws, &keys, "single-retry", RetryCause::Network, 2_000).unwrap()
        );
        assert!(
            retry_singleton_early(&ws, &keys, "single-retry", RetryCause::Unlock, 2_000).unwrap()
        );
        assert_eq!(
            ws.private::<(String, u64)>(&keys, "single-retry")
                .unwrap()
                .unwrap()
                .1,
            2_000
        );

        ws.put_private(&keys, "rcpt:old", &1_000u64).unwrap();
        ws.put_private(&keys, "rcpt:keep", &9_500u64).unwrap();
        ws.store.set_sealed("rcpt:corrupt", "broken").unwrap();
        let pruned =
            prune_receipts::<u64>(&ws, &keys, "rcpt:", 10_000, 5_000, |_, at| Ok(Some(at)))
                .unwrap();
        assert_eq!(pruned, 2);
        assert!(ws.store.sealed("rcpt:old").unwrap().is_none());
        assert!(ws.store.sealed("rcpt:corrupt").unwrap().is_none());
        assert!(ws.store.sealed("rcpt:keep").unwrap().is_some());
    }
}
