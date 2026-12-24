//! How the daemon's requests share its one client. An operation takes the
//! client for each of its steps alone ([`Shared`], a [`Hold`]), so the
//! others go on while it waits on the network. What still waits on the
//! network holding the client goes through [`Daemon::under_lock`], the one
//! way to: `clippy.toml` refuses the client's guard across any other
//! `.await`. Operations that change the same thing, such as one channel's
//! upload or the backup pass, take turns on it ([`Daemon::turn`]).

use crate::daemon::Daemon;
use dmsg_client::{Client, hold::Hold};
use dmsg_types::{Error, Result, ensure};
use std::collections::BTreeMap;
use std::sync::{Arc, OnceLock};
use tokio::sync::{Mutex, OwnedMutexGuard};

/// The daemon's client, taken for each step of one operation alone.
pub(crate) struct Shared<'a> {
    client: &'a Mutex<Client>,
    daemon: &'a Daemon,
    /// The account selected when the operation began.
    account: OnceLock<Option<String>>,
}

impl Hold for Shared<'_> {
    async fn with<T: Send>(&self, step: impl FnOnce(&mut Client) -> Result<T> + Send) -> Result<T> {
        let mut client = self.client.lock().await;
        // An operation goes on only for the account it began with.
        let account = client.session_state().account;
        ensure(
            *self.account.get_or_init(|| account.clone()) == account,
            Error::Unavailable("the account changed".into()),
        )?;
        let generation = client.session_generation();
        let result = step(&mut client);
        let changed = client.session_generation() != generation;
        let state = client.session_state().state;
        drop(client);
        // A verified revocation may lock/reset inside a background Hold step.
        // The owner must clear plaintext views even without a foreground RPC.
        if changed {
            self.daemon
                .emit("session/changed", serde_json::json!({"state":state}));
        }
        result
    }
}

/// The resources operations take turns on, by name.
#[derive(Default)]
pub(crate) struct Turns(std::sync::Mutex<BTreeMap<String, Arc<Mutex<()>>>>);

impl Daemon {
    /// The client for one operation written against [`Hold`].
    pub(crate) fn hold(&self) -> Shared<'_> {
        Shared {
            client: self.client(),
            daemon: self,
            account: OnceLock::new(),
        }
    }

    /// Run `work` holding the client throughout, its network waits
    /// included: for what does not wait without it yet. Every other request
    /// waits meanwhile. Work that may sign with the device's approval
    /// sequence goes through [`Self::under_lock_signing`].
    #[expect(
        clippy::await_holding_invalid_type,
        reason = "the one way to wait on the network holding the client"
    )]
    pub(crate) async fn under_lock<T>(
        &self,
        work: impl AsyncFnOnce(&mut Client) -> Result<T>,
    ) -> Result<T> {
        let mut client = self.client().lock().await;
        let generation = client.session_generation();
        let result = work(&mut client).await;
        let changed = client.session_generation() != generation;
        let state = client.session_state().state;
        drop(client);
        // A cancelled/failed unlock may already have locked or switched the
        // workspace. Failed RPCs do not reach the usual success-event dispatch.
        if changed && result.is_err() {
            self.emit("session/changed", serde_json::json!({"state":state}));
        }
        result
    }

    /// [`Self::under_lock`] for work that may sign for the account with the
    /// device's approval sequence: after the changes the device makes by
    /// itself, and ahead of the next ones. `PolicyStale`, with nothing done,
    /// while one of them takes too long.
    pub(crate) async fn under_lock_signing<T>(
        &self,
        work: impl AsyncFnOnce(&mut Client) -> Result<T>,
    ) -> Result<T> {
        let _signing = self.enrollment().signing().await?;
        self.under_lock(work).await
    }

    /// [`Self::under_lock`] for a change of the account the device makes by
    /// itself, so that nothing else signs meanwhile. `None` while something
    /// does; the next sync tries again.
    pub(crate) async fn under_lock_alone<T>(
        &self,
        work: impl AsyncFnOnce(&mut Client) -> Result<T>,
    ) -> Result<Option<T>> {
        let Some(_alone) = self.enrollment().alone().await else {
            return Ok(None);
        };
        self.under_lock(work).await.map(Some)
    }

    /// Wait for the right to run one operation on `resource`.
    pub(crate) async fn turn(&self, resource: &str) -> OwnedMutexGuard<()> {
        self.turn_lock(resource).lock_owned().await
    }

    /// The right to run one operation on `resource` now; `None` while
    /// another operation has it.
    pub(crate) fn try_turn(&self, resource: &str) -> Option<OwnedMutexGuard<()>> {
        self.turn_lock(resource).try_lock_owned().ok()
    }

    /// What the operations on `resource` take turns on.
    fn turn_lock(&self, resource: &str) -> Arc<Mutex<()>> {
        let mut turns = self.turns().0.lock().expect("turns");
        // A resource nobody holds or waits for is forgotten.
        turns.retain(|_, lock| Arc::strong_count(lock) > 1);
        turns.entry(resource.to_string()).or_default().clone()
    }
}
