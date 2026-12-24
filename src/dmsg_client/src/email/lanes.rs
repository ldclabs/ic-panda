//! The mailbox's independent lanes. A command commits locally and asks a lane
//! to run; receiving never waits for what this device sends, and an item one
//! lane cannot settle never holds back another.
use super::*;
use crate::{
    hold::{Hold, Unlocked},
    retry::{RetryCause, sooner},
};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

/// Requests everything a lane may run by itself.
const ALL: &str = "*";

/// What a pass over the lanes did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub struct MailPass {
    /// A mailbox or outbox view has something new to show.
    pub changed: bool,
    /// When the earliest waiting item may go again, in Unix milliseconds.
    /// The host runs the lanes then.
    pub due: Option<u64>,
}

impl MailPass {
    pub(super) fn wait(&mut self, at: u64) {
        self.due = sooner(self.due, Some(at));
    }

    fn add(&mut self, other: Self) {
        self.changed |= other.changed;
        self.due = sooner(self.due, other.due);
    }
}

/// Which items a pass may submit: what the owner asked for, and with
/// [`Requests::automatic`] whatever the settings allow.
#[derive(Default)]
pub(super) struct Requests(BTreeSet<String>);

impl Requests {
    #[cfg(test)]
    pub(super) fn all() -> Self {
        Self(BTreeSet::from([ALL.into()]))
    }

    #[cfg(test)]
    pub(super) fn only(name: &str) -> Self {
        Self(BTreeSet::from([name.into()]))
    }

    pub(super) fn automatic(&self) -> bool {
        self.0.contains(ALL)
    }

    pub(super) fn named(&self, name: &str) -> bool {
        self.0.contains(name)
    }
}

/// One lane: its running pass and what was asked for meanwhile.
#[derive(Default)]
pub(crate) struct Lane {
    turn: tokio::sync::Mutex<()>,
    requests: Mutex<BTreeSet<String>>,
}

fn locked<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Lane {
    pub(super) fn request(&self, name: &str) {
        locked(&self.requests).insert(name.into());
    }

    fn take(&self) -> Requests {
        Requests(std::mem::take(&mut *locked(&self.requests)))
    }
}

/// The lanes of the selected workspace.
#[derive(Default)]
pub(crate) struct Lanes {
    /// Serializes the three cursors across foreground, hint and purge reads.
    pub(super) receive: tokio::sync::Mutex<()>,
    pub(super) marks: Lane,
    pub(super) archive: Lane,
    pub(super) delivery: Lane,
    pub(super) bodies: Lane,
    pub(super) index: Lane,
    /// Marks the relay took while a page was on its way: the page is older.
    acknowledged: Mutex<BTreeSet<String>>,
    /// Messages an open composer is submitting itself.
    online: Mutex<BTreeSet<String>>,
}

/// Keeps the delivery lane and the outbox view away from one message.
pub(super) struct Online(Arc<Lanes>, String);

impl Online {
    pub(super) fn new(lanes: &Arc<Lanes>, id: &str) -> Self {
        locked(&lanes.online).insert(id.into());
        Self(lanes.clone(), id.into())
    }
}

impl Drop for Online {
    fn drop(&mut self) {
        locked(&self.0.online).remove(&self.1);
    }
}

impl Lanes {
    pub(super) fn begin_page(&self) {
        locked(&self.acknowledged).clear();
    }

    pub(super) fn acknowledge(&self, name: &str) {
        locked(&self.acknowledged).insert(name.into());
    }

    pub(super) fn is_online(&self, id: &str) -> bool {
        locked(&self.online).contains(id)
    }

    pub(super) fn page_is_older(&self, name: &str) -> bool {
        locked(&self.acknowledged).contains(name)
    }
}

#[derive(Clone, Copy)]
enum Work {
    Marks,
    Archive,
    Delivery,
    Bodies,
    Index,
}

impl Lanes {
    fn lane(&self, work: Work) -> &Lane {
        match work {
            Work::Marks => &self.marks,
            Work::Archive => &self.archive,
            Work::Delivery => &self.delivery,
            Work::Bodies => &self.bodies,
            Work::Index => &self.index,
        }
    }
}

/// Run everything the mailbox does besides receiving: mailbox marks, Sent
/// copies, queued messages, recent bodies and header indexes. Each lane runs
/// beside the others; one already running takes the new requests itself.
/// Without `automatic`, only what the owner asked for goes out.
///
/// # Errors
/// Returns `Error::Locked` when the session ended, or a local storage error.
/// Failures of the relay stay with their item and set [`MailPass::due`].
pub async fn run_mail<H: Hold>(h: &H, automatic: bool) -> Result<MailPass> {
    let h = Unlocked::new(h).await?;
    let lanes = h
        .with(|c| {
            if automatic {
                c.request_mail_work();
            }
            Ok(c.mail.clone())
        })
        .await?;
    let passes = futures_util::join!(
        Box::pin(run_lane(&h, &lanes, Work::Marks)),
        Box::pin(run_lane(&h, &lanes, Work::Archive)),
        Box::pin(run_then(&h, &lanes, Work::Delivery, Work::Archive)),
        Box::pin(run_then(&h, &lanes, Work::Bodies, Work::Index)),
        Box::pin(run_lane(&h, &lanes, Work::Index)),
    );
    let mut report = MailPass::default();
    for pass in [passes.0, passes.1, passes.2, passes.3, passes.4] {
        report.add(pass?);
    }
    Ok(report)
}

/// Run `work` and right after it the lane it leaves work for: a delivered
/// message its Sent copy, a downloaded body its header index. Neither waits
/// for the lanes beside it.
async fn run_then<H: Hold>(
    h: &Unlocked<'_, H>,
    lanes: &Arc<Lanes>,
    work: Work,
    next: Work,
) -> Result<MailPass> {
    let mut report = run_lane(h, lanes, work).await?;
    report.add(run_lane(h, lanes, next).await?);
    Ok(report)
}

async fn run_lane<H: Hold>(
    h: &Unlocked<'_, H>,
    lanes: &Arc<Lanes>,
    work: Work,
) -> Result<MailPass> {
    let lane = lanes.lane(work);
    let mut report = MailPass::default();
    loop {
        let Ok(turn) = lane.turn.try_lock() else {
            return Ok(report);
        };
        loop {
            let requests = lane.take();
            if requests.0.is_empty() {
                break;
            }
            let pass = match work {
                Work::Marks => mutations::replay(h, &requests).await?,
                Work::Archive => operations::archive_sent(h, &requests).await?,
                Work::Delivery => outbox::drain(h, &requests).await?,
                Work::Bodies => bodies::prefetch(h).await?,
                Work::Index => operations::write_index(h).await?,
            };
            report.changed |= pass.changed;
            // A targeted follow-up only inspects named items; keep any earlier full-lane deadline.
            report.due = if requests.automatic() || matches!(work, Work::Bodies | Work::Index) {
                pass.due
            } else {
                sooner(report.due, pass.due)
            };
        }
        drop(turn);
        // A request between the last look and the release still needs a pass.
        if locked(&lane.requests).is_empty() {
            return Ok(report);
        }
    }
}

impl Client {
    /// Request a full mailbox pass in this session, even with automatic sync off.
    pub fn request_mail_work(&self) {
        for lane in [
            &self.mail.marks,
            &self.mail.archive,
            &self.mail.delivery,
            &self.mail.bodies,
        ] {
            lane.request(ALL);
        }
    }

    /// Bring waiting mail retries forward; see [`crate::sync::retry_early`].
    pub(crate) fn retry_mail_early(&self, cause: RetryCause) -> Result<()> {
        self.retry_marks_early()?;
        self.retry_jobs_early(cause)?;
        self.retry_sent_early(cause)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::email::tests::sample_email;
    use serde_json::json;

    #[test]
    fn a_locked_session_cannot_consume_the_next_sessions_requests() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        c.request_mail_work();
        let old = c.mail.clone();
        c.lock();
        c.mail.delivery.request("next");
        assert!(!old.delivery.take().named("next"));
        let current = c.mail.delivery.take();
        assert!(current.named("next") && !current.automatic());
    }

    #[tokio::test]
    async fn a_requested_sent_copy_does_not_submit_unrelated_mail() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let route = format!("/v1/inboxes/{}/emails-sent", c.account().unwrap().id);
        let [other, selected] = ["11", "22"].map(|id| id.repeat(32));
        let key = |id: &str| format!("{}{id}", operations::EMAIL_SENT_JOB_PREFIX);
        for id in [&other, &selected] {
            let job = json!({"email_id":id,"root_generation":1,"ciphertext":"AA","bytes":1});
            c.workspace
                .put_private(c.keys().unwrap(), &key(id), &job)
                .unwrap();
        }
        c.mail.archive.request(&selected);
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![("POST", route, Some(json!({"ok":true,"data":{}})))],
        )
        .await;
        run_mail(&c.hold(), false).await.unwrap();
        server.await.unwrap();
        assert_eq!(
            c.workspace
                .store
                .sealed_keys(operations::EMAIL_SENT_JOB_PREFIX)
                .unwrap(),
            [key(&other)]
        );
    }

    fn mark(ok: bool, account: &str) -> (&'static str, String, Option<serde_json::Value>) {
        let reply = if ok {
            json!({"ok":true,"data":{}})
        } else {
            json!({"ok":false,"error":{"code":"FORBIDDEN","message":"refused"}})
        };
        (
            "POST",
            format!("/v1/inboxes/{account}/emails/mark"),
            Some(reply),
        )
    }

    #[tokio::test]
    async fn a_busy_lane_keeps_what_was_asked_for_and_the_owner_goes_without_automation() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let ids = ["11".repeat(32), "22".repeat(32)];
        for id in &ids {
            c.save_cached_email(&sample_email(&account, id, "inbox", false))
                .unwrap();
        }
        c.set_mail_automation("replay", false).unwrap();
        // One refusal does not hold back the other mark.
        let replies = vec![mark(false, &account), mark(true, &account)];
        let server = crate::testing::scripted_relay(&mut c, replies).await;
        for id in &ids {
            c.queue_email_patch(id, None, Some(true), None).unwrap();
        }
        let lanes = c.mail.clone();
        let hold = c.hold();
        let turn = lanes.marks.turn.try_lock().unwrap();
        assert_eq!(run_mail(&hold, false).await, Ok(MailPass::default()));
        drop(turn);
        let pass = run_mail(&hold, false).await.unwrap();
        assert!(pass.changed);
        server.await.unwrap();
        assert_eq!(c.email_patch_counts().unwrap(), (1, 1));
        // A refusal waits for the owner; nothing is left to run by itself.
        assert_eq!(run_mail(&c.hold(), true).await, Ok(MailPass::default()));
    }

    #[test]
    fn a_page_from_before_an_acknowledged_mark_does_not_undo_it() {
        let dir = crate::testing::TempDir::new();
        let c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "33".repeat(32);
        let remote = sample_email(&account, &id, "inbox", false);
        c.save_cached_email(&remote).unwrap();
        c.queue_email_patch(&id, Some("archive"), Some(true), None)
            .unwrap();
        // The relay took the mark while a page was on its way.
        let name = c.workspace.store.sealed_keys("email-mutation:v1:").unwrap();
        c.mail.begin_page();
        c.mail.acknowledge(&name[0]);
        c.workspace.delete_private(&name[0]).unwrap();
        let mut late = remote.clone();
        c.observe_email_flags(&mut late).unwrap();
        assert_eq!(late.summary.folder, "archive");
        assert!(late.summary.read);
        // The next page is newer than the mark and decides again.
        c.mail.begin_page();
        let mut next = remote.clone();
        c.observe_email_flags(&mut next).unwrap();
        assert_eq!(next.summary.folder, "inbox");
    }

    #[tokio::test]
    async fn keep_remote_still_requests_remaining_read_and_star_marks() {
        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let id = "44".repeat(32);
        let remote = sample_email(&account, &id, "inbox", false);
        c.save_cached_email(&remote).unwrap();
        c.set_mail_automation("replay", false).unwrap();
        c.queue_email_patch(&id, Some("archive"), Some(true), Some(true))
            .unwrap();
        c.mail = Arc::default();
        let mut moved = remote.clone();
        moved.summary.folder = "trash".into();
        c.observe_email_flags(&mut moved).unwrap();
        c.save_cached_email(&moved).unwrap();
        let issue = c.email_patch_issues().unwrap().remove(0);
        c.resolve_mark(issue["id"].as_str().unwrap(), false)
            .unwrap();
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![(
                "POST",
                format!("/v1/inboxes/{account}/emails/mark"),
                Some(json!({"ok":true,"data":{}})),
            )],
        )
        .await;
        // Without automatic replay, the owner's resolution still submits read and star.
        let pass = run_mail(&c.hold(), false).await.unwrap();
        assert!(pass.changed);
        server.await.unwrap();
        assert!(
            c.workspace
                .store
                .sealed_keys("email-mutation:v1:")
                .unwrap()
                .is_empty()
        );
    }

    #[tokio::test]
    async fn a_targeted_follow_up_keeps_an_earlier_automatic_due_time() {
        use std::sync::atomic::{AtomicBool, Ordering};

        struct MarkSecondOnFailure<'a> {
            inner: crate::hold::Owned<'a>,
            second_id: String,
            fired: AtomicBool,
        }

        impl Hold for MarkSecondOnFailure<'_> {
            fn with<T: Send>(
                &self,
                step: impl FnOnce(&mut Client) -> Result<T> + Send,
            ) -> impl std::future::Future<Output = Result<T>> + Send {
                let second_id = self.second_id.clone();
                let fired = &self.fired;
                self.inner.with(move |c| {
                    let out = step(c)?;
                    if !fired.load(Ordering::Relaxed)
                        && c.email_patch_counts().is_ok_and(|(waiting, _)| waiting > 0)
                        && !fired.swap(true, Ordering::Relaxed)
                    {
                        c.queue_email_patch(&second_id, None, None, Some(true))?;
                    }
                    Ok(out)
                })
            }
        }

        let dir = crate::testing::TempDir::new();
        let mut c = crate::testing::unlocked(&dir.0, false, None);
        let account = c.account().unwrap().id.to_string();
        let ids = ["55".repeat(32), "66".repeat(32)];
        for id in &ids {
            c.save_cached_email(&sample_email(&account, id, "inbox", false))
                .unwrap();
        }
        c.queue_email_patch(&ids[0], None, Some(true), None)
            .unwrap();
        c.mail = Arc::default();
        let route = format!("/v1/inboxes/{account}/emails/mark");
        let server = crate::testing::scripted_relay(
            &mut c,
            vec![
                (
                    "POST",
                    route.clone(),
                    Some(json!({"ok":false,"error":{"code":"UNAVAILABLE","message":"down"}})),
                ),
                ("POST", route, Some(json!({"ok":true,"data":{}}))),
            ],
        )
        .await;
        let hold = MarkSecondOnFailure {
            inner: c.hold(),
            second_id: ids[1].clone(),
            fired: AtomicBool::new(false),
        };
        let pass = run_mail(&hold, true).await.unwrap();
        server.await.unwrap();
        assert!(pass.changed);
        assert!(pass.due.is_some());
        assert_eq!(c.email_patch_counts().unwrap(), (1, 0));
    }
}
