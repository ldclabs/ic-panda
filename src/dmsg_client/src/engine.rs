//! Shared multi-platform host coordination primitives (`ResourceLanes`,
//! `SyncSignal`, and `SyncTracker`) reused across `dmsg_client`, `dmsg_mobile`,
//! and `dmsg_cli` daemon.

use crate::sync::SyncProgress;
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::Instant;
use tokio::sync::{Mutex, Notify, OwnedMutexGuard};

/// Keyed async turn coordinator that serializes concurrent operations on the
/// same named resource while automatically pruning idle entries.
#[derive(Default)]
pub struct ResourceLanes {
    lanes: StdMutex<BTreeMap<String, Arc<Mutex<()>>>>,
}

impl ResourceLanes {
    /// Return the underlying async mutex for `resource`, pruning any entries
    /// that currently have no active holder or waiter.
    pub fn lock_for(&self, resource: &str) -> Arc<Mutex<()>> {
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        lanes.retain(|_, lock| Arc::strong_count(lock) > 1);
        lanes.entry(resource.to_owned()).or_default().clone()
    }

    /// Wait until this caller owns the exclusive turn on `resource`.
    pub async fn turn(&self, resource: &str) -> OwnedMutexGuard<()> {
        self.lock_for(resource).lock_owned().await
    }

    /// Try to acquire the turn on `resource` immediately without waiting.
    pub fn try_turn(&self, resource: &str) -> Option<OwnedMutexGuard<()>> {
        self.lock_for(resource).try_lock_owned().ok()
    }

    /// Drop all cached lane pointers (existing in-flight guards finish normally).
    pub fn clear(&self) {
        self.lanes.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// Shared wakeup and hint signal driving background content sync loops.
#[derive(Default)]
pub struct SyncSignal {
    /// Wakes a sleeping sync driver loop immediately.
    pub wake: Notify,
    /// Set when a hint, foreground transition, or network change requests a pass.
    pub requested: AtomicBool,
    /// Set while the live hint channel is connected.
    pub hinted: AtomicBool,
}

impl SyncSignal {
    /// Request an immediate sync check and wake any waiting sync driver.
    pub fn request(&self) {
        self.requested.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }
}

/// Point-in-time snapshot of an active or most-recent generation-fenced sync pass.
#[derive(Clone, Debug, Default)]
pub struct SyncRunSnapshot {
    /// Whether a pass is actively running right now.
    pub running: bool,
    /// Whether that pass was started in `receive_only` mode.
    pub receive_only: bool,
    /// Latest reported sync stage and counts.
    pub progress: SyncProgress,
    /// Wall-clock milliseconds elapsed in the pass.
    pub elapsed_ms: u64,
}

struct RunningPass {
    generation: u64,
    receive_only: bool,
    active: bool,
    started: Instant,
    elapsed_ms: u64,
    progress: SyncProgress,
}

/// Generation-fenced tracker of the active or latest content sync pass.
#[derive(Default)]
pub struct SyncTracker {
    state: StdMutex<Option<RunningPass>>,
}

type FinishCallback<'a> = Box<dyn FnOnce(&SyncProgress, u64) + Send + 'a>;

/// RAII guard marking an active sync pass as finished (or cancelled) on drop.
pub struct SyncPassGuard<'a> {
    tracker: &'a SyncTracker,
    on_finish: Option<FinishCallback<'a>>,
}

impl SyncTracker {
    /// Begin tracking a new pass for `generation`.
    pub fn start<'a>(
        &'a self,
        generation: u64,
        receive_only: bool,
        on_finish: impl FnOnce(&SyncProgress, u64) + Send + 'a,
    ) -> SyncPassGuard<'a> {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(RunningPass {
            generation,
            receive_only,
            active: true,
            started: Instant::now(),
            elapsed_ms: 0,
            progress: SyncProgress::default(),
        });
        SyncPassGuard {
            tracker: self,
            on_finish: Some(Box::new(on_finish)),
        }
    }

    /// Update the active pass progress and return `(stage_or_page_changed, elapsed_ms)`.
    pub fn update(&self, progress: &SyncProgress) -> Option<(bool, u128)> {
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard.as_mut()?;
        let notable = run.progress.stage != progress.stage
            || run.progress.export_pages != progress.export_pages
            || run.progress.delta_pages != progress.delta_pages;
        let elapsed = run.started.elapsed().as_millis();
        run.progress = progress.clone();
        Some((notable, elapsed))
    }

    /// Whether the recorded pass for `generation` ran in `receive_only` mode.
    pub fn received_only(&self, generation: u64) -> bool {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|s| s.generation == generation && s.receive_only)
    }

    /// Read the current snapshot for `generation`, or `None` if another generation owns it.
    pub fn snapshot(&self, generation: u64) -> Option<SyncRunSnapshot> {
        let guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let run = guard.as_ref().filter(|s| s.generation == generation)?;
        Some(SyncRunSnapshot {
            running: run.active,
            receive_only: run.receive_only,
            progress: run.progress.clone(),
            elapsed_ms: if run.active {
                run.started.elapsed().as_millis() as u64
            } else {
                run.elapsed_ms
            },
        })
    }
}

impl Drop for SyncPassGuard<'_> {
    fn drop(&mut self) {
        let finished = {
            let mut guard = self.tracker.state.lock().unwrap_or_else(|e| e.into_inner());
            guard.as_mut().map(|run| {
                run.active = false;
                run.elapsed_ms = run.started.elapsed().as_millis() as u64;
                (run.progress.clone(), run.elapsed_ms)
            })
        };
        if let (Some(cb), Some((progress, elapsed))) = (self.on_finish.take(), finished) {
            cb(&progress, elapsed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn resource_lanes_serialize_same_key_and_prune_idle_entries() {
        let lanes = ResourceLanes::default();
        let g1 = lanes.turn("alpha").await;
        assert!(lanes.try_turn("alpha").is_none());
        let g2 = lanes.try_turn("beta");
        assert!(g2.is_some());
        drop(g1);
        drop(g2);
        let _g3 = lanes.turn("gamma").await;
        assert_eq!(lanes.lanes.lock().unwrap().len(), 1);
    }
}
