//! Daemon RPC methods for post-quantum end-to-end encrypted email (`email/*`),
//! Screener decisions, encrypted email search, privacy aliases, and BYOD custom domains.
//!
//! Strictly uses [`Hold::with`] for synchronous `Client` reads/writes and never
//! holds the client lock across `.await`.

use crate::daemon::Daemon;
use crate::params::{number, optional, parse, text, to_json};
use dmsg_client::email::{
    ComposeEmailInput, decide_screener, decide_screener_batch, email_settings, empty_sent,
    empty_trash, ensure_and_publish_email_key, get_email, manage_email_alias, manage_email_domain,
    manage_email_domain_member, mark_email, mark_emails_batch, outbound_status,
    render_email_markdown, screener_status, send_email, update_email_settings,
};
use dmsg_client::hold::{Hold, Unlocked};
use dmsg_types::{Error, Result};
use serde_json::Value;

/// The RPC methods this module serves.
pub(crate) const METHODS: [&str; 31] = [
    "email/list",
    "email/counts",
    "email/get",
    "email/thread",
    "email/search",
    "email/sync",
    "email/render_markdown",
    "email/plan_send",
    "email/send",
    "email/mark",
    "email/mark_batch",
    "email/screener_decide",
    "email/screener_decide_batch",
    "email/screener_status",
    "email/empty_trash",
    "email/empty_sent",
    "email/publish_key",
    "email/pqmail_bundle_export",
    "email/pqmail_forget_pin",
    "email/settings_get",
    "email/settings_update",
    "email/alias",
    "email/domain",
    "email/domain_member",
    "email/outbound_status",
    "email/guard_feedback",
    "email/guard_config",
    "email/category_set",
    "email/category_set_batch",
    "email/category_config",
    "email/category_rules",
];

/// The events a method's success announces to connected desktop windows.
pub(crate) fn events_of(method: &str, params: &Value) -> &'static [&'static str] {
    match method {
        "email/send"
        | "email/mark"
        | "email/mark_batch"
        | "email/screener_decide"
        | "email/screener_decide_batch"
        | "email/empty_trash"
        | "email/empty_sent"
        | "email/pqmail_forget_pin"
        | "email/guard_feedback"
        | "email/category_set"
        | "email/category_set_batch" => &["email/changed"],
        "email/settings_update"
        | "email/alias"
        | "email/domain"
        | "email/domain_member"
        | "email/publish_key" => &["email/settings_changed"],
        // These methods also serve reads. Opening Settings must not wake the mailbox.
        "email/guard_config"
            if !params["fold_suspected_spam"].is_boolean() && params["reset_learned"] != true =>
        {
            &[]
        }
        "email/category_config"
            if params["enabled"].is_null() && params["enabled_categories"].is_null() =>
        {
            &[]
        }
        "email/category_rules" if !matches!(params["action"].as_str(), Some("set" | "remove")) => {
            &[]
        }
        "email/guard_config" => &["email/settings_changed"],
        "email/category_config" | "email/category_rules" => {
            &["email/settings_changed", "email/changed"]
        }
        _ => &[],
    }
}

fn optional_string_vec(params: &Value, key: &str) -> Result<Option<Vec<String>>> {
    if params[key].is_null() {
        return Ok(None);
    }
    let arr = params[key]
        .as_array()
        .ok_or_else(|| Error::InvalidInput(format!("{key} must be an array")))?;
    let mut out = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item
            .as_str()
            .ok_or_else(|| Error::InvalidInput(format!("{key} items must be strings")))?;
        out.push(s.to_string());
    }
    Ok(Some(out))
}

impl Daemon {
    /// Serve one of [`METHODS`].
    pub(crate) async fn call_email(&self, method: &str, params: &Value) -> Result<Value> {
        let hold = self.hold();
        match method {
            "email/list" => {
                let folder = optional(params, "folder", text)?;
                let category = optional(params, "category", text)?;
                // Views ask for as many rows as they show.
                let limit = optional(params, "limit", number::<usize>)?.unwrap_or(usize::MAX);
                let selected = optional(params, "selected", text)?;
                hold.with(|c| {
                    Ok(to_json(&c.emails_list_filtered(
                        folder.as_deref(),
                        category.as_deref(),
                        limit,
                        selected.as_deref(),
                    )?))
                })
                .await
            }
            "email/counts" => hold.with(|c| Ok(to_json(&c.email_counts()?))).await,
            "email/get" => {
                let email_id = text(params, "email_id")?;
                let allow_remote_images = params["allow_remote_images"].as_bool().unwrap_or(false);
                let bound = Unlocked::new(&hold).await?;
                let detail = get_email(&bound, &email_id, allow_remote_images).await?;
                if detail.blocked_remote_images > 0 && params["use_contact_image_rule"] == true {
                    return bound
                        .with(|c| {
                            if c.email_contact_allows_images(&detail.summary)
                                .unwrap_or(false)
                            {
                                let mut result = to_json(&c.email_get_local(&email_id, true)?);
                                result["contact_images_allowed"] = Value::Bool(true);
                                Ok(result)
                            } else {
                                Ok(to_json(&detail))
                            }
                        })
                        .await;
                }
                Ok(to_json(&detail))
            }
            "email/thread" => {
                let id = text(params, "email_id")?;
                hold.with(|c| Ok(to_json(&c.email_thread(&id)?))).await
            }
            "email/search" => {
                let query = optional(params, "query", text)?.unwrap_or_default();
                let folder = optional(params, "folder", text)?;
                let limit = optional(params, "limit", number::<usize>)?.unwrap_or(100);
                hold.with(|c| {
                    Ok(to_json(&c.search_emails(
                        &query,
                        folder.as_deref(),
                        limit,
                    )?))
                })
                .await
            }
            "email/sync" => self.refresh_mail().await,
            "email/render_markdown" => {
                let body = optional(params, "text", text)?.unwrap_or_default();
                Ok(serde_json::json!({ "html": render_email_markdown(&body)? }))
            }
            "email/plan_send" => {
                let input: ComposeEmailInput = parse(params, "input")?;
                Ok(to_json(
                    &dmsg_client::email::plan_email_send(&hold, &input).await?,
                ))
            }
            "email/send" => {
                let input: ComposeEmailInput = parse(params, "input")?;
                let sent = send_email(&hold, input).await;
                // The Sent copy goes to the other devices, also after an unknown outcome.
                self.mailbox.wake();
                sent
            }
            "email/mark" => {
                let email_id = text(params, "email_id")?;
                let folder = optional(params, "folder", text)?;
                let read = params["read"].as_bool();
                let starred = params["starred"].as_bool();
                let marked = mark_email(&hold, &email_id, folder.as_deref(), read, starred).await?;
                self.mailbox.wake();
                Ok(marked)
            }
            "email/mark_batch" => {
                let email_ids = optional_string_vec(params, "email_ids")?
                    .ok_or_else(|| Error::InvalidInput("email_ids is required".into()))?;
                let folder = optional(params, "folder", text)?;
                let read = params["read"].as_bool();
                let starred = params["starred"].as_bool();
                let report =
                    mark_emails_batch(&hold, &email_ids, folder.as_deref(), read, starred).await?;
                self.mailbox.wake();
                Ok(to_json(&report))
            }
            "email/screener_decide" => {
                let email_id = text(params, "email_id")?;
                let decision = text(params, "decision")?;
                let allow_sender = params["allow_sender"].as_bool();
                decide_screener(&hold, &email_id, &decision, allow_sender).await
            }
            "email/screener_decide_batch" => {
                let email_ids = optional_string_vec(params, "email_ids")?
                    .ok_or_else(|| Error::InvalidInput("email_ids is required".into()))?;
                let decision = text(params, "decision")?;
                let allow_sender = params["allow_sender"].as_bool();
                Ok(to_json(
                    &decide_screener_batch(&hold, &email_ids, &decision, allow_sender).await?,
                ))
            }
            "email/screener_status" => screener_status(&hold).await,
            "email/empty_trash" => {
                let before_ms = optional(params, "before_ms", number::<u64>)?;
                empty_trash(&hold, before_ms).await
            }
            "email/empty_sent" => {
                let before_ms = optional(params, "before_ms", number::<u64>)?;
                empty_sent(&hold, before_ms).await
            }
            "email/publish_key" => {
                let rotate = params["rotate"].as_bool().unwrap_or(false);
                ensure_and_publish_email_key(&hold, rotate).await
            }
            "email/pqmail_bundle_export" => {
                let address = text(params, "address")?;
                let ttl_secs = optional(params, "ttl_secs", number::<i64>)?
                    .unwrap_or(dmsg_client::email::PQMAIL_DEFAULT_BUNDLE_TTL_SECS);
                hold.with(|c| {
                    Ok(to_json(&c.export_pqmail_key_bundle(
                        &address,
                        ttl_secs,
                        None,
                        &[],
                    )?))
                })
                .await
            }
            "email/pqmail_forget_pin" => {
                let address = text(params, "address")?;
                hold.with(|c| {
                    let cleared = c.pqmail_clear_pin(&address)?;
                    Ok(serde_json::json!({ "cleared": cleared }))
                })
                .await
            }
            "email/outbound_status" => outbound_status(&hold).await,
            "email/settings_get" => email_settings(&hold).await,
            "email/settings_update" => {
                let external_policy = optional(params, "external_policy", text)?;
                let inbound_tls = optional(params, "inbound_tls", text)?;
                let outbound_aliases = optional_string_vec(params, "outbound_aliases")?;
                let outbound_domains = optional_string_vec(params, "outbound_domains")?;
                update_email_settings(
                    &hold,
                    external_policy.as_deref(),
                    inbound_tls.as_deref(),
                    outbound_aliases,
                    outbound_domains,
                )
                .await
            }
            "email/alias" => {
                let action = text(params, "action")?;
                let alias = text(params, "alias")?;
                manage_email_alias(&hold, &action, &alias).await
            }
            "email/domain" => {
                let action = text(params, "action")?;
                let domain = text(params, "domain")?;
                let catch_all = params["catch_all"].as_bool();
                let senders = optional_string_vec(params, "senders")?;
                let force = params["force"].as_bool();
                manage_email_domain(&hold, &action, &domain, catch_all, senders, force).await
            }
            "email/domain_member" => {
                let action = text(params, "action")?;
                let domain = text(params, "domain")?;
                let member_account = optional(params, "member_account", text)?;
                let prefixes = optional_string_vec(params, "prefixes")?;
                let catch_all = params["catch_all"].as_bool();
                let catch_all_target = if params.get("catch_all_target").is_some() {
                    if params["catch_all_target"].is_null() {
                        Some(None)
                    } else {
                        Some(Some(text(params, "catch_all_target")?))
                    }
                } else {
                    None
                };
                manage_email_domain_member(
                    &hold,
                    &action,
                    &domain,
                    member_account.as_deref(),
                    prefixes,
                    catch_all,
                    catch_all_target.as_ref().map(|o| o.as_deref()),
                )
                .await
            }
            "email/guard_feedback" => {
                let email_id = text(params, "email_id")?;
                let verdict = text(params, "verdict")?;
                hold.with(|c| Ok(to_json(&c.email_guard_feedback(&email_id, &verdict)?)))
                    .await
            }
            "email/guard_config" => {
                let fold_suspected_spam = params["fold_suspected_spam"].as_bool();
                let reset_learned = params["reset_learned"].as_bool().unwrap_or(false);
                if fold_suspected_spam.is_some() || reset_learned {
                    hold.with(|c| c.update_email_guard_config(fold_suspected_spam, reset_learned))
                        .await
                } else {
                    hold.with(|c| c.email_guard_config()).await
                }
            }
            "email/category_set" => {
                let email_id = text(params, "email_id")?;
                let category = optional(params, "category", text)?;
                hold.with(|c| {
                    Ok(to_json(
                        &c.email_category_set(&email_id, category.as_deref())?,
                    ))
                })
                .await
            }
            "email/category_set_batch" => {
                let email_ids = optional_string_vec(params, "email_ids")?
                    .ok_or_else(|| Error::InvalidInput("email_ids is required".into()))?;
                let category = optional(params, "category", text)?;
                hold.with(|c| {
                    Ok(to_json(&c.email_category_set_batch(
                        &email_ids,
                        category.as_deref(),
                    )?))
                })
                .await
            }
            "email/category_config" => {
                let enabled = optional(params, "enabled", parse::<bool>)?;
                let enabled_categories = optional_string_vec(params, "enabled_categories")?;
                if enabled.is_some() || enabled_categories.is_some() {
                    hold.with(|c| {
                        Ok(to_json(&c.update_email_category_config(
                            enabled,
                            enabled_categories,
                        )?))
                    })
                    .await
                } else {
                    hold.with(|c| Ok(to_json(&c.email_category_config()?)))
                        .await
                }
            }
            "email/category_rules" => {
                let action = optional(params, "action", text)?.unwrap_or_else(|| "list".into());
                match action.as_str() {
                    "list" => {
                        hold.with(|c| Ok(to_json(&c.email_category_config()?)))
                            .await
                    }
                    "set" => {
                        let sender = text(params, "sender")?;
                        let category = text(params, "category")?;
                        hold.with(|c| Ok(to_json(&c.email_category_rule_set(&sender, &category)?)))
                            .await
                    }
                    "remove" => {
                        let sender = text(params, "sender")?;
                        hold.with(|c| Ok(to_json(&c.email_category_rule_remove(&sender)?)))
                            .await
                    }
                    _ => Err(dmsg_types::invalid("action")),
                }
            }
            _ => Err(Error::NotFound),
        }
    }
}
