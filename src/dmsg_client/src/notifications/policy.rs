//! Deterministic two-state policy: no I/O, clocks, locale, platform APIs or business writes.
use super::{Category, Item, PLAN_ACTIONABLE_MS, Runtime, Settings, Target};
use serde::{Deserialize, Serialize};

/// Aggregation window for ordinary messages and approvals.
pub const MERGE_MS: u64 = 3_000;
/// Per-source interval and installation rolling-budget window.
pub const WINDOW_MS: u64 = 60_000;
/// Maximum new message/action OS presentations per installation per window.
pub const BUDGET: usize = 3;
/// How long a foreground host may verify its unlocked account's message hint
/// before the generic in-app hint is shown instead.
pub const VERIFY_MS: u64 = 10_000;

/// Host-verified presentation context. The same timestamp is used for one turn.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Context {
    /// UTC milliseconds read once by the caller.
    pub now: u64,
    /// Native permission permits a request, or the owner opted in on a platform
    /// where permission is system-managed. This is never a delivery guarantee.
    pub allowed: bool,
    /// The application is actually visible, focused, and not concealed or locked.
    pub foreground: bool,
    /// Currently unlocked account shown in the foreground host, if any.
    #[serde(default)]
    pub active_account: Option<String>,
    /// Coarse route currently open in the focused host; suppresses alerts without
    /// advancing `notified` so unread items still alert if the user switches away.
    #[serde(default)]
    pub active_target: Option<Target>,
    /// Current daily quiet interval's UTC end, resolved by the host time zone.
    pub quiet_until: Option<u64>,
    /// Existing system group can be updated without another alert.
    pub can_update: bool,
    /// Mobile shared events have one remote OS owner, so local sync stays in-app.
    pub remote_owner: bool,
    /// Remote system groups whose push reached the open app instead of the OS.
    /// The owner already spent that alert, so this host may present it once.
    #[serde(default)]
    pub withheld: Vec<String>,
    /// Currently unlocked account in this host for bounding unverified message waits.
    #[serde(default)]
    pub unlocked_account: Option<String>,
}

/// Observable policy result; reasons are fixed diagnostic values, not content.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    /// Persist state without presenting.
    Keep {
        /// Fixed suppression reason.
        reason: Reason,
    },
    /// Reevaluate at a bounded deadline or on an earlier state change.
    Wait {
        /// Earliest reevaluation in UTC milliseconds.
        until: u64,
        /// Fixed scheduling reason.
        reason: Reason,
    },
    /// Present fixed text using a platform adapter.
    Present {
        /// Reminder phase covered by this plan.
        stage: u8,
        /// Whether this first attempt may request a sound.
        sound: bool,
        /// Application hint only; no OS API or sound.
        in_app: bool,
        /// Update an existing group silently; unsupported hosts keep the summary.
        update: bool,
    },
    /// Remove the system group best-effort; business audit remains unchanged.
    Remove,
}

/// Closed diagnostic vocabulary shared with the service's policy vectors.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Reason {
    /// Preference or registration is off.
    Disabled,
    /// OS permission has not been granted or cannot be confirmed.
    Permission,
    /// Resource mute applies.
    Muted,
    /// App pause/quiet hours apply.
    Quiet,
    /// The focused route already shows this resource.
    ActiveTarget,
    /// This exact version/phase was already attempted.
    Covered,
    /// Await the short collection window.
    Merge,
    /// Await a rolling budget or source interval.
    Budget,
    /// Await a verified deadline phase or snooze.
    Deadline,
    /// Shared mobile notifications belong to the remote path.
    RemoteOwner,
}

/// Coarse foreground route match; does not mutate `notified` or business read state.
pub fn is_active(account: &str, target: &Target, ctx: &Context) -> bool {
    if !ctx.foreground || ctx.active_account.as_deref() != Some(account) {
        return false;
    }
    let Some(active) = &ctx.active_target else {
        return false;
    };
    match (target, active) {
        (Target::Email(_) | Target::Inbox(_), Target::Email(_) | Target::Inbox(_)) => true,
        (Target::Recovery(_), Target::Recovery(_)) => true,
        (Target::Plan(_), Target::Plan(_)) => true,
        (a, b) => a == b,
    }
}

/// The current or next necessary phase, with its due time and presentation scope.
fn phase(item: &Item, now: u64) -> Option<(u8, u64, bool)> {
    let hour = 3_600_000;
    match item.category() {
        Category::Message => {
            (item.version > item.notified).then_some((1, item.pending_since + MERGE_MS, false))
        }
        Category::Security => {
            let phase = item.deadline.map_or(1, |deadline| {
                if now >= deadline.saturating_sub(hour) {
                    3
                } else if now >= deadline.saturating_sub(24 * hour) {
                    2
                } else {
                    1
                }
            });
            if item.stage < phase {
                return Some((phase, now, false));
            }
            item.deadline.and_then(|deadline| match item.stage {
                1 => Some((2, deadline.saturating_sub(24 * hour), false)),
                2 => Some((3, deadline.saturating_sub(hour), false)),
                _ => None,
            })
        }
        Category::Action => {
            if item.stage == 0 {
                return Some((1, item.pending_since + MERGE_MS, false));
            }
            if item.stage >= 2 {
                return None;
            }
            item.deadline.and_then(|deadline| {
                let margin = 300_000.min(deadline.saturating_sub(item.first_at) / 5);
                let at = deadline.saturating_sub(margin);
                (at >= item
                    .attempted_at
                    .unwrap_or(item.first_at)
                    .saturating_add(WINDOW_MS))
                .then_some((2, at, false))
            })
        }
        Category::Service => item
            .deadline
            .and_then(|deadline| {
                for (stage, days) in [(3, 1), (2, 7), (1, 30)] {
                    let at = deadline.saturating_sub(days * 24 * hour);
                    if now >= at && item.stage < stage {
                        return Some((stage, now, stage < 3));
                    }
                }
                match item.stage {
                    0 => Some((1, deadline.saturating_sub(30 * 24 * hour), true)),
                    1 => Some((2, deadline.saturating_sub(7 * 24 * hour), true)),
                    2 => Some((3, deadline.saturating_sub(24 * hour), false)),
                    _ => None,
                }
            })
            .or_else(|| (item.stage == 0).then_some((1, now, false))),
    }
}

/// Evaluate one verified projection. Callers group compatible plans and persist
/// coverage/budgets before handing anything to a platform.
pub fn evaluate(item: &Item, settings: &Settings, runtime: &Runtime, ctx: &Context) -> Decision {
    let keep = |reason| Decision::Keep { reason };
    let wait = |until, reason| Decision::Wait { until, reason };
    let now = ctx.now;
    let category = item.category();
    if !item.open
        || (category == Category::Message && item.unread == Some(0) && !item.unverified)
        || item.expired(now)
    {
        return Decision::Remove;
    }
    let Some(pref) = settings.categories.get(&category) else {
        return keep(Reason::Disabled);
    };
    if !runtime.settings.enabled || !settings.enabled || !pref.enabled {
        return keep(Reason::Disabled);
    }
    if let Target::AgentMail(agent) = &item.target
        && !settings.agent_mail.get(agent).copied().unwrap_or(false)
    {
        return keep(Reason::Disabled);
    }
    if item.is_muted(now) {
        return keep(Reason::Muted);
    }
    if !ctx.allowed && !ctx.foreground {
        return keep(Reason::Permission);
    }
    if !(category == Category::Security && runtime.settings.security_exception) {
        let until = runtime
            .settings
            .paused_until
            .unwrap_or(0)
            .max(ctx.quiet_until.unwrap_or(0));
        if until > now {
            return wait(until, Reason::Quiet);
        }
    }
    let snoozed = item.snoozed_until.is_some_and(|at| at <= now);
    if let Some(until) = item.snoozed_until.filter(|at| *at > now) {
        return wait(until, Reason::Deadline);
    }
    if is_active(&item.account, &item.target, ctx) {
        return keep(Reason::ActiveTarget);
    }
    let Some((stage, due, only_in_app)) = (if snoozed {
        Some((item.stage.max(1), now, false))
    } else {
        phase(item, now)
    }) else {
        return keep(Reason::Covered);
    };
    let withheld_push = withheld(item, runtime, ctx);
    // The service already waited the merge window before sending a push the
    // open app withheld; leaving the foreground cannot wait another three
    // seconds after the app suspends.
    if due > now && !(withheld_push && category == Category::Message) {
        return wait(
            due,
            if stage == 1 {
                Reason::Merge
            } else {
                Reason::Deadline
            },
        );
    }
    if ctx.remote_owner && !item.target.local_only() && !ctx.foreground && !withheld_push {
        return keep(Reason::RemoteOwner);
    }
    if ctx.foreground
        && category == Category::Message
        && item.unverified
        && ctx.unlocked_account.as_deref() == Some(item.account.as_str())
    {
        let until = item.pending_since.saturating_add(VERIFY_MS);
        if until > now {
            return wait(until, Reason::Merge);
        }
    }
    if only_in_app && !ctx.foreground {
        // An early service reminder belongs to the open app. The background
        // spends nothing and waits for the final stage, which alerts the OS.
        let until = item.deadline.unwrap_or(u64::MAX);
        return wait(until.saturating_sub(PLAN_ACTIONABLE_MS), Reason::Deadline);
    }
    let paced = item
        .attempted_at
        .map(|at| at.saturating_add(WINDOW_MS))
        .filter(|until| now < *until);
    if ctx.foreground {
        // A busy conversation gives one hint per interval, as in the OS.
        if category == Category::Message
            && let Some(until) = paced
        {
            return wait(until, Reason::Budget);
        }
        return Decision::Present {
            stage,
            sound: false,
            in_app: true,
            update: false,
        };
    }
    if matches!(category, Category::Message | Category::Action) {
        if let Some(until) = paced {
            return wait(until, Reason::Budget);
        }
        let times = if category == Category::Message {
            &runtime.messages
        } else {
            &runtime.actions
        };
        let active: Vec<_> = times
            .iter()
            .filter(|at| now < at.saturating_add(WINDOW_MS))
            .collect();
        if active.len() >= BUDGET {
            return wait(
                active
                    .into_iter()
                    .min()
                    .copied()
                    .unwrap_or(now)
                    .saturating_add(WINDOW_MS),
                Reason::Budget,
            );
        }
    }
    let update = category == Category::Security
        && runtime
            .security_at
            .is_some_and(|at| now < at.saturating_add(MERGE_MS));
    if update && !ctx.can_update {
        return wait(
            runtime.security_at.unwrap_or(now).saturating_add(MERGE_MS),
            Reason::Merge,
        );
    }
    let sound = pref.sound
        && !item.quiet
        && !update
        && now >= runtime.quiet_until
        && runtime
            .sound_at
            .is_none_or(|at| now >= at.saturating_add(WINDOW_MS));
    Decision::Present {
        stage,
        sound,
        in_app: false,
        update,
    }
}

/// Whether the open app took this shared item's push instead of the OS.
pub(super) fn withheld(item: &Item, runtime: &Runtime, ctx: &Context) -> bool {
    ctx.remote_owner
        && !ctx.foreground
        && !ctx.withheld.is_empty()
        && !item.target.local_only()
        && [item.group.as_str(), "summary"].iter().any(|group| {
            ctx.withheld.contains(&super::group_id(
                &runtime.installation,
                item.category(),
                group,
            ))
        })
}

/// Provider retry delay, bounded by attempts and TTL; no jitter in the pure core.
pub fn retry_at(attempts: u8, now: u64, expires: u64) -> Option<u64> {
    if attempts >= 12 {
        return None;
    }
    let delay = 5_000_u64
        .saturating_mul(1 << attempts.saturating_sub(1).min(8))
        .min(900_000);
    now.checked_add(delay).filter(|at| *at < expires)
}

/// Maximum provider retention, additionally bounded by a business deadline.
pub fn expires_at(category: Category, now: u64, deadline: Option<u64>) -> u64 {
    let ttl = if matches!(category, Category::Message | Category::Action) {
        3_600_000
    } else {
        86_400_000
    };
    if category == Category::Action {
        deadline.unwrap_or(u64::MAX).min(now.saturating_add(ttl))
    } else {
        now.saturating_add(ttl)
    }
}
