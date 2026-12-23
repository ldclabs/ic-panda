//! One serial consumer reserves plans; reconnection reuses their identity.
use super::{
    policy::{self, Context, Decision, Reason},
    *,
};
use std::collections::BTreeSet;

/// An item whose reminder is due, with what the policy decided for it.
#[derive(Clone)]
struct Candidate {
    item: Item,
    stage: u8,
    sound: bool,
}

/// Plans never mix categories, the app and the OS, or two owners' groups.
type Lane = (Category, bool, bool);

/// One bounded scheduling pass, consumed by the sole native presentation owner.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Batch {
    /// New or retried content-free presentation plans.
    pub plans: Vec<Delivery>,
    /// Stable platform groups to close best-effort.
    pub remove: Vec<String>,
    /// Earliest reevaluation; an event may wake the host earlier.
    pub next_due: Option<u64>,
    /// Previous native groups, only populated for an explicit restore query.
    pub history: Vec<Delivery>,
}

impl Batch {
    fn due(&mut self, at: u64, now: u64) {
        let at = at.max(now.saturating_add(1));
        self.next_due = Some(self.next_due.map_or(at, |old| old.min(at)));
    }
}

/// Stable notification group identifier shared by local and remote presenters.
pub fn group_id(scope: &str, category: Category, group: &str) -> String {
    hex::encode(*digest(
        "dmsg/notification/group/v1",
        &(scope, category, group),
    ))
}

/// Whether a remote-owned item still justifies keeping an active OS notification.
pub fn remote_active(item: &Item, settings: &Settings, runtime: &Runtime, now: u64) -> bool {
    let category = item.category();
    !item.target.local_only()
        && !matches!(item.target, Target::Inbox(_))
        && runtime.settings.enabled
        && settings.enabled
        && settings
            .categories
            .get(&category)
            .is_some_and(|p| p.enabled)
        && item.open
        && !(category == Category::Message && item.unread == Some(0) && !item.unverified)
        && !item.is_muted(now)
        && item.snoozed_until.is_none_or(|until| until <= now)
        && !item.expired(now)
}

fn route_target(item: &Item) -> Target {
    match &item.target {
        Target::Email(None) => Target::Email(item.hint_id.clone()),
        other => other.clone(),
    }
}

/// Prepare local plans. `reserve` durably saves the installation budget before
/// the account transaction; failed storage never permits an unreserved OS call.
pub fn next(
    store: &Store,
    runtime: &mut Runtime,
    context: &Context,
    reserve: impl Fn(&Runtime) -> Result<()>,
) -> Result<Batch> {
    let mut batch = Batch::default();
    let settings = settings(store)?;
    let now = context.now;
    // An item resolved within the interval still paces its group.
    let items = store.open_notification_items(now.saturating_sub(policy::WINDOW_MS))?;
    let by_id: BTreeMap<&str, &Item> = items.iter().map(|item| (item.id.as_str(), item)).collect();
    let mut attempted: BTreeMap<(Category, &str), u64> = BTreeMap::new();
    for item in &items {
        if let Some(at) = item.attempted_at {
            attempted
                .entry((item.category(), &item.group))
                .and_modify(|old| *old = (*old).max(at))
                .or_insert(at);
        }
    }
    let mut retrying = BTreeSet::new();
    let mut presented_at: BTreeMap<String, u64> = BTreeMap::new();
    // OS notifications that stay, with the items that still justify them.
    let mut standing: Vec<(String, BTreeSet<String>)> = Vec::new();
    for mut delivery in store.notification_deliveries()? {
        let shown = !delivery.in_app
            && matches!(
                delivery.result,
                DeliveryResult::Submitted | DeliveryResult::Shown
            );
        let enabled = runtime.settings.enabled
            && settings.enabled
            && settings
                .categories
                .get(&delivery.category)
                .is_some_and(|p| p.enabled);
        let live: BTreeSet<String> = delivery
            .covered
            .iter()
            .filter(|covered| {
                enabled
                    && by_id.get(covered.id.as_str()).is_some_and(|item| {
                        // Older clients grouped sync tasks with approvals.
                        item.category() == delivery.category
                            && justifies(item, covered, shown, &settings, context)
                    })
            })
            .map(|covered| covered.id.clone())
            .collect();
        if live.is_empty() {
            if delivery.result != DeliveryResult::Suppressed {
                batch.remove.push(delivery.system_id.clone());
            }
            store.delete_notification_delivery(&delivery.system_id)?;
            continue;
        }
        presented_at.insert(delivery.system_id.clone(), delivery.attempted_at);
        if !matches!(
            delivery.result,
            DeliveryResult::Pending | DeliveryResult::Failed
        ) {
            if shown {
                standing.push((delivery.system_id, live));
            }
            continue;
        }
        let deadline = delivery
            .covered
            .iter()
            .filter_map(|covered| by_id.get(covered.id.as_str())?.deadline)
            .min();
        let expires = policy::expires_at(delivery.category, delivery.attempted_at, deadline);
        if now >= expires {
            delivery.result = DeliveryResult::Suppressed;
            delivery.next_at = None;
            store.set_notification_delivery(&delivery)?;
            batch.remove.push(delivery.system_id);
            continue;
        }
        retrying.extend(delivery.covered.iter().map(|c| c.id.clone()));
        if !(delivery.category == Category::Security && runtime.settings.security_exception) {
            let quiet = runtime
                .settings
                .paused_until
                .unwrap_or(0)
                .max(context.quiet_until.unwrap_or(0));
            if quiet > now {
                delivery.sound = false;
                delivery.next_at = Some(quiet.min(expires));
                store.set_notification_delivery(&delivery)?;
                batch.due(quiet.min(expires), now);
                continue;
            }
        }
        let Some(at) = delivery.next_at else {
            continue;
        };
        if at > now {
            batch.due(at, now);
            continue;
        }
        if context.foreground != delivery.in_app || (!context.allowed && !context.foreground) {
            delivery.result = DeliveryResult::Suppressed;
            delivery.next_at = None;
            store.set_notification_delivery(&delivery)?;
            batch.remove.push(delivery.system_id);
            continue;
        }
        delivery.sound = false;
        delivery.attempts += 1;
        delivery.next_at = policy::retry_at(delivery.attempts, now, expires);
        store.set_notification_delivery(&delivery)?;
        if let Some(at) = delivery.next_at {
            batch.due(at, now);
        }
        batch.plans.push(delivery);
    }

    let mut lanes: BTreeMap<Lane, BTreeMap<String, Vec<Candidate>>> = BTreeMap::new();
    for original in &items {
        if retrying.contains(&original.id) || matches!(original.target, Target::Inbox(_)) {
            continue;
        }
        let mut item = original.clone();
        let category = item.category();
        let withheld = policy::withheld(&item, runtime, context);
        // The remote owner files every item under its own group.
        let group = if category == Category::Security && !withheld {
            "security".to_string()
        } else {
            item.group.clone()
        };
        let paced = attempted.get(&(category, item.group.as_str())).copied();
        let system_id = group_id(scope(&item, withheld, runtime), category, &group);
        item.attempted_at = item
            .attempted_at
            .max(paced)
            .max(presented_at.get(&system_id).copied());
        match policy::evaluate(&item, &settings, runtime, context) {
            Decision::Present {
                stage,
                sound,
                in_app,
                ..
            } => lanes
                .entry((category, in_app, withheld))
                .or_default()
                .entry(group)
                .or_default()
                .push(Candidate { item, stage, sound }),
            Decision::Wait { until, reason } => {
                if reason == Reason::Quiet && !item.quiet {
                    item.quiet = true;
                    store.set_notification_item(&item)?;
                }
                batch.due(until, now);
            }
            Decision::Keep {
                reason: Reason::Disabled | Reason::Permission,
            } => {
                if !item.quiet {
                    item.quiet = true;
                    store.set_notification_item(&item)?;
                }
            }
            Decision::Keep { .. } | Decision::Remove => {}
        }
    }
    for ((category, in_app, withheld), groups) in lanes {
        let group = match groups.keys().next() {
            Some(only) if groups.len() == 1 => only.clone(),
            _ => "summary".into(),
        };
        let candidates: Vec<Candidate> = groups.into_values().flatten().collect();
        let first = &candidates[0].item;
        // An earlier plan of this pass may have spent the budget.
        let (sound, update) = match policy::evaluate(first, &settings, runtime, context) {
            Decision::Present { sound, update, .. } => (sound, update),
            Decision::Wait { until, .. } => {
                batch.due(until, now);
                continue;
            }
            _ => continue,
        };
        let covered: Vec<_> = candidates
            .iter()
            .map(|candidate| Covered {
                id: candidate.item.id.clone(),
                version: candidate.item.version,
                stage: candidate.stage,
            })
            .collect();
        let system_id = group_id(scope(first, withheld, runtime), category, &group);
        let sound = sound && candidates.iter().any(|candidate| candidate.sound);
        let delivery = Delivery {
            delivery_id: hex::encode(*digest(
                "dmsg/notification/delivery/v1",
                &(
                    &system_id,
                    &covered,
                    candidates
                        .iter()
                        .map(|candidate| candidate.item.snoozed_until)
                        .collect::<Vec<_>>(),
                ),
            )),
            system_id,
            account: first.account.clone(),
            category,
            target: if candidates.len() == 1 {
                route_target(first)
            } else {
                Target::Summary(category)
            },
            covered,
            count: if category == Category::Message {
                candidates.iter().try_fold(0_u64, |count, candidate| {
                    if candidate.item.unverified {
                        None
                    } else {
                        candidate.item.unread.map(|n| count.saturating_add(n))
                    }
                })
            } else {
                Some(candidates.len() as u64)
            },
            sound,
            in_app,
            update,
            attempted_at: now,
            next_at: Some(now.saturating_add(5_000)),
            attempts: 1,
            result: DeliveryResult::Pending,
        };
        if !delivery.in_app {
            runtime.reserve(category, sound, now);
            reserve(runtime)?;
            // A summary replaces the single notifications it now speaks for.
            for (id, live) in &standing {
                if *id != delivery.system_id
                    && live
                        .iter()
                        .all(|id| delivery.covered.iter().any(|covered| covered.id == *id))
                {
                    store.delete_notification_delivery(id)?;
                    batch.remove.push(id.clone());
                }
            }
        }
        store.atomic(|store| {
            for Candidate {
                mut item, stage, ..
            } in candidates
            {
                item.notified = item.version;
                item.stage = item.stage.max(stage);
                item.attempted_at = Some(now);
                item.snoozed_until = None;
                // Quiet covers this reminder; a later phase decides anew.
                item.quiet = false;
                store.set_notification_item(&item)?;
            }
            store.set_notification_delivery(&delivery)
        })?;
        batch.due(now.saturating_add(5_000), now);
        batch.plans.push(delivery);
    }
    batch.remove.sort();
    batch.remove.dedup();
    Ok(batch)
}

/// Whose system group a plan replaces: the remote owner's for a withheld push,
/// so the next push takes its place, and this account's otherwise.
fn scope<'a>(item: &'a Item, withheld: bool, runtime: &'a Runtime) -> &'a str {
    if withheld {
        &runtime.installation
    } else {
        &item.account
    }
}

/// Whether an item still justifies the notification that covered it. A shown
/// message alert stays through newer arrivals until it is read or replaced;
/// in the open app it yields to the application's own unread state.
fn justifies(
    item: &Item,
    covered: &Covered,
    shown: bool,
    settings: &Settings,
    context: &Context,
) -> bool {
    let category = item.category();
    let current = item.version == covered.version
        || (item.version > covered.version
            && match category {
                Category::Security => true,
                Category::Message => shown && !context.foreground,
                _ => false,
            });
    current
        && !matches!(item.target, Target::Inbox(_))
        && item.open
        && !(category == Category::Message && item.unread == Some(0) && !item.unverified)
        && !item.is_muted(context.now)
        && (!matches!(&item.target, Target::AgentMail(agent)
            if !settings.agent_mail.get(agent).copied().unwrap_or(false)))
        && !policy::is_active(&item.account, &item.target, context)
        && item.snoozed_until.is_none()
        && !item.expired(context.now)
}

/// Idempotently settle one platform attempt; never modifies the business state.
pub fn result(
    store: &Store,
    system_id: &str,
    delivery_id: &str,
    result: DeliveryResult,
    now: u64,
) -> Result<()> {
    ensure(
        result != DeliveryResult::Pending,
        Error::InvalidInput("notification result".into()),
    )?;
    let Some(mut delivery) = store.notification_delivery(system_id)? else {
        return Ok(());
    };
    if delivery.delivery_id != delivery_id {
        return Ok(());
    }
    if matches!(
        delivery.result,
        DeliveryResult::Shown | DeliveryResult::Suppressed
    ) {
        return Ok(());
    }
    delivery.result = result;
    delivery.sound = false;
    delivery.next_at = if result == DeliveryResult::Failed {
        policy::retry_at(
            delivery.attempts,
            now,
            policy::expires_at(delivery.category, delivery.attempted_at, None),
        )
    } else {
        None
    };
    store.set_notification_delivery(&delivery)
}
