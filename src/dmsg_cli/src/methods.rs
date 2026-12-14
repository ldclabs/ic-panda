//! The daemon methods of channels, the inbox, the payer, plans and names
//! (plan W5). Payments, checkouts and name operations become approval
//! requests: only a person answers them, in the desktop approval window or
//! at an interactive terminal.

use crate::daemon::{Daemon, SyncTrigger};
use crate::params::{absolute, account, number, optional, parse, source, text, to_json};
use dmsg_client::{
    Client,
    channel::{self, Draft, Invitation, MessageRef, OwnerTransfer, Sponsor},
    channel_log::{Action, ChannelType, Role},
    commerce, handle,
    hold::{Hold, Unlocked},
    inbox::{self, PolicyInput},
    payer,
};
use dmsg_types::{Error, Result, integration::SettlementMethod};
use serde_json::{Value, json};

/// The methods this module serves.
pub(crate) const METHODS: [&str; 114] = [
    "email/can_queue",
    "email/job_draft",
    "email/return_draft",
    "email/automation",
    "email/job_action",
    "vault/draft_get",
    "channel/composer_get",
    "email/queue",
    "email/outbox",
    "email/cancel_queued",
    "vault/draft_list",
    "vault/draft_save",
    "vault/draft_discard",
    "vault/draft_commit",
    "email/editor_checkpoint_get",
    "email/editor_checkpoint_save",
    "channel/composers",
    "channel/composer_save",
    "channel/composer_queue",
    "channel/deliver",
    "search/global",
    "feedback/get",
    "feedback/save",
    "feedback/send",
    "feedback/edit",
    "feedback/clear",
    "channel/avatar",
    "channel/list",
    "channel/show",
    "channel/pq_status",
    "channel/delete_legacy_draft",
    "channel/create",
    "channel/invite",
    "channel/join",
    "channel/control",
    "channel/leave",
    "channel/rotate",
    "channel/rekey",
    "channel/send",
    "channel/queue",
    "channel/send_file",
    "channel/sync",
    "channel/catch_up",
    "channel/messages",
    "channel/message_page",
    "channel/messages_around",
    "channel/messages_after",
    "channel/earlier",
    "channel/download",
    "channel/history",
    "channel/owner_propose",
    "channel/owner_accept",
    "channel/owner_commit",
    "channel/sponsor_propose",
    "channel/sponsor_accept",
    "channel/sponsor_commit",
    "channel/reactivate",
    "channel/pending",
    "channel/resume",
    "channel/outbox",
    "channel/discard",
    "channel/mark",
    "channel/draft",
    "channel/settings",
    "channel/search",
    "channel/search_rich",
    "channel/search_all",
    "channel/search_list",
    "channel/hide",
    "channel/preview",
    "channel/attachments",
    "channel/sponsor_cancel",
    "channel/names",
    "channel/receipts",
    "inbox/policy",
    "inbox/configure",
    "inbox/send",
    "inbox/order",
    "inbox/outgoing",
    "inbox/list",
    "inbox/search",
    "inbox/status",
    "inbox/mark",
    "payer/use",
    "payer/balance",
    "payer/status",
    "plan/promo_preview",
    "plan/redeem",
    "plan/guest_pass",
    "plan/promo_history",
    "plan/catalog",
    "plan/status",
    "plan/assets",
    "plan/quote",
    "plan/checkout",
    "plan/advance",
    "plan/order",
    "plan/checkouts",
    "plan/cancel",
    "plan/reconcile",
    "plan/refund",
    "plan/refund_quote",
    "plan/panda",
    "plan/notice_ack",
    "plan/discard",
    "plan/stripe_status",
    "plan/stripe_checkout",
    "plan/stripe_portal",
    "plan/stripe_sync",
    "handle/resolve",
    "handle/price",
    "handle/mine",
    "handle/claim",
    "handle/register",
];

/// The events a method's success announces.
pub(crate) fn events_of(method: &str) -> &'static [&'static str] {
    match method {
        "channel/list"
        | "channel/show"
        | "channel/pq_status"
        | "channel/messages"
        | "channel/message_page"
        | "channel/messages_around"
        | "channel/messages_after"
        | "channel/pending"
        | "channel/outbox"
        | "channel/search"
        | "channel/search_rich"
        | "channel/search_all"
        | "channel/search_list"
        | "channel/preview"
        | "channel/attachments"
        | "channel/names"
        | "channel/avatar"
        | "channel/receipts"
        | "channel/catch_up"
        | "channel/composers"
        | "channel/composer_get"
        | "channel/composer_save"
        | "channel/draft"
        | "inbox/search"
        | "search/global" => &[],
        // A read position moves only counts, which the views keep themselves.
        "channel/mark" => &["channel/read"],
        m if m.starts_with("channel/") => &["channel/changed"],
        "inbox/configure" | "inbox/send" | "inbox/mark" => &["inbox/changed"],
        "vault/draft_commit" => &["vault/changed"],
        "email/queue"
        | "email/return_draft"
        | "email/cancel_queued"
        | "email/job_action"
        | "email/automation" => &["email/changed"],
        "feedback/send" => &["email/changed"],
        "plan/checkout" | "plan/advance" | "handle/claim" | "handle/register" => {
            &["approval/changed"]
        }
        _ => &[],
    }
}

impl Daemon {
    /// Run one of [`METHODS`].
    pub(crate) async fn call_more(&self, method: &str, params: &Value) -> Result<Value> {
        let id = || text(params, "id");
        // These wait on the relay and the IC without the client.
        let h = self.hold();
        if matches!(
            method,
            "email/queue"
                | "email/can_queue"
                | "email/job_draft"
                | "email/return_draft"
                | "email/automation"
                | "email/job_action"
                | "channel/composer_get"
                | "vault/draft_get"
                | "email/outbox"
                | "email/cancel_queued"
                | "vault/draft_list"
                | "vault/draft_save"
                | "vault/draft_discard"
                | "vault/draft_commit"
                | "email/editor_checkpoint_get"
                | "email/editor_checkpoint_save"
                | "channel/composers"
                | "channel/composer_save"
                | "channel/composer_queue"
                | "channel/deliver"
        ) {
            if method == "channel/deliver" {
                let bound = Unlocked::new(&h).await?;
                let channel = id()?;
                let message = text(params, "message_id")?;
                let _channel = self.turn(&format!("delivery:{channel}")).await;
                let _turn = self.message_turn(Some(&message)).await;
                bound.with(|c| self.check_editor_session(c, params)).await?;
                return dmsg_client::outbox::send(&bound, &channel, &message).await;
            }
            return h
                .with(|c| {
                    self.check_editor_session(c, params)?;
                    match method {
                        "email/can_queue" => Ok(c.can_queue_email(&parse(params, "input")?)?.into()),
                        "email/job_draft" => c.queued_email_draft(&id()?),
                        "email/return_draft" => {
                            c.return_email_to_editor(&id()?, number(params, "revision")?, &params["draft"])?;
                            Ok(Value::Null)
                        }
                        "email/queue" => {
                            let result = c.queue_email(
                                parse(params, "input")?,
                                &text(params, "draft")?,
                                number(params, "revision")?,
                            )?;
                            if let Some(id) = result["id"].as_str() {
                                self.notifications.request_mail(c.session_generation(), id);
                            }
                            Ok(result)
                        }
                        "email/outbox" => c.email_outbox(),
                        "email/automation" => {
                            let flags = c.set_mail_automation(&text(params, "feature")?, parse(params, "enabled")?)?;
                            if self.automatic_sync() { self.notifications.email.notify_one(); }
                            Ok(to_json(&flags))
                        }
                        "email/job_action" => {
                            let action = text(params, "action")?;
                            if let Some(token) = c.mail_job_action(&id()?, &action)? {
                                self.notifications.request_mail(c.session_generation(), &token);
                            }
                            Ok(Value::Null)
                        }
                        "email/cancel_queued" => {
                            c.cancel_queued_email(&id()?)?;
                            Ok(Value::Null)
                        }
                        "email/editor_checkpoint_get" => Ok(to_json(&c.email_editor_checkpoint()?)),
                        "email/editor_checkpoint_save" => {
                            c.save_email_editor_checkpoint(
                                number(params, "revision")?,
                                &text(params, "state")?,
                            )?;
                            Ok(Value::Null)
                        }
                        "vault/draft_list" => Ok(Value::Array(c.vault_drafts()?.into_iter().map(|d| json!({
                            "id":d.id,"item_id":d.item_id,"revision":d.revision,"active":d.active
                        })).collect())),
                        "vault/draft_get" => Ok(to_json(&c.vault_draft(&id()?)?)),
                        "vault/draft_save" => {
                            Ok(c.checkpoint_vault_draft(&parse(params, "draft")?)?.into())
                        }
                        "vault/draft_discard" => {
                            c.discard_vault_draft(&id()?)?;
                            Ok(Value::Null)
                        }
                        "vault/draft_commit" => Ok(to_json(
                            &c.commit_vault_draft(
                                &parse(params, "draft")?,
                                &text(params, "type")?,
                                &parse(params, "changes")?,
                            )?
                            .masked(false),
                        )),
                        "channel/composers" => Ok(Value::Array(c.message_composers()?.iter()
                            .map(|row| json!({"channel":row["channel"]})).collect())),
                        "channel/composer_get" => Ok(to_json(&c.message_composer(&id()?)?)),
                        "channel/composer_save" => Ok(c
                            .save_stamped_composer(
                                &id()?,
                                &parse(params, "draft")?,
                                &parse(params, "stamp")?,
                            )?
                            .into()),
                        "channel/composer_queue" => {
                            let ids = c.queue_stamped_composer(
                                &id()?,
                                &parse(params, "draft")?,
                                &parse(params, "stamp")?,
                            )?;
                            if self.automatic_sync() { self.deliveries.notify_one(); }
                            Ok(to_json(&ids))
                        }
                        _ => Err(Error::NotFound),
                    }
                })
                .await;
        }
        if method == "search/global" {
            let scopes: Vec<String> = params
                .get("scopes")
                .and_then(|v| serde_json::from_value(v.clone()).ok())
                .unwrap_or_default();
            let req = dmsg_client::search::GlobalSearchRequest {
                query: params["query"].as_str().unwrap_or_default().to_string(),
                scopes,
                limit: params["limit"].as_u64().map(|n| n as usize),
            };
            return Ok(to_json(
                &dmsg_client::search::global_search(&h, &req).await?,
            ));
        }
        if method.starts_with("feedback/") {
            let h = Unlocked::new(&h).await?;
            let owner = account(params, "account")?;
            let _turn = self.turn("feedback").await;
            h.with(|c| {
                dmsg_types::ensure(
                    c.session_state().account.as_deref() == Some(owner.to_string().as_str()),
                    Error::Locked,
                )
            })
            .await?;
            return match method {
                "feedback/get" => h.with(|c| Ok(to_json(&c.feedback()?))).await,
                "feedback/save" => {
                    let files: Vec<String> = serde_json::from_value(params["files"].clone())
                        .map_err(|_| dmsg_types::invalid("files"))?;
                    h.with(|c| {
                        Ok(to_json(&c.save_feedback(
                            &id()?,
                            number(params, "revision")?,
                            &text(params, "text")?,
                            &text(params, "context")?,
                            &files,
                        )?))
                    })
                    .await
                }
                "feedback/send" => {
                    let saved =
                        dmsg_client::feedback::send(&h, &id()?, number(params, "revision")?)
                            .await?;
                    // The normal sync pass publishes the reply key after its vault record is synced.
                    self.request_content_sync();
                    Ok(to_json(&saved))
                }
                "feedback/edit" => h.with(|c| Ok(to_json(&c.edit_feedback(&id()?)?))).await,
                "feedback/clear" => {
                    h.with(|c| {
                        c.clear_feedback(&id()?, number(params, "revision")?)?;
                        Ok(Value::Null)
                    })
                    .await
                }
                _ => Err(Error::NotFound),
            };
        }
        match method {
            "channel/pq_status" => {
                return channel::channel_pq_status(&h, &id()?).await;
            }
            "channel/avatar" => {
                let url = text(params, "avatar_url")?;
                let bound = Unlocked::new(&h).await?;
                let session = bound.with(|c| c.display_session()).await?;
                let bound = dmsg_client::display::Scoped {
                    inner: &bound,
                    session,
                };
                let image = if params["refresh"] != true {
                    bound.with(|c| c.participant_avatar_cached(&url)).await?
                } else {
                    let _turn = self.turn(&format!("participant-avatar:{url}")).await;
                    dmsg_client::display::participant_avatar_limited(
                        &bound,
                        &url,
                        Some(&self.display.avatar_downloads),
                    )
                    .await?
                };
                return Ok(image.map_or(Value::Null, |image| {
                    crate::display::image(&image.mime, &image.bytes)
                }));
            }
            "channel/invite" => {
                let role = match params["role"].as_str().unwrap_or("member") {
                    "member" => Role::Member,
                    "publisher" => Role::Publisher,
                    _ => return Err(Error::InvalidInput("role".into())),
                };
                let channel = id()?;
                h.with(|c| Ok(c.session_state())).await?;
                let _turn = self.turn(&format!("channel-control:{channel}")).await;
                return Ok(to_json(
                    &channel::invite(&h, &channel, &account(params, "account")?, role).await?,
                ));
            }
            "channel/rotate" | "channel/rekey" => {
                let channel = id()?;
                h.with(|c| Ok(c.session_state())).await?;
                let _turn = self.turn(&format!("channel-control:{channel}")).await;
                let view = if method == "channel/rekey" {
                    channel::rekey(&h, &channel).await?
                } else {
                    channel::rotate(&h, &channel).await?
                };
                return Ok(to_json(&view));
            }
            "channel/sync" => {
                let backfill = params["backfill"].as_bool().unwrap_or(false);
                let recent = params["recent"] == true && !backfill;
                let id = id()?;
                let bound = Unlocked::new(&h).await?;
                let requested = dmsg_client::now_ms();
                let _turn = self.turn(&format!("channel-read:{id}")).await;
                if !backfill
                    && bound
                        .with(|c| {
                            Ok(c.channel_observed(&id)?.is_some_and(|at| at >= requested)
                                && (recent || c.channel_view(&id)?.history_before.is_none()))
                        })
                        .await?
                {
                    return bound
                        .with(|c| {
                            let view = c.channel_view(&id)?;
                            Ok(json!({"through":if recent {view.latest_cursor} else {view.message_cursor},"received":0}))
                        })
                        .await;
                }
                let result = if recent {
                    channel::sync_recent(&bound, &id).await
                } else {
                    channel::sync_messages(&bound, &id, backfill).await
                };
                // A failed later page can still have committed earlier messages.
                if result.is_err() {
                    self.emit("channel/changed", json!({"id":id}));
                }
                if result.is_ok() {
                    self.hint_channel(&id);
                }
                return Ok(to_json(&result?));
            }
            "channel/catch_up" => return crate::channels::catch_up(self, &id()?).await,
            "channel/messages_after" => {
                let id = id()?;
                let after = number(params, "after")?;
                let limit = params["limit"].as_u64().unwrap_or(100).clamp(1, 500) as usize;
                let bound = Unlocked::new(&h).await?;
                let _turn = self.turn(&format!("channel-read:{id}")).await;
                return Ok(to_json(
                    &channel::newer_messages(&bound, &id, after, limit).await?,
                ));
            }
            "channel/earlier" => {
                let id = id()?;
                let bound = Unlocked::new(&h).await?;
                let _turn = self.turn(&format!("channel-read:{id}")).await;
                let before = number(params, "before")?;
                let limit = params["limit"].as_u64().unwrap_or(100).min(1000) as usize;
                return Ok(to_json(
                    &channel::earlier_messages(&bound, &id, before, limit).await?,
                ));
            }
            "channel/send" => {
                let message_id = params["message_id"].as_str();
                let channel = id()?;
                let _channel = self.turn(&format!("delivery:{channel}")).await;
                let _turn = self.message_turn(message_id).await;
                let result = channel::send(&h, &channel, &draft(params)?, message_id).await;
                self.hint_channel(&channel);
                return result;
            }
            "channel/send_file" => {
                let message_id = params["message_id"].as_str();
                let channel = id()?;
                let _channel = self.turn(&format!("delivery:{channel}")).await;
                let _turn = self.message_turn(message_id).await;
                let result = channel::send_file(
                    &h,
                    &channel,
                    &text(params, "file")?,
                    params["version"].as_str(),
                    &draft(params)?,
                    message_id,
                )
                .await;
                self.hint_channel(&channel);
                return result;
            }
            "channel/download" => {
                let seq = number(params, "seq")?;
                let manifest =
                    channel::download(&h, &id()?, seq, &absolute(params, "path")?).await?;
                return Ok(to_json(&manifest.public()));
            }
            "channel/mark" => {
                let channel = id()?;
                let through = number(params, "through")?;
                let view = self.client().lock().await.channel_mark(&channel, through)?;
                // A read receipt only when the account says so (C04). The
                // mark is kept either way, and the next one carries the
                // receipt a lost one left behind. The channel loop tells this
                // account's other devices either way.
                if params["receipt"] == true {
                    let _ = dmsg_client::channel::report_cursor(
                        &self.hold(),
                        &channel,
                        Some(view.read),
                    )
                    .await;
                }
                return Ok(to_json(&view));
            }
            "channel/names" => {
                let accounts: Vec<String> = parse(params, "accounts")?;
                return crate::channels::names(self, &accounts).await;
            }
            "channel/preview" => {
                return channel::preview_image(&h, &id()?, number(params, "seq")?).await;
            }
            "channel/receipts" => {
                let channel = id()?;
                return h.send(|c| c.channel_receipts_request(&channel)).await;
            }
            "inbox/status" => return h.with(|c| c.inbox_observation()).await,
            "inbox/list" => {
                let cached = |c: &Client| {
                    let mut letters = c.inbox_cached()?;
                    if params["exclude_blocked"] == true {
                        let blocked: std::collections::BTreeSet<_> =
                            c.blocked_accounts()?.into_iter().collect();
                        letters.retain(|letter| !blocked.contains(&letter.sender));
                    }
                    Ok(to_json(&letters))
                };
                if params["refresh"] == false {
                    return h.with(|c| cached(c)).await;
                }
                let bound = Unlocked::new(&h).await?;
                let requested = dmsg_client::now_ms();
                let _turn = self.turn("inbox/read").await;
                if bound
                    .with(|c| {
                        Ok(c.inbox_observation()?["observed_at_ms"]
                            .as_u64()
                            .is_some_and(|at| at >= requested))
                    })
                    .await?
                {
                    return bound.with(|c| cached(c)).await;
                }
                let report = match inbox::sync_all(&bound).await {
                    Err(Error::RecoveryIncomplete) => {
                        let generation = bound.with(|c| Ok(c.session_generation())).await?;
                        self.sync_pass(SyncTrigger::Inbox, Some(generation)).await?;
                        // Recheck the original session before receiving a late result.
                        bound.with(|_| Ok(())).await?;
                        inbox::sync_all(&bound).await?
                    }
                    result => result?,
                };
                if !report.changed.is_empty() {
                    self.emit("inbox/changed", Value::Null);
                }
                return bound.with(|c| cached(c)).await;
            }
            "inbox/policy" => {
                if params["refresh"] == false {
                    return h
                        .with(|c| Ok(c.inbox_cached_policy()?.unwrap_or(Value::Null)))
                        .await;
                }
                h.with(|c| Ok(c.session_state())).await?;
                let _turn = self.turn("inbox/policy").await;
                return Ok(inbox::policy(&h).await?.unwrap_or(Value::Null));
            }
            "inbox/configure" => {
                let input: PolicyInput = serde_json::from_value(params.clone())
                    .map_err(|e| Error::InvalidInput(format!("policy: {e}")))?;
                h.with(|c| Ok(c.session_state())).await?;
                let _turn = self.turn("inbox/policy").await;
                return inbox::configure(&h, &input).await;
            }
            "inbox/send" => {
                let order = params["order"].as_str().map_or_else(
                    || hex::encode(dmsg_client::crypto::random_id()),
                    str::to_string,
                );
                h.with(|c| Ok(c.session_state())).await?;
                let _turn = self.turn(&format!("inbox-send:{order}")).await;
                return inbox::send(
                    &h,
                    &account(params, "recipient")?,
                    &text(params, "text")?,
                    Some(&order),
                    params["invitation"].as_str(),
                )
                .await;
            }
            "inbox/order" => {
                return inbox::order(&h, &account(params, "recipient")?, &text(params, "order")?)
                    .await;
            }
            "inbox/mark" => {
                let order = text(params, "order")?;
                let archived = params["archived"].as_bool().unwrap_or(false);
                return inbox::mark_contact(
                    &h,
                    &order,
                    params["read"].as_bool().unwrap_or(true),
                    archived,
                    params["reopen_contact"].as_bool().unwrap_or(archived),
                )
                .await;
            }
            "plan/quote" => {
                let h = Unlocked::new(&h).await?;
                let method = match params["method"].as_str().unwrap_or("cash") {
                    "cash" | "Cash" => SettlementMethod::Cash,
                    "panda" | "Panda" => SettlementMethod::Panda,
                    _ => return Err(Error::InvalidInput("method".into())),
                };
                return Ok(commerce::plan_quote(
                    &h,
                    &text(params, "sku")?,
                    method,
                    &text(params, "selection")?,
                )
                .await?
                .view());
            }
            "plan/checkout" | "plan/advance" => {
                let h = Unlocked::new(&h).await?;
                let id = id()?;
                let _turn = self.turn(&format!("checkout:{id}")).await;
                return commerce::checkout_request(
                    &h,
                    source(params)?,
                    &id,
                    method == "plan/advance",
                )
                .await;
            }
            "plan/promo_preview" | "plan/redeem" | "plan/guest_pass" | "plan/promo_history" => {
                let action = match method {
                    "plan/promo_preview" => "preview",
                    "plan/redeem" => "redeem",
                    "plan/guest_pass" => "guest-passes",
                    _ => "history",
                };
                let request = if params["request_id"].is_null() {
                    dmsg_types::Hash::new(dmsg_client::crypto::random_id())
                } else {
                    crate::params::hash(params, "request_id")?
                };
                let account = params["account"].as_str();
                if action == "redeem" && account.is_none() {
                    return Err(Error::InvalidInput("confirmed account".into()));
                }
                let replace_slot = if params["replace_slot"].is_null() {
                    None
                } else {
                    Some(
                        params["replace_slot"]
                            .as_u64()
                            .filter(|&slot| slot > 0)
                            .ok_or_else(|| Error::InvalidInput("replace_slot".into()))?,
                    )
                };
                return commerce::promo(
                    &h,
                    action,
                    params["code"].as_str().unwrap_or_default(),
                    &request,
                    account,
                    replace_slot,
                )
                .await;
            }
            "plan/catalog" => return commerce::catalog_display(&h).await,
            "plan/status" => {
                let refresh = params["refresh"].as_bool().unwrap_or(true);
                return commerce::plan_status(&h, refresh).await;
            }
            "plan/assets" => return commerce::plan_assets(&h).await,
            "plan/order" => return commerce::plan_order_view(&h, &id()?).await,
            "plan/cancel" => return commerce::plan_cancel(&h, &id()?).await,
            "plan/reconcile" => return commerce::plan_reconcile(&h, &id()?).await,
            "plan/refund" => {
                let blocks: Vec<u64> = parse(params, "blocks")?;
                return commerce::plan_refund(&h, &id()?, &blocks).await;
            }
            "plan/refund_quote" => return commerce::plan_refund_quote(&h, &id()?).await,
            "plan/panda" => return commerce::plan_panda(&h).await,
            "plan/notice_ack" => return commerce::notice_ack(&h, &id()?).await,
            "plan/stripe_status" => return commerce::stripe_status(&h).await,
            "plan/stripe_checkout" => {
                let request = if params["request_id"].is_null() {
                    dmsg_types::Hash::new(dmsg_client::crypto::random_id())
                } else {
                    crate::params::hash(params, "request_id")?
                };
                let plan = text(params, "plan")?;
                let interval = params["interval"].as_str().unwrap_or("Year");
                let mode = params["mode"].as_str().unwrap_or("immediate");
                return commerce::stripe_checkout(&h, &plan, interval, mode, &request).await;
            }
            "plan/stripe_portal" => {
                let request = if params["request_id"].is_null() {
                    dmsg_types::Hash::new(dmsg_client::crypto::random_id())
                } else {
                    crate::params::hash(params, "request_id")?
                };
                let flow = params["flow"].as_str().unwrap_or("manage");
                return commerce::stripe_portal(&h, flow, &request).await;
            }
            "plan/stripe_sync" => {
                let request = if params["request_id"].is_null() {
                    dmsg_types::Hash::new(dmsg_client::crypto::random_id())
                } else {
                    crate::params::hash(params, "request_id")?
                };
                return commerce::stripe_sync(&h, &request).await;
            }
            "payer/balance" => {
                let ledger = candid::Principal::from_text(text(params, "ledger")?)
                    .map_err(|_| Error::InvalidInput("ledger".into()))?;
                return payer::payer_balance(&h, ledger).await;
            }
            "payer/status" => return payer::payer_status(&h).await,
            "handle/resolve" => {
                let record = handle::resolve(&h, &text(params, "name")?).await?;
                return Ok(record.map_or(Value::Null, |r| {
                    json!({"name": r.handle, "display_handle": r.display_handle.as_ref().unwrap_or(&r.handle), "account": r.owner_account.to_string(), "version": r.version})
                }));
            }
            "handle/price" => return handle::price_view(&h, &text(params, "name")?).await,
            "handle/mine" => return Ok(Value::Array(handle::mine(&h).await?)),
            "handle/register" | "handle/claim" => {
                let h = Unlocked::new(&h).await?;
                let name = text(params, "name")?;
                let job = if method == "handle/register" {
                    handle::register_prepare(&h, &name).await?
                } else {
                    handle::claim_prepare(&h, &name).await?
                };
                return handle::request(&h, source(params)?, &job.id).await;
            }
            _ => {}
        }
        // The client alone, without the network.
        let _discard = if method == "channel/discard" {
            self.message_turn(params["message_id"].as_str()).await
        } else {
            None
        };
        let answered = local(&mut *self.client().lock().await, method, params);
        if let Some(answer) = answered {
            return answer;
        }
        // These still wait on the relay and the IC under the client:
        // channel controls and rotations, payer setup, and actions that
        // still serialize their execution journals across the network.
        self.under_lock(async |client| match method {
            "channel/create" => {
                let kind = match params["type"].as_str().unwrap_or("collaboration") {
                    "direct" => ChannelType::Direct,
                    "collaboration" => ChannelType::Collaboration,
                    "distribution" => ChannelType::Distribution,
                    _ => return Err(Error::InvalidInput("type".into())),
                };
                let channel = client.channel_create(&text(params, "name")?, kind).await?;
                Ok(to_json(&client.channel_view(&channel)?))
            }
            "channel/join" => {
                let invitation: Invitation = parse(params, "invitation")?;
                Ok(to_json(&client.channel_join(&invitation).await?))
            }
            "channel/control" => {
                let action: Action = parse(params, "action")?;
                let operation = params["operation"].as_str().map_or_else(
                    || hex::encode(dmsg_client::crypto::random_id()),
                    str::to_string,
                );
                Ok(to_json(
                    &client.channel_control(&id()?, action, &operation).await?,
                ))
            }
            "channel/leave" => {
                let operation = params["operation"].as_str().map_or_else(
                    || hex::encode(dmsg_client::crypto::random_id()),
                    str::to_string,
                );
                client.channel_leave(&id()?, &operation).await?;
                Ok(json!({"left": true}))
            }
            "channel/history" => {
                let ledger = client
                    .channel_grant_history(
                        &id()?,
                        &account(params, "account")?,
                        number(params, "from")?,
                        number(params, "to")?,
                    )
                    .await?;
                Ok(to_json(&ledger))
            }
            "channel/owner_propose" => Ok(to_json(
                &client
                    .channel_owner_propose(&id()?, &account(params, "account")?)
                    .await?,
            )),
            "channel/owner_accept" => {
                let packet: OwnerTransfer = parse(params, "packet")?;
                Ok(to_json(&client.channel_owner_accept(&packet).await?))
            }
            "channel/owner_commit" => {
                let packet: OwnerTransfer = parse(params, "packet")?;
                Ok(to_json(&client.channel_owner_commit(&packet).await?))
            }
            "channel/sponsor_propose" => Ok(to_json(
                &client
                    .channel_sponsor_propose(&id()?, &account(params, "account")?)
                    .await?,
            )),
            "channel/sponsor_accept" => {
                let packet: Sponsor = parse(params, "packet")?;
                Ok(to_json(&client.channel_sponsor_accept(&packet).await?))
            }
            "channel/sponsor_commit" => {
                let packet: Sponsor = parse(params, "packet")?;
                client.channel_sponsor_commit(&packet).await
            }
            "channel/reactivate" => Ok(to_json(&client.channel_reactivate(&id()?).await?)),
            "channel/resume" => client.channel_resume(&id()?, &text(params, "key")?).await,
            "channel/sponsor_cancel" => Ok(to_json(&client.channel_sponsor_cancel(&id()?).await?)),
            "payer/use" => {
                let pem = optional(params, "pem", absolute)?;
                client.payer_use(pem.as_deref()).await
            }
            _ => Err(Error::NotFound),
        })
        .await
    }

    pub(crate) fn check_editor_session(&self, c: &Client, params: &Value) -> Result<()> {
        dmsg_types::ensure(
            c.session_state().state == "unlocked"
                && params["session"] == self.session_token(c.session_generation()),
            Error::Locked,
        )
    }

    /// The turn of the message `message_id` names, so a retry waits for the
    /// send under way; a message without one is new and needs none.
    pub(crate) async fn message_turn(
        &self,
        message_id: Option<&str>,
    ) -> Option<tokio::sync::OwnedMutexGuard<()>> {
        match message_id {
            Some(id) => Some(self.turn(&format!("message:{id}")).await),
            None => None,
        }
    }
}

/// The methods of [`METHODS`] the client answers alone, without the
/// network; `None` for the others.
fn local(client: &mut Client, method: &str, params: &Value) -> Option<Result<Value>> {
    let id = || text(params, "id");
    let mut answer = || -> Result<Option<Value>> {
        Ok(Some(match method {
            "channel/list" => to_json(&client.channel_list()?),
            "channel/show" => to_json(&client.channel_view(&id()?)?),
            "channel/delete_legacy_draft" => {
                client.channel_delete_legacy_draft(&id()?)?;
                json!({"deleted": true})
            }
            "channel/messages" => {
                let limit = params["limit"].as_u64().unwrap_or(200).min(1000) as usize;
                to_json(&match params["before"].as_u64() {
                    Some(before) => client.channel_messages_before(&id()?, before, limit)?,
                    None => client.channel_messages(
                        &id()?,
                        params["after"].as_u64().unwrap_or(0),
                        limit,
                    )?,
                })
            }
            "channel/queue" => {
                let message_id = text(params, "message_id")?;
                client.channel_queue(
                    &id()?,
                    &message_id,
                    &draft(params)?,
                    params["file"].as_str(),
                    params["version"].as_str(),
                )?;
                json!({"message_id":message_id})
            }
            "channel/message_page" => to_json(&client.channel_message_page(
                &id()?,
                params["before"].as_u64().unwrap_or(u64::MAX),
                params["limit"].as_u64().unwrap_or(100).min(1000) as usize,
            )?),
            "channel/messages_around" => to_json(&client.channel_messages_around(
                &id()?,
                number(params, "seq")?,
                params["before"].as_u64().unwrap_or(40).min(500) as usize,
                params["after"].as_u64().unwrap_or(40).min(500) as usize,
            )?),
            "channel/pending" => Value::Array(client.channel_pending(&id()?)?),
            "channel/outbox" => Value::Array(client.channel_outbox(&id()?)?),
            "channel/discard" => {
                client.channel_discard(&id()?, &text(params, "message_id")?)?;
                json!({"discarded": true})
            }
            "channel/draft" => {
                client.channel_draft(&id()?, params["text"].as_str().unwrap_or_default())?;
                json!({"saved": true})
            }
            "channel/settings" if params.get("muted_until").is_some() => {
                let until = match params.get("muted_until") {
                    Some(Value::Null) => None,
                    Some(value) => Some(
                        value
                            .as_u64()
                            .ok_or_else(|| dmsg_types::invalid("mute deadline"))?,
                    ),
                    None => None,
                };
                to_json(&client.channel_notification_mute(&id()?, until)?)
            }
            "channel/settings" => to_json(&client.channel_settings(
                &id()?,
                params["name"].as_str(),
                params["muted"].as_bool(),
                params["hidden"].as_bool(),
            )?),
            "channel/search" => {
                let limit = params["limit"].as_u64().unwrap_or(50).min(200) as usize;
                let before = params["before"].as_u64().unwrap_or(u64::MAX);
                to_json(&client.channel_search_before(
                    &id()?,
                    &text(params, "query")?,
                    before,
                    limit,
                )?)
            }
            "channel/search_rich" => {
                let limit = params["limit"].as_u64().unwrap_or(50).min(200) as usize;
                let before = params["before"].as_u64();
                let has_file = params["has_file"].as_bool().unwrap_or(false);
                let sender = params["sender"].as_str();
                let query = params["query"].as_str().unwrap_or_default();
                to_json(&client.channel_search_rich(
                    &id()?,
                    query,
                    before,
                    limit,
                    has_file,
                    sender,
                )?)
            }
            "channel/search_all" => {
                let limit = params["limit"].as_u64().unwrap_or(10).min(50) as usize;
                let max_channels = params["max_channels"].as_u64().unwrap_or(30).min(100) as usize;
                let has_file = params["has_file"].as_bool().unwrap_or(false);
                let query = params["query"].as_str().unwrap_or_default();
                to_json(&client.channel_search_all(query, limit, max_channels, has_file)?)
            }
            "channel/search_list" => {
                let query = params["query"].as_str().unwrap_or_default();
                to_json(&client.channel_list_search(query)?)
            }
            "channel/attachments" => to_json(&client.channel_attachments(&id()?)?),
            "inbox/search" => {
                let query = params["query"].as_str().unwrap_or_default();
                let box_kind = params["box"].as_str();
                to_json(&client.inbox_search(query, box_kind)?)
            }
            "channel/hide" => to_json(&client.channel_hide(
                &id()?,
                number(params, "seq")?,
                params["hidden"].as_bool().unwrap_or(true),
            )?),
            "inbox/outgoing" => Value::Array(client.inbox_outgoing()?),
            "plan/checkouts" => {
                Value::Array(client.plan_checkouts()?.iter().map(|c| c.view()).collect())
            }
            "plan/discard" => {
                client.plan_discard(&id()?)?;
                json!({"discarded": true})
            }
            _ => return Ok(None),
        }))
    };
    answer().transpose()
}

/// The message a call writes: its text, the messages it names and a
/// transfer packet; the Agent ID is never the caller's to claim.
fn draft(params: &Value) -> Result<Draft> {
    let reference = |field: &str| -> Result<Option<MessageRef>> {
        match &params[field] {
            Value::Null => Ok(None),
            value => serde_json::from_value(value.clone())
                .map(Some)
                .map_err(|_| Error::InvalidInput(field.into())),
        }
    };
    Ok(Draft {
        text: params["text"].as_str().unwrap_or_default().to_string(),
        reply_to: reference("reply_to")?,
        edit_of: reference("edit_of")?,
        retract: reference("retract")?,
        agent: None,
        packet: params.get("packet").filter(|p| !p.is_null()).cloned(),
    })
}
