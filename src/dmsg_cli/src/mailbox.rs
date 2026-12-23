//! What the mailbox still has to send or fetch, apart from receiving: marks,
//! queued messages, Sent copies, recent bodies and header indexes.

use crate::daemon::Daemon;
use dmsg_client::{
    email::{receive_mail, run_mail},
    hold::Hold,
    now_ms,
};
use dmsg_types::Result;
use serde_json::Value;
use std::{
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    time::Duration,
};
use tokio::{sync::Notify, task::JoinSet};

/// A pass says when the next one is due; this only covers a lost wakeup.
const FALLBACK: Duration = Duration::from_secs(600);
/// A clock that moved must not turn a due time into a busy loop.
const SOONEST: Duration = Duration::from_millis(250);

#[derive(Default)]
pub(crate) struct Mailbox {
    wake: Notify,
    everything: AtomicBool,
}

impl Mailbox {
    /// Run what the owner asked for, and the rest while automatic sync is on.
    pub(crate) fn wake(&self) {
        self.wake.notify_one();
    }

    /// The owner refreshed the mailbox: run all of it, in either sync mode.
    fn wake_all(&self) {
        self.everything.store(true, Ordering::Relaxed);
        self.wake.notify_one();
    }
}

/// Runs the lanes on demand and when a waiting item is due. Passes may overlap:
/// a busy lane takes a new request itself, so a mark never waits for an upload.
pub(crate) async fn run(d: Arc<Daemon>) {
    let mut passes = JoinSet::new();
    let mut due: Option<u64> = None;
    loop {
        let wait = due.map_or(FALLBACK, |at| {
            Duration::from_millis(at.saturating_sub(now_ms())).clamp(SOONEST, FALLBACK)
        });
        tokio::select! {
            () = d.mailbox.wake.notified() => {}
            () = tokio::time::sleep(wait) => {
                due = None;
            }
            Some(next) = passes.join_next(), if !passes.is_empty() => {
                if let Ok(Some(at)) = next {
                    due = Some(due.map_or(at, |old: u64| old.min(at)));
                }
                continue;
            }
        }
        if d.stopping() || d.local_mode().await {
            due = None;
            continue;
        }
        let ready = d
            .hold()
            .with(|c| Ok(c.session_state().unlocked_account().is_some() && !c.offline_mode()))
            .await;
        if !ready.unwrap_or(false) {
            due = None;
            continue;
        }
        let everything = d.mailbox.everything.swap(false, Ordering::Relaxed);
        let automatic = everything || d.automatic_sync();
        let d = d.clone();
        passes.spawn(async move {
            let result = run_mail(&d.hold(), automatic).await;
            d.note_result("email/lanes", &result);
            let pass = result.ok()?;
            if pass.changed {
                d.emit("email/changed", Value::Null);
            }
            pass.due
        });
    }
}

impl Daemon {
    /// Waiting messages and mail may go now: the network, the session or a
    /// setting changed.
    pub(crate) fn wake_outgoing(&self) {
        if self.automatic_sync() {
            self.deliveries.notify_one();
        }
        self.mailbox.wake();
    }

    /// One bounded receive pass. Views hear of what arrived, also when a later
    /// page failed; the lanes take what the messages left to do.
    pub(crate) async fn receive_mail(&self) -> Result<Value> {
        let result = receive_mail(&self.hold()).await;
        if !matches!(&result, Ok(report) if report["changed"] != true) {
            self.emit("email/changed", Value::Null);
        }
        self.mailbox.wake();
        result
    }

    /// The owner's own refresh: every page, then all lanes.
    pub(crate) async fn refresh_mail(&self) -> Result<Value> {
        let mut report = self.receive_mail().await?;
        while report["more"] == true {
            let mut next = self.receive_mail().await?;
            for count in ["synced_incoming", "synced_sent"] {
                next[count] = (next[count].as_u64().unwrap_or(0)
                    + report[count].as_u64().unwrap_or(0))
                .into();
            }
            report = next;
        }
        self.mailbox.wake_all();
        Ok(report)
    }
}
