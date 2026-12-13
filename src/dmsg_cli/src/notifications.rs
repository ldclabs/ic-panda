//! Owner-only notification queries and one deadline/event wakeup loop.
use crate::{
    daemon::Daemon,
    params::{account, number, parse, text},
};
use dmsg_client::{
    hold::Hold,
    notifications::{self as core, Runtime, Target, policy::Context},
    now_ms,
};
use dmsg_types::{AccountId, Error, Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::BTreeSet,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU64, Ordering},
    },
    time::Duration,
};
use tokio::sync::Notify;

pub(crate) const METHODS: [&str; 9] = [
    "notifications/migrate",
    "notifications/list",
    "notifications/status",
    "notifications/settings",
    "notifications/settings_set",
    "notifications/snooze",
    "notifications/context",
    "notifications/next",
    "notifications/result",
];

/// Hints, reconnection and session changes wake the inbox and receive loops;
/// this tick only covers a missed hint, like the channel loop's own read.
const FALLBACK: Duration = Duration::from_secs(600);

#[derive(Default)]
pub(crate) struct Notifications {
    pub(crate) wake: Notify,
    pub(crate) inbox: Notify,
    pub(crate) email: Notify,
    requested_mail: Mutex<(u64, BTreeSet<String>)>,
    pub(crate) receive: Notify,
    scheduled: Notify,
    deadline: AtomicU64,
    context: Mutex<Option<(u64, Context)>>,
    locale: Mutex<Option<String>>,
}

impl Notifications {
    pub(crate) fn request_mail(&self, generation: u64, id: &str) {
        // Queued under the client lock. A late pass from the preceding
        // session must neither run nor consume the new owner's requests.
        let mut requests = self.requested_mail.lock().unwrap();
        if requests.0 != generation {
            *requests = (generation, BTreeSet::new());
        }
        requests.1.insert(id.to_owned());
        self.email.notify_one();
    }

    fn take_requested_mail(&self, generation: u64) -> BTreeSet<String> {
        let mut requests = self.requested_mail.lock().unwrap();
        if requests.0 == generation {
            std::mem::take(&mut requests.1)
        } else {
            BTreeSet::new()
        }
    }
}

#[test]
fn explicit_mail_requests_are_coalesced_and_bound_to_the_current_session() {
    let n = Notifications::default();
    n.request_mail(1, "old");
    n.request_mail(2, "current");
    n.request_mail(2, "current");
    n.request_mail(2, "mark:in:1");
    assert!(n.take_requested_mail(1).is_empty());
    assert_eq!(
        n.take_requested_mail(2),
        BTreeSet::from(["current".to_string(), "mark:in:1".to_string()])
    );
    assert!(n.take_requested_mail(2).is_empty());
}

/// Never consumes a plan. A headless daemon only keeps state and emits invalidations.
pub(crate) async fn run(d: Arc<Daemon>) {
    loop {
        if d.local_mode().await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        let at = d.notifications.deadline.load(Ordering::Relaxed);
        let wait = if at == 0 {
            Duration::from_secs(86_400)
        } else {
            Duration::from_millis(at.saturating_sub(now_ms()))
        };
        tokio::select! {
            _ = d.notifications.scheduled.notified() => { continue; },
            _ = d.notifications.wake.notified() => {},
            _ = tokio::time::sleep(wait) => { d.notifications.deadline.store(0, Ordering::Relaxed); }
        }
        let health = d.hold().with(|c| c.notification_health(now_ms())).await;
        if let Ok(Some(at)) = health {
            d.notifications
                .deadline
                .fetch_update(Ordering::Relaxed, Ordering::Relaxed, |old| {
                    Some(if old == 0 { at } else { old.min(at) })
                })
                .ok();
        }
        d.emit("notifications/changed", Value::Null);
    }
}

/// Ordinary inbox synchronization shares its verifier with foreground reads.
pub(crate) async fn inbox_run(d: Arc<Daemon>) {
    let mut tick = tokio::time::interval(FALLBACK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut seen = None;
    loop {
        if d.local_mode().await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        let email_only = tokio::select! {
            _ = tick.tick() => false,
            _ = d.notifications.inbox.notified() => false,
            _ = d.notifications.email.notified() => true,
        };
        if d.stopping() {
            continue;
        }
        let h = d.hold();
        let Ok((session, generation)) = h
            .with(|c| Ok((c.session_state(), c.session_generation())))
            .await
        else {
            continue;
        };
        let Some(account) = session.unlocked_account().map(str::to_string) else {
            seen = None;
            continue;
        };
        let Some(_turn) = d.try_turn(&format!("inbox:{account}")) else {
            continue;
        };
        let current = (account, generation);
        if seen.as_ref() != Some(&current) {
            let result = h
                .with(|c| {
                    ensure(c.session_generation() == generation, Error::Locked)?;
                    let now = now_ms();
                    c.reconcile_notifications(now)?;
                    let path = c.agent_runtime()?;
                    for agent in c.agent_list()?["agents"].as_array().into_iter().flatten() {
                        if let Some(agent) = agent["agent_id"].as_str() {
                            let (watermark, unread) = d.agents().mail_notification(&path, agent)?;
                            c.project_agent_mail_notification(agent, watermark, unread, now)?;
                        }
                    }
                    Ok(())
                })
                .await;
            d.note_result("notifications/reconcile", &result);
            if result.is_ok() {
                seen = Some(current);
                d.notifications.wake.notify_one();
            }
            let result = core::refresh_capabilities(&h).await;
            d.note_result("notifications/capabilities", &result);
            d.notifications.receive.notify_one();
        }
        // Letters are verified here so an unlocked account's reminder can wait
        // for them. A foreground refresh holds the same turn and commits the
        // same cursor, so this pass leaves it to that refresh.
        if !h.with(|c| Ok(c.offline_mode())).await.unwrap_or(true) {
            if !email_only {
                let previous = h.with(|c| c.blocked_accounts()).await;
                let blocks = dmsg_client::safety::sync_blocks(&h).await;
                d.note_result("notifications/blocks", &blocks);
                if matches!((previous, blocks), (Ok(before), Ok(after)) if before != after) {
                    d.emit("inbox/changed", Value::Null);
                    d.emit("email/changed", Value::Null);
                    d.emit("channel/changed", Value::Null);
                }
                if let Some(_read) = d.try_turn("inbox/read") {
                    let result = dmsg_client::inbox::sync(&h, 2).await;
                    d.note_result("notifications/inbox", &result);
                    if let Ok(report) = &result {
                        if !report.changed.is_empty() {
                            d.emit("inbox/changed", Value::Null);
                        }
                        if report.more {
                            d.notifications.inbox.notify_one();
                        }
                    }
                }
            }
            let automatic = d.automatic_sync();
            let result = dmsg_client::email::sync_mailbox(&h, automatic).await;
            d.note_result("notifications/email", &result);
            if result
                .as_ref()
                .is_ok_and(|report| report["changed"] == true)
            {
                d.emit("email/changed", Value::Null);
            }
            // The automatic pass above skips mailbox changes while replay is off.
            // An owner's explicit request still runs in either sync mode.
            let requested = d.notifications.take_requested_mail(generation);
            if !requested.is_empty() {
                let result = async {
                    let bound = dmsg_client::hold::Unlocked::new(&h).await?;
                    bound
                        .with(|c| ensure(c.session_generation() == generation, Error::Locked))
                        .await?;
                    dmsg_client::email::operations::run_requested_mail(&bound, &requested).await
                }
                .await;
                d.note_result("notifications/requested_mail", &result);
                if matches!(result, Ok(true)) {
                    d.emit("email/changed", Value::Null);
                }
            }
        }
        // A visible Inbox view refreshes on this hint.
        if !email_only {
            d.emit("inbox/hint", Value::Null);
        }
    }
}

/// Service/wallet reads cannot delay the inbox loop. No content keys remain
/// across account locks; every network step is fenced by the existing Hold.
pub(crate) async fn services_run(d: Arc<Daemon>) {
    let mut tick = tokio::time::interval(Duration::from_secs(60));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut account = None;
    let mut plan_at = 0;
    loop {
        if d.local_mode().await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        tick.tick().await;
        if d.stopping() {
            continue;
        }
        let h = d.hold();
        let Ok(session) = h.with(|c| Ok(c.session_state())).await else {
            continue;
        };
        let Some(current) = session.unlocked_account() else {
            account = None;
            continue;
        };
        if account.as_deref() != Some(current) {
            account = Some(current.to_string());
            plan_at = 0;
        }
        let now = now_ms();
        if now.saturating_sub(plan_at) >= 3_600_000 {
            plan_at = now;
            let result = dmsg_client::commerce::plan_status(&h, false).await;
            d.note_result("notifications/service", &result);
            let _ = core::refresh_capabilities(&h).await;
        }
        let result = dmsg_client::wallet::refresh_notifications(&h).await;
        d.note_result("notifications/wallet", &result);
        d.notifications.wake.notify_one();
    }
}

/// One bounded metadata receive pass per account. No active-workspace switch,
/// background signing renewal or client lock is held over a network wait.
pub(crate) async fn receive_run(d: Arc<Daemon>) {
    let mut tick = tokio::time::interval(FALLBACK);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        if d.local_mode().await {
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            continue;
        }
        tokio::select! {_ = tick.tick() => {}, _ = d.notifications.receive.notified() => {}}
        if d.stopping() {
            continue;
        }
        let h = d.hold();
        let retired = core::remote::revoke_retired(&h).await;
        d.note_result("notifications/revoke", &retired);
        let Ok(session) = h.with(|c| Ok(c.session_state())).await else {
            continue;
        };
        if session.unlocked_account().is_some() {
            let language = d
                .notifications
                .locale
                .lock()
                .expect("notification locale")
                .clone()
                .unwrap_or_else(|| if crate::locale::zh() { "zh" } else { "en" }.into());
            let registered = core::remote::register(&h, &language, None).await;
            if let Ok(Some(context)) = registered {
                let result = core::remote::sync_settings(&h, &context).await;
                d.note_result("notifications/settings", &result);
                let result = core::preferences::sync(&h, &context).await;
                d.note_result("notifications/resources", &result);
                let result = core::remote::sync_snoozes(&h, &context).await;
                d.note_result("notifications/snooze", &result);
                let result = core::remote::sync_recovery(&h, &context).await;
                d.note_result("notifications/recovery", &result);
                d.hints_changed().notify_one();
            }
        }
        let Ok(receivers) = h.with(|c| c.notification_receivers()).await else {
            continue;
        };
        for context in receivers {
            let Some(_turn) = d.try_turn(&format!("notifications:{}", context.account)) else {
                continue;
            };
            let is_unlocked = session.unlocked_account() == Some(context.account.as_str());
            let email_before = if is_unlocked {
                h.with(|c| c.notification_email_feed_pending())
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
            let result = core::remote::refresh(&h, &context).await;
            d.note_result("notifications/receive", &result);
            if result.is_ok()
                || matches!(result, Err(Error::AuthRequired | Error::DeviceNotApproved))
            {
                let needs_auth = result.is_err()
                    || (context.expires_at <= now_ms().saturating_add(86_400_000)
                        && session.unlocked_account() != Some(context.account.as_str()));
                let _ = h
                    .with(|c| c.notification_receiver_health(&context, needs_auth))
                    .await;
            }
            if result == Ok(true) {
                d.notifications.receive.notify_one();
            }
            if let Ok(more) = result {
                if is_unlocked {
                    let email_after = h
                        .with(|c| {
                            if c.session_state().unlocked_account()
                                == Some(context.account.as_str())
                            {
                                c.notification_email_feed_pending()
                            } else {
                                Ok(None)
                            }
                        })
                        .await
                        .ok()
                        .flatten();
                    if email_after.is_some() && (!more || email_after != email_before) {
                        d.notifications.email.notify_one();
                    }
                }
                d.notifications.wake.notify_one();
            }
        }
    }
}

fn sequence(params: &Value, name: &str) -> Result<u64> {
    let value = text(params, name)?;
    let number = value
        .parse::<u64>()
        .map_err(|_| Error::InvalidInput(name.into()))?;
    ensure(
        number.to_string() == value,
        Error::InvalidInput(name.into()),
    )?;
    Ok(number)
}

impl Daemon {
    pub(crate) async fn call_notifications(&self, method: &str, params: &Value) -> Result<Value> {
        let h = self.hold();
        if method == "notifications/context" {
            let mut context: Context = parse(params, "context")?;
            let generation = h
                .with(|c| {
                    ensure(
                        params["session"] == self.session_token(c.session_generation()),
                        Error::Locked,
                    )?;
                    if !context.foreground || c.session_state().state != "unlocked" {
                        context.active_target = None;
                    }
                    Ok(c.session_generation())
                })
                .await?;
            context.now = 0; // The host never chooses the policy clock.
            context.active_account = None;
            context.unlocked_account = None;
            if let Some(locale) = params.get("locale").and_then(Value::as_str)
                && !locale.is_empty()
                && locale.len() <= 16
                && locale
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                let mut current = self
                    .notifications
                    .locale
                    .lock()
                    .expect("notification locale");
                if current.as_deref() != Some(locale) {
                    *current = Some(locale.to_string());
                    self.notifications.receive.notify_one();
                }
            }
            let changed = {
                let mut previous = self
                    .notifications
                    .context
                    .lock()
                    .expect("notification context");
                let next = Some((generation, context));
                let changed = *previous != next;
                *previous = next;
                changed
            };
            if changed {
                self.notifications.wake.notify_one();
            }
            return Ok(Value::Null);
        }
        let result = h.with(|c| {
            let now = now_ms();
            let path = c.notification_runtime_path();
            let mut runtime = Runtime::load(&path, now)?;
            let selected = c.session_state().account;
            let account = match params.get("account").filter(|a| !a.is_null()) {
                Some(_) => Some(account(params, "account")?),
                None => selected.as_deref().map(str::parse::<AccountId>).transpose().map_err(|_| Error::IntegrityFailed)?,
            };
            match method {
                "notifications/migrate" => {
                    if !runtime.reminders_imported {
                        let plans: std::collections::BTreeMap<String, u8> = parse(params, "plans")?;
                        ensure(plans.len() <= 1000, Error::QuotaExceeded)?;
                        for (id, days) in plans {
                            ensure(dmsg_client::channel_log::is_hash(&id), Error::InvalidInput("contract".into()))?;
                            let stage = match days { 30 => 1, 7 => 2, 1 => 3, _ => return Err(Error::InvalidInput("reminder stage".into())) };
                            runtime.legacy_plans.insert(id, stage);
                        }
                        // The previous desktop alerted its selected account by
                        // default. An upgrade keeps that; a fresh install has no
                        // bound account yet and stays opt-in.
                        let upgraded = c.notification_accounts()?.find(|a| selected.as_deref() == Some(a.account.as_str()));
                        if let Some(local) = upgraded && runtime.settings.revision == 0 {
                            let mut settings = runtime.settings.clone();
                            settings.enabled = true;
                            runtime.configure(0, settings)?;
                            let id: AccountId = local.account.parse().map_err(|_| Error::IntegrityFailed)?;
                            c.with_notification_store(&id, |store| {
                                let mut settings = core::settings(store)?;
                                if settings.revision == 0 {
                                    settings.enabled = true;
                                    core::configure(store, 0, settings)?;
                                }
                                Ok(())
                            })?;
                        }
                        runtime.reminders_imported = true;
                        runtime.save(&path)?;
                    }
                    let mut claimed = std::collections::BTreeSet::new();
                    for local in c.notification_accounts()? {
                        let account = local.account.parse().map_err(|_| Error::IntegrityFailed)?;
                        c.with_notification_store(&account, |store| {
                            for mut item in store.notification_items()? {
                                if let Target::Plan(id) = &item.target && let Some(stage) = runtime.legacy_plans.get(id) {
                                    item.stage = item.stage.max(*stage);
                                    claimed.insert(id.clone());
                                    store.set_notification_item(&item)?;
                                }
                            }
                            Ok(())
                        })?;
                    }
                    for id in claimed { runtime.legacy_plans.remove(&id); }
                    runtime.save(&path)?;
                    Ok(json!({"imported":true,"awaiting_account":runtime.legacy_plans.len()}))
                }
                "notifications/status" => c.notification_status(&runtime, now),
                "notifications/settings" => {
                    let settings = account.as_ref().map(|id| c.with_notification_store(id, core::settings)).transpose()?;
                    let remote_supported = account.as_ref().map(|id|c.notification_remote_supported(id)).transpose()?.unwrap_or(false);
                    let account_conflict = account.as_ref().map(|id|c.notification_settings_conflict(id)).transpose()?.unwrap_or(false);
                    Ok(json!({"global":runtime.settings,"account":settings,"account_id":account.map(|id| id.to_string()),"remote_supported":remote_supported,
                        "global_pending_sync":runtime.settings.revision > runtime.remote_revision,"global_conflict":runtime.remote_blocked == Some(runtime.settings.revision),"account_conflict":account_conflict}))
                }
                "notifications/settings_set" if params["scope"] == "installation" => {
                    runtime.configure(number(params, "expected_revision")?, parse(params, "settings")?)?;
                    runtime.save(&path)?;
                    Ok(json!({"settings":runtime.settings,"pending_sync":true}))
                }
                "notifications/next" => {
                    let context = self.notifications.context.lock().expect("notification context").clone();
                    let Some((generation, mut context)) = context.filter(|(generation, _)| *generation == c.session_generation()) else {
                        return Ok(json!({"plans":[],"remove":[],"next_due":null}));
                    };
                    let _ = generation;
                    context.now = now;
                    let unlocked = c.session_state().unlocked_account().map(str::to_string);
                    context.unlocked_account = unlocked.clone();
                    context.active_account = if context.foreground { unlocked } else { None };
                    if context.active_account.is_none() {
                        context.active_target = None;
                    }
                    let mut all = core::Batch { remove: std::mem::take(&mut runtime.removals), ..Default::default() };
                    if !all.remove.is_empty() { runtime.save(&path)?; }
                    for local in c.notification_accounts()? {
                        let id: AccountId = local.account.parse().map_err(|_| Error::IntegrityFailed)?;
                        let batch = c.with_notification_store(&id, |store| {
                            if params["restore"] == true {
                                // Catch up quietly when a native owner returns. Never
                                // replay covered versions or reset security phases.
                                for mut item in store.notification_items()? {
                                    if item.open && item.category() != core::Category::Security && item.notified < item.version {
                                        item.quiet = true;
                                        item.pending_since = now;
                                        store.set_notification_item(&item)?;
                                    }
                                }
                            }
                            core::next(store, &mut runtime, &context, |runtime| runtime.save(&path))
                        })?;
                        if params["restore"] == true {
                            let previous = c.with_notification_store(&id, |store| store.notification_deliveries())?;
                            all.history.extend(previous.into_iter().filter(|plan| plan.result != core::DeliveryResult::Suppressed));
                        }
                        all.plans.extend(batch.plans);
                        all.remove.extend(batch.remove);
                        if let Some(at) = batch.next_due { all.next_due = Some(all.next_due.map_or(at, |previous| previous.min(at))); }
                    }
                    if let Some(at) = c.notification_health(now)? { all.next_due = Some(all.next_due.map_or(at, |previous| previous.min(at))); }
                    self.notifications.deadline.store(all.next_due.unwrap_or(0), Ordering::Relaxed);
                    self.notifications.scheduled.notify_one();
                    Ok(serde_json::to_value(all).map_err(|_| Error::IntegrityFailed)?)
                }
                _ => {
                    let account = account.ok_or(Error::AuthRequired)?;
                    c.with_notification_store(&account, |store| match method {
                        "notifications/settings_set" if params["scope"] == "account" => {
                            let settings = core::configure(store, number(params, "expected_revision")?, parse(params, "settings")?)?;
                            Ok(json!({"settings":settings,"pending_sync":true}))
                        }
                        "notifications/list" => {
                            if let Some(scope) = params.get("scope").filter(|v| !v.is_null()) {
                                ensure(scope.as_str() == Some("open"), Error::InvalidInput("scope".into()))?;
                            }
                            if let Some(id) = params["id"].as_str() {
                                let item = store.notification_item(id)?;
                                return Ok(json!({"items":item.into_iter().collect::<Vec<_>>(),"next_cursor":null}));
                            }
                            let prefix = format!("{account}:open:");
                            let offset = match params["cursor"].as_str() {
                                Some(cursor) => cursor.strip_prefix(&prefix).and_then(|p| p.parse::<usize>().ok()).ok_or(Error::InvalidInput("cursor".into()))?,
                                None => 0,
                            };
                            let limit = params["limit"].as_u64().unwrap_or(50).clamp(1, 100) as usize;
                            let page = core::list(store, offset, limit, now)?;
                            let cursor = page.next.map(|next| format!("{prefix}{next}"));
                            Ok(json!({"items":page.items,"next_cursor":cursor}))
                        }
                        "notifications/snooze" => { core::snooze(store, &text(params,"id")?, sequence(params,"version")?, number(params,"until")?, now)?; Ok(Value::Null) }
                        "notifications/result" => { core::result(store, &text(params,"system_id")?, &text(params,"delivery_id")?, parse(params,"result")?, now)?; Ok(Value::Null) }
                        _ => Err(Error::InvalidInput("notification method or scope".into())),
                    })
                }
            }
        }).await?;
        if !matches!(
            method,
            "notifications/next"
                | "notifications/list"
                | "notifications/status"
                | "notifications/settings"
        ) {
            self.notifications.wake.notify_one();
            if matches!(
                method,
                "notifications/settings_set" | "notifications/snooze"
            ) {
                self.notifications.receive.notify_one();
            }
        }
        Ok(result)
    }

    /// Legacy untyped hints create one pending quiet item, not one per hint.
    pub(crate) async fn notification_hint(
        &self,
        expected_account: &str,
        kind: &str,
        resource: Option<&str>,
    ) {
        let _ = self
            .hold()
            .with(|c| {
                let account = expected_account.to_string();
                let id: AccountId = account.parse().map_err(|_| Error::IntegrityFailed)?;
                let now = now_ms();
                c.with_notification_store(&id, |store| {
                    if let Some(resource) = resource {
                        let target = Target::Channel(resource.to_string());
                        if store
                            .notification_item(&core::item_id(&account, &target))?
                            .is_some_and(|i| i.is_muted(now))
                        {
                            return Ok(());
                        }
                    }
                    if !matches!(kind, "channel" | "inbox" | "email" | "connect") {
                        return Ok(());
                    }
                    let target = Target::Summary(if kind == "connect" {
                        core::Category::Action
                    } else {
                        core::Category::Message
                    });
                    let key = core::item_id(&account, &target);
                    if store.notification_item(&key)?.is_some_and(|i| i.open) {
                        return Ok(());
                    }
                    let mut item = core::Item::new(account, target, now.max(1), now);
                    item.unread = None;
                    item.quiet = true;
                    core::upsert(store, item)?;
                    Ok(())
                })
            })
            .await;
        self.notifications.wake.notify_one();
    }
}
