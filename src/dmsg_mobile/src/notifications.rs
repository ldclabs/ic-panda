//! Named native notification operations. Shared policy stays in dmsg_client;
//! native hosts own permission, coarse active route, presentation and navigation.
use super::*;
use dmsg_client::{notifications as notice, now_ms};
use serde_json::json;
use std::sync::atomic::Ordering;

/// How often a notification refresh also reads an account's plan, for its
/// expiry reminders, and what the service supports.
const PLAN_CHECK_MS: u64 = 3_600_000;

#[derive(Clone, uniffi::Record)]
pub struct NotificationPresentationContext {
    pub allowed: bool,
    pub foreground: bool,
    pub quiet_until: Option<u64>,
    pub active_target_json: Option<String>,
    /// System groups whose push reached the open app since it last left the
    /// foreground. Their items may still alert once from this device.
    pub withheld: Vec<String>,
}

#[derive(Clone, Copy, uniffi::Enum)]
pub enum NotificationPresentationResult {
    Submitted,
    Shown,
    Failed,
    Suppressed,
}

fn account(value: &str) -> dmsg_types::Result<dmsg_types::AccountId> {
    value.parse().map_err(|_| dmsg_types::invalid("account"))
}

fn version(value: &str) -> dmsg_types::Result<u64> {
    let result = value
        .parse::<u64>()
        .map_err(|_| dmsg_types::invalid("notification version"))?;
    ensure(
        result.to_string() == value,
        Error::InvalidInput("notification version".into()),
    )?;
    Ok(result)
}

#[uniffi::export]
impl MobileEngine {
    pub async fn notification_preferences(
        &self,
        selected: Option<String>,
    ) -> Result<ObjectSnapshot> {
        self.object(move |c| {
            Box::pin(async move {
                let now = now_ms();
                let runtime = notice::Runtime::load(&c.notification_runtime_path(), now)?;
                let selected = selected
                    .or(c.session_state().account)
                    .map(|a| account(&a))
                    .transpose()?;
                let settings = selected
                    .as_ref()
                    .map(|a| c.with_notification_store(a, notice::settings))
                    .transpose()?;
                let supported = selected
                    .as_ref()
                    .map(|a| c.notification_remote_supported(a))
                    .transpose()?
                    .unwrap_or(false);
                let conflict = selected
                    .as_ref()
                    .map(|a| c.notification_settings_conflict(a))
                    .transpose()?
                    .unwrap_or(false);
                let enabled =
                    runtime.settings.enabled && settings.as_ref().is_some_and(|s| s.enabled);
                let registration_required = selected
                    .as_ref()
                    .map(|a| c.notification_registration_required(a, enabled, now))
                    .transpose()?
                    .unwrap_or(false);
                Ok(json!({
                    "global": runtime.settings, "account": settings,
                    "account_id": selected.map(|a| a.to_string()), "remote_supported": supported,
                    "global_pending_sync": runtime.settings.revision > runtime.remote_revision,
                    "global_conflict": runtime.remote_blocked == Some(runtime.settings.revision),
                    "account_conflict": conflict,
                    "registration_required": registration_required
                }))
            })
        })
        .await
    }

    pub async fn notification_set_global(
        &self,
        expected: u64,
        settings_json: String,
    ) -> Result<ObjectSnapshot> {
        ensure_valid(settings_json.len() <= 65536, "notification settings")?;
        let settings: notice::GlobalSettings = serde_json::from_str(&settings_json)
            .map_err(|_| dmsg_types::invalid("notification settings"))?;
        self.object(move |c| {
            Box::pin(async move {
                let path = c.notification_runtime_path();
                let mut runtime = notice::Runtime::load(&path, now_ms())?;
                runtime.configure(expected, settings)?;
                runtime.save(&path)?;
                Ok(runtime.settings)
            })
        })
        .await
    }

    pub async fn notification_set_account(
        &self,
        selected: String,
        expected: u64,
        settings_json: String,
    ) -> Result<ObjectSnapshot> {
        ensure_valid(settings_json.len() <= 65536, "notification settings")?;
        let settings: notice::Settings = serde_json::from_str(&settings_json)
            .map_err(|_| dmsg_types::invalid("notification settings"))?;
        let selected = account(&selected)?;
        self.object(move |c| {
            Box::pin(async move {
                c.with_notification_store(&selected, |s| notice::configure(s, expected, settings))
            })
        })
        .await
    }

    pub async fn notification_import_legacy(&self, selected: String, enabled: bool) -> Result<()> {
        let selected = account(&selected)?;
        self.host
            .run(move |c| {
                Box::pin(async move {
                    let imported = c
                        .with_notification_store(&selected, |s| {
                            s.meta::<bool>("notification:ios-imported")
                        })?
                        .unwrap_or(false);
                    if imported {
                        return Ok(());
                    }
                    c.with_notification_store(&selected, |s| {
                        let mut settings = notice::settings(s)?;
                        if settings.revision == 0 && enabled {
                            settings.enabled = true;
                            notice::configure(s, 0, settings)?;
                        }
                        s.set_meta("notification:ios-imported", &true)
                    })?;
                    let path = c.notification_runtime_path();
                    let mut runtime = notice::Runtime::load(&path, now_ms())?;
                    if runtime.settings.revision == 0 && enabled {
                        let mut settings = runtime.settings.clone();
                        settings.enabled = true;
                        runtime.configure(0, settings)?;
                        runtime.save(&path)?;
                    }
                    Ok(())
                })
            })
            .await
            .map_err(Into::into)
    }

    pub async fn notification_status(&self) -> Result<ObjectSnapshot> {
        self.object(|c| {
            Box::pin(async {
                let now = now_ms();
                let runtime = notice::Runtime::load(&c.notification_runtime_path(), now)?;
                c.notification_status(&runtime, now)
            })
        })
        .await
    }

    pub async fn notification_items(
        &self,
        selected: String,
        offset: u32,
    ) -> Result<ObjectSnapshot> {
        let selected = account(&selected)?;
        self.object(move |c| {
            Box::pin(async move {
                let now = now_ms();
                c.with_notification_store(&selected, |s| notice::list(s, offset as usize, 100, now))
            })
        })
        .await
    }

    pub async fn notification_reference(
        &self,
        selected: String,
        target_json: String,
    ) -> Result<ObjectSnapshot> {
        let selected = account(&selected)?;
        let target: notice::Target = serde_json::from_str(&target_json)
            .map_err(|_| dmsg_types::invalid("notification target"))?;
        self.object(move |c| {
            Box::pin(async move {
                c.with_notification_store(&selected, |s| {
                    s.notification_item(&notice::item_id(&selected.to_string(), &target))
                })
            })
        })
        .await
    }

    pub async fn notification_snooze(
        &self,
        selected: String,
        id: String,
        expected_version: String,
        until: Option<u64>,
    ) -> Result<()> {
        let selected = account(&selected)?;
        let expected_version = version(&expected_version)?;
        self.host
            .run(move |c| {
                Box::pin(async move {
                    c.with_notification_store(&selected, |s| {
                        notice::snooze(s, &id, expected_version, until, now_ms())
                    })
                })
            })
            .await
            .map_err(Into::into)
    }

    pub async fn notification_register_apple(
        &self,
        installation: String,
        revision: u64,
        language: String,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                notice::refresh_capabilities(h).await?;
                let context = notice::remote::register(
                    h,
                    &language,
                    Some(notice::remote::AppleRegistration {
                        installation,
                        revision,
                    }),
                )
                .await?;
                if let Some(context) = &context {
                    notice::remote::sync_settings(h, context).await?;
                    notice::preferences::sync(h, context).await?;
                }
                Ok(context)
            })
        })
        .await
    }

    pub async fn notification_refresh(&self) -> Result<ObjectSnapshot> {
        let plan_checked = self.plan_checked.clone();
        let reconciled = self.reconciled.clone();
        self.held_object(move |h| {
            Box::pin(async move {
                let (session, generation) = h
                    .with(|c| Ok((c.session_state(), c.session_generation())))
                    .await?;
                // Every later change projects itself, so an unlock rebuilds once.
                if session.unlocked_account().is_some()
                    && reconciled.load(Ordering::Relaxed) != generation + 1
                {
                    h.with(|c| {
                        ensure(c.session_generation() == generation, Error::Locked)?;
                        c.reconcile_notifications(now_ms())
                    })
                    .await?;
                    reconciled.store(generation + 1, Ordering::Relaxed);
                }
                let contexts = h.with(|c| c.notification_receivers()).await?;
                let mut changed = false;
                for context in &contexts {
                    for _ in 0..3 {
                        let Ok(received) = notice::remote::receive_feed(h, context).await else {
                            break;
                        };
                        changed |= received.changed;
                        if !received.more {
                            break;
                        }
                    }
                }
                // The feed is what the owner waits for; upkeep follows it.
                let _ = notice::remote::revoke_retired(h).await;
                if let Some(account) = session.unlocked_account() {
                    if let Some(context) = contexts.iter().find(|c| c.account == account) {
                        let _ = notice::remote::sync_settings(h, context).await;
                        let _ = notice::preferences::sync(h, context).await;
                        let _ = notice::remote::sync_snoozes(h, context).await;
                        let _ = notice::remote::sync_recovery(h, context).await;
                    }
                    let _ = dmsg_client::wallet::refresh_notifications(h).await;
                    let now = now_ms();
                    let due = {
                        let mut checked = plan_checked.lock().unwrap();
                        // Each account keeps its own answers, so another one's
                        // recent check cannot stand in for them.
                        let due = checked.as_ref().is_none_or(|(last, at)| {
                            last != account || now >= at.saturating_add(PLAN_CHECK_MS)
                        });
                        if due {
                            *checked = Some((account.to_string(), now));
                        }
                        due
                    };
                    if due {
                        let _ = notice::refresh_capabilities(h).await;
                        let _ = dmsg_client::commerce::plan_status(h, false).await;
                    }
                }
                let email_pending = if session.unlocked_account().is_some() {
                    let _ = h.with(|c| c.notification_health(now_ms())).await;
                    h.with(|c| {
                        Ok(c.session_state().unlocked_account().is_some()
                            && c.notification_email_feed_pending()?.is_some())
                    })
                    .await
                    .unwrap_or(false)
                } else {
                    false
                };
                Ok(json!({"changed": changed, "email_pending": email_pending}))
            })
        })
        .await
    }

    pub async fn notification_next(
        &self,
        context: NotificationPresentationContext,
    ) -> Result<ObjectSnapshot> {
        let parsed_target = match context.active_target_json {
            Some(raw) => {
                ensure_valid(raw.len() <= 2048, "notification target")?;
                Some(
                    serde_json::from_str::<notice::Target>(&raw)
                        .map_err(|_| dmsg_types::invalid("notification target"))?,
                )
            }
            None => None,
        };
        ensure_valid(
            context.withheld.len() <= 256
                && context
                    .withheld
                    .iter()
                    .all(|id| dmsg_client::channel_log::is_hash(id)),
            "withheld notifications",
        )?;
        self.object(move |c| {
            Box::pin(async move {
                let now = now_ms();
                let path = c.notification_runtime_path();
                let mut runtime = notice::Runtime::load(&path, now)?;
                let unlocked = c.session_state().unlocked_account().map(str::to_string);
                let active_account = if context.foreground {
                    unlocked.clone()
                } else {
                    None
                };
                let active_target = if active_account.is_some() {
                    parsed_target
                } else {
                    None
                };
                let context = notice::policy::Context {
                    now,
                    allowed: context.allowed,
                    foreground: context.foreground,
                    active_account,
                    active_target,
                    quiet_until: context.quiet_until,
                    remote_owner: true,
                    withheld: context.withheld,
                    unlocked_account: unlocked,
                    ..Default::default()
                };
                let mut all = notice::Batch {
                    remove: std::mem::take(&mut runtime.removals),
                    next_due: c.notification_health(now)?,
                    ..Default::default()
                };
                if !all.remove.is_empty() {
                    runtime.save(&path)?;
                }
                c.each_notification_store(|_, s| {
                    let batch = notice::next(s, &mut runtime, &context, |r| r.save(&path))?;
                    all.plans.extend(batch.plans);
                    all.remove.extend(batch.remove);
                    if let Some(at) = batch.next_due {
                        all.next_due = Some(all.next_due.map_or(at, |old| old.min(at)));
                    }
                    Ok(())
                })?;
                all.remove.sort();
                all.remove.dedup();
                let mut batch = serde_json::to_value(all).map_err(|_| Error::IntegrityFailed)?;
                batch["remote_remove_before"] =
                    json!(notice::remote::remote_removals(c, &runtime, now)?);
                Ok(batch)
            })
        })
        .await
    }

    pub async fn notification_result(
        &self,
        selected: String,
        system_id: String,
        delivery_id: String,
        result: NotificationPresentationResult,
    ) -> Result<()> {
        let selected = account(&selected)?;
        let result = match result {
            NotificationPresentationResult::Submitted => notice::DeliveryResult::Submitted,
            NotificationPresentationResult::Shown => notice::DeliveryResult::Shown,
            NotificationPresentationResult::Failed => notice::DeliveryResult::Failed,
            NotificationPresentationResult::Suppressed => notice::DeliveryResult::Suppressed,
        };
        self.host
            .run(move |c| {
                Box::pin(async move {
                    c.with_notification_store(&selected, |s| {
                        notice::result(s, &system_id, &delivery_id, result, now_ms())
                    })
                })
            })
            .await
            .map_err(Into::into)
    }

    pub async fn notification_resolve(&self, route: String) -> Result<ObjectSnapshot> {
        ensure_valid(route.len() <= 160, "notification route")?;
        self.held_object(move |h| {
            Box::pin(async move {
                if let Some(local) = route.strip_prefix("local:") {
                    ensure(dmsg_client::channel_log::is_hash(local), Error::InvalidInput("notification route".into()))?;
                    return h.with(|c| {
                        for account_ref in c.notification_accounts()? {
                            let plan = c.with_notification_store(&account(&account_ref.account)?, |s| {
                                Ok(s.notification_deliveries()?.into_iter().find(|p| p.system_id == local))
                            })?;
                            if let Some(plan) = plan {
                                return Ok(json!({"account":plan.account,"target":plan.target,"ended":plan.result == notice::DeliveryResult::Suppressed}));
                            }
                        }
                        Err(Error::NotFound)
                    }).await;
                }
                let contexts = h.with(|c| c.notification_receivers()).await?;
                for context in contexts {
                    if !route.starts_with(&context.installation) { continue; }
                    match notice::remote::resolve(h, &context, &route).await {
                        Ok(value) => return Ok(value),
                        Err(Error::Forbidden | Error::AuthRequired | Error::NotFound | Error::DeviceNotApproved) => {},
                        Err(error) => return Err(error),
                    }
                }
                Err(Error::NotFound)
            })
        }).await
    }

    pub async fn channel_mute_until(
        &self,
        channel: String,
        until: Option<u64>,
    ) -> Result<ObjectSnapshot> {
        self.object(move |c| Box::pin(async move { c.channel_notification_mute(&channel, until) }))
            .await
    }
}
