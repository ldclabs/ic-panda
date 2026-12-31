//! UniFFI bindings for post-quantum end-to-end encrypted email (`dmsg-email/1`),
//! Screener management, encrypted search, privacy aliases, and BYOD custom domains.

use super::*;
use dmsg_client::email::{
    ComposeEmailInput, decide_screener, decide_screener_batch, email_key_publication,
    email_settings, empty_sent, empty_trash, ensure_and_publish_email_key, get_email,
    get_email_for_reader, manage_email_alias, manage_email_domain, manage_email_domain_member,
    mark_email, mark_emails_batch, outbound_status, receive_mail, run_mail, screener_status,
    send_email, update_email_settings,
};

use dmsg_client::drafts::DraftSave;

/// Account-local UI state. Only attachment references belong in the serialized draft.
#[derive(Clone, uniffi::Record, serde::Serialize, serde::Deserialize)]
pub struct EmailEditorCheckpoint {
    pub revision: u64,
    pub state: String,
}

/// How long a host waits before it receives mail again after `failures`
/// failures in a row; `None` when another attempt alone changes nothing.
#[uniffi::export]
pub fn mail_retry_delay(code: String, failures: u32) -> Option<u64> {
    use dmsg_client::retry::Retry;
    let retry = Retry::of_code(&code);
    matches!(retry, Retry::Transient | Retry::Cooldown(_)).then(|| retry.delay(failures))
}

impl EmailEditorCheckpoint {
    pub(crate) fn save(&self, client: &Client) -> dmsg_types::Result<DraftSave> {
        client.save_email_editor_checkpoint(self.revision, &self.state)
    }
}

#[uniffi::export]
impl MobileEngine {
    pub async fn email_editor_checkpoint(&self) -> Result<Option<EmailEditorCheckpoint>> {
        self.held(|h| {
            Box::pin(async {
                h.with(|c| {
                    Ok(c.email_editor_checkpoint()?
                        .map(|(revision, state)| EmailEditorCheckpoint { revision, state }))
                })
                .await
            })
        })
        .await
    }

    pub async fn save_email_editor_checkpoint(
        &self,
        checkpoint: EmailEditorCheckpoint,
    ) -> Result<DraftState> {
        self.held(move |h| {
            Box::pin(async move { h.with(|c| Ok(checkpoint.save(c)?.into())).await })
        })
        .await
    }

    /// The newest `limit` locally cached emails (plus migrated historical private letters), optionally filtered by folder.
    pub async fn emails_list(&self, folder: Option<String>, limit: u32) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.emails_list(folder.as_deref(), limit as usize))
                    .await
            })
        })
        .await
    }

    /// The newest `limit` locally cached emails filtered by folder and optional Inbox category (`"all"` or `None` for unfiltered).
    pub async fn emails_list_filtered(
        &self,
        folder: Option<String>,
        category: Option<String>,
        limit: u32,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.emails_list_filtered(
                        folder.as_deref(),
                        category.as_deref(),
                        limit as usize,
                        None,
                    )
                })
                .await
            })
        })
        .await
    }

    /// Resolve cached headers for the selected conversation without fetching remote bodies.
    pub async fn email_thread(&self, email_id: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.email_thread(&email_id)).await })
        })
        .await
    }

    /// Return folder and unread counts across Inbox, Screener, Sent, Archive, and Trash.
    pub async fn email_counts(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { h.with(|c| c.email_counts()).await }))
            .await
    }

    /// Fetch a full decrypted email detail (lazily downloading R2 chunks when needed) with sanitized HTML.
    pub async fn email_get(
        &self,
        email_id: String,
        allow_remote_images: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { get_email(h, &email_id, allow_remote_images).await })
        })
        .await
    }

    /// Read an email using the sender's saved image preference and the current block rules.
    pub async fn email_get_for_reader(
        &self,
        email_id: String,
        allow_remote_images: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(
                async move { get_email_for_reader(h, &email_id, allow_remote_images, false).await },
            )
        })
        .await
    }

    /// Read an email for viewing without Base64-encoding non-inline attachment payloads into JSON.
    pub async fn email_reader_view(
        &self,
        email_id: String,
        allow_remote_images: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(
                async move { get_email_for_reader(h, &email_id, allow_remote_images, true).await },
            )
        })
        .await
    }

    /// Decrypt and verify one native email attachment by index as raw bytes.
    pub async fn email_attachment_bytes(&self, email_id: String, index: u32) -> Result<Vec<u8>> {
        self.held(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    let mut plain = c.email_attachment_bytes(&email_id, index as usize)?;
                    Ok(std::mem::take(&mut *plain))
                })
                .await
            })
        })
        .await
    }

    /// Check whether an email header (or projected legacy letter) is locally cached.
    pub async fn email_exists(&self, email_id: String) -> Result<bool> {
        self.held(move |h| {
            Box::pin(async move { h.with(|c| c.email_has_cached_header(&email_id)).await })
        })
        .await
    }

    /// Return the requested prefix of the results, including the host's lookahead row.
    pub async fn emails_search(
        &self,
        query: String,
        folder: Option<String>,
        limit: u32,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.search_emails(&query, folder.as_deref(), limit as usize))
                    .await
            })
        })
        .await
    }

    /// Receive one bounded pass of messages, header indexes and Sent copies.
    /// `more` asks for another; [`Self::emails_run`] does the rest.
    pub async fn emails_sync(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { receive_mail(h).await }))
            .await
    }

    /// Send marks, queued mail and Sent copies and fetch recent bodies. Without
    /// `automatic` only what the owner asked for goes. Calls may overlap: a lane
    /// already running takes the new request itself.
    pub async fn emails_run(&self, automatic: bool) -> Result<DeliveryPass> {
        self.held(move |h| {
            Box::pin(async move {
                let pass = run_mail(h, automatic).await?;
                Ok(DeliveryPass {
                    changed: pass.changed,
                    due: pass.due,
                })
            })
        })
        .await
    }

    /// Compose and send a post-quantum end-to-end encrypted email from a JSON [`ComposeEmailInput`].
    pub async fn email_send_json(&self, input_json: String) -> Result<ObjectSnapshot> {
        let input: ComposeEmailInput =
            serde_json::from_str(&input_json).map_err(|_| dmsg_types::invalid("email input"))?;
        self.held_object(move |h| Box::pin(async move { send_email(h, input).await }))
            .await
    }

    pub async fn email_queue(
        &self,
        input_json: String,
        draft: String,
        revision: u64,
    ) -> Result<ObjectSnapshot> {
        let input: ComposeEmailInput =
            serde_json::from_str(&input_json).map_err(|_| dmsg_types::invalid("email input"))?;
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.queue_email(input, &draft, revision)).await })
        })
        .await
    }

    pub async fn email_can_queue(&self, input_json: String) -> Result<bool> {
        let input: ComposeEmailInput =
            serde_json::from_str(&input_json).map_err(|_| dmsg_types::invalid("email input"))?;
        self.held(move |h| Box::pin(async move { h.with(|c| c.can_queue_email(&input)).await }))
            .await
    }

    pub async fn email_job_draft(&self, id: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.queued_email_draft(&id)).await })
        })
        .await
    }

    pub async fn email_return_draft(
        &self,
        id: String,
        revision: u64,
        draft_json: String,
    ) -> Result<()> {
        let draft =
            serde_json::from_str(&draft_json).map_err(|_| dmsg_types::invalid("email draft"))?;
        self.held(move |h| {
            Box::pin(async move {
                h.with(|c| c.return_email_to_editor(&id, revision, &draft))
                    .await
            })
        })
        .await
    }

    /// Mail, marks, channel messages and contact rules that have not left this
    /// device or need the owner, those needing the owner first.
    pub async fn pending_work(&self) -> Result<ObjectSnapshot> {
        self.held_object(|h| Box::pin(async move { h.with(|c| c.pending_work()).await }))
            .await
    }

    /// Record the owner's decision; [`Self::emails_run`] carries it out.
    pub async fn email_job_action(&self, id: String, action: String) -> Result<()> {
        self.held(move |h| {
            Box::pin(async move { h.with(|c| c.mail_job_action(&id, &action)).await })
        })
        .await
    }

    pub async fn set_mail_automation(
        &self,
        feature: String,
        enabled: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| Ok(json!(c.set_mail_automation(&feature, enabled)?)))
                    .await
            })
        })
        .await
    }

    pub async fn email_cancel_queued(&self, id: String) -> Result<()> {
        self.held(move |h| Box::pin(async move { h.with(|c| c.cancel_queued_email(&id)).await }))
            .await
    }

    /// Preview recipient security-delivery groups and whether mixed-recipient plaintext
    /// confirmation is required before sending.
    pub async fn email_plan_send_json(&self, input_json: String) -> Result<ObjectSnapshot> {
        let input: ComposeEmailInput =
            serde_json::from_str(&input_json).map_err(|_| dmsg_types::invalid("email input"))?;
        self.held_object(move |h| {
            Box::pin(async move { dmsg_client::email::plan_email_send(h, &input).await })
        })
        .await
    }

    /// Export a signed `PQMailKeyBundle` and Profile 0 `PQMail-Key` header for `address`.
    pub async fn email_export_pqmail_bundle(&self, address: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.export_pqmail_key_bundle(
                        &address,
                        dmsg_client::email::PQMAIL_DEFAULT_BUNDLE_TTL_SECS,
                        None,
                        &[],
                    )
                })
                .await
            })
        })
        .await
    }

    /// Explicitly forget the locally pinned `PQMail/1` key bundle for `address`.
    pub async fn email_pqmail_forget_pin(&self, address: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    let cleared = c.pqmail_clear_pin(&address)?;
                    Ok(json!({ "cleared": cleared }))
                })
                .await
            })
        })
        .await
    }

    /// Update folder (`inbox`/`archive`/`trash`), `read`, or `starred` state on an email.
    pub async fn email_mark(
        &self,
        email_id: String,
        folder: Option<String>,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(
                async move { mark_email(h, &email_id, folder.as_deref(), read, starred).await },
            )
        })
        .await
    }

    /// Update folder (`inbox`/`archive`/`trash`), `read`, or `starred` state across a batch of emails.
    pub async fn email_mark_batch(
        &self,
        email_ids: Vec<String>,
        folder: Option<String>,
        read: Option<bool>,
        starred: Option<bool>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                let report =
                    mark_emails_batch(h, &email_ids, folder.as_deref(), read, starred).await?;
                serde_json::to_value(report).map_err(|_| dmsg_types::Error::IntegrityFailed)
            })
        })
        .await
    }

    /// Decide on an email in the Screener isolation pool (`allow`, `block`, or `delete`).
    pub async fn email_screener_decide(
        &self,
        email_id: String,
        decision: String,
        allow_sender: Option<bool>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { decide_screener(h, &email_id, &decision, allow_sender).await })
        })
        .await
    }

    /// Apply an `allow` or `delete` decision across a batch of Screener emails.
    pub async fn email_screener_decide_batch(
        &self,
        email_ids: Vec<String>,
        decision: String,
        allow_sender: Option<bool>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                let report = decide_screener_batch(h, &email_ids, &decision, allow_sender).await?;
                serde_json::to_value(report).map_err(|_| dmsg_types::Error::IntegrityFailed)
            })
        })
        .await
    }

    /// Inspect Screener pool usage and plan limits.
    pub async fn email_screener_status(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { screener_status(h).await }))
            .await
    }

    /// Permanently purge trashed emails.
    pub async fn email_empty_trash(&self, before_ms: Option<u64>) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { empty_trash(h, before_ms).await }))
            .await
    }

    /// Permanently purge sent emails.
    pub async fn email_empty_sent(&self, before_ms: Option<u64>) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { empty_sent(h, before_ms).await }))
            .await
    }

    /// Read the public descriptor using the same signature verification as a sender.
    pub async fn email_key_publication(&self) -> Result<ObjectSnapshot> {
        self.held_object(|h| Box::pin(async move { email_key_publication(h).await }))
            .await
    }

    /// Ensure/rotate the synced `EmailKeyRecord`, wait for `SYNCED`, and publish its signed `EmailKeyDescriptor`.
    pub async fn email_publish_key(&self, rotate: bool) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { ensure_and_publish_email_key(h, rotate).await })
        })
        .await
    }

    /// Fetch external outbound quota and reputation status.
    pub async fn email_outbound_status(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { outbound_status(h).await }))
            .await
    }

    /// Fetch external receive policy, privacy aliases, BYOD custom domains, and downgrade status.
    pub async fn email_settings_get(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { email_settings(h).await }))
            .await
    }

    /// Update external receive policy or self-select outbound aliases/domains during downgrade.
    pub async fn email_settings_update(
        &self,
        external_policy: Option<String>,
        outbound_aliases: Option<Vec<String>>,
        outbound_domains: Option<Vec<String>>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                update_email_settings(
                    h,
                    external_policy.as_deref(),
                    None,
                    outbound_aliases,
                    outbound_domains,
                )
                .await
            })
        })
        .await
    }

    /// Require a minimum inbound SMTP transport level for the account.
    pub async fn email_inbound_tls_update(&self, inbound_tls: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(
                async move { update_email_settings(h, None, Some(&inbound_tls), None, None).await },
            )
        })
        .await
    }

    /// Create, pause, resume, or permanently destroy a privacy alias.
    pub async fn email_alias_manage(
        &self,
        action: String,
        alias: String,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { manage_email_alias(h, &action, &alias).await })
        })
        .await
    }

    /// Claim, verify, update, or unbind a BYOD custom domain.
    pub async fn email_domain_manage(
        &self,
        action: String,
        domain: String,
        catch_all: Option<bool>,
        senders: Option<Vec<String>>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                manage_email_domain(h, &action, &domain, catch_all, senders, None).await
            })
        })
        .await
    }

    /// Force-unbind a BYOD custom domain that currently has delegated member prefixes.
    pub async fn email_domain_unbind(&self, domain: String, force: bool) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                manage_email_domain(h, "unbind", &domain, None, None, Some(force)).await
            })
        })
        .await
    }

    /// Assign/revoke/refresh BYOD domain member prefixes (owner) or accept/decline/leave (member).
    pub async fn email_domain_member_manage(
        &self,
        action: String,
        domain: String,
        member_account: Option<String>,
        prefixes: Option<Vec<String>>,
        catch_all: Option<bool>,
        catch_all_target: Option<String>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                let target = catch_all_target
                    .as_deref()
                    .map(|s| if s.trim().is_empty() { None } else { Some(s) });
                manage_email_domain_member(
                    h,
                    &action,
                    &domain,
                    member_account.as_deref(),
                    prefixes,
                    catch_all,
                    target,
                )
                .await
            })
        })
        .await
    }

    /// Apply or undo explicit user spam feedback (`"spam"`, `"not_spam"`, or `"clear"`).
    pub async fn email_guard_feedback(
        &self,
        email_id: String,
        verdict: String,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.email_guard_feedback(&email_id, &verdict))
                    .await
            })
        })
        .await
    }

    /// Read the account's mail guard configuration and CRDT online learner counters.
    pub async fn email_guard_config(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { h.with(|c| c.email_guard_config()).await }))
            .await
    }

    /// Update `fold_suspected_spam` and/or reset learned CRDT online spam counters.
    pub async fn update_email_guard_config(
        &self,
        fold_suspected_spam: Option<bool>,
        reset_learned: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.update_email_guard_config(fold_suspected_spam, reset_learned))
                    .await
            })
        })
        .await
    }

    /// Set or clear (`None`) a manual Inbox category override on a single email.
    pub async fn email_category_set(
        &self,
        email_id: String,
        category: Option<String>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.email_category_set(&email_id, category.as_deref()))
                    .await
            })
        })
        .await
    }

    /// Set or clear (`None`) a manual Inbox category override across a batch of emails.
    pub async fn email_category_set_batch(
        &self,
        email_ids: Vec<String>,
        category: Option<String>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.email_category_set_batch(&email_ids, category.as_deref()))
                    .await
            })
        })
        .await
    }

    /// Read the account's Inbox categorization configuration and active sender rules.
    pub async fn email_category_config(&self) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.email_category_config()).await })
        })
        .await
    }

    /// Update Inbox categorization toggle and/or enabled categories.
    pub async fn update_email_category_config(
        &self,
        enabled: Option<bool>,
        enabled_categories: Option<Vec<String>>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.update_email_category_config(enabled, enabled_categories))
                    .await
            })
        })
        .await
    }

    /// Set a permanent sender → category rule.
    pub async fn email_category_rule_set(
        &self,
        sender: String,
        category: String,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.email_category_rule_set(&sender, &category))
                    .await
            })
        })
        .await
    }

    /// Remove a sender → category rule.
    pub async fn email_category_rule_remove(&self, sender: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.email_category_rule_remove(&sender)).await })
        })
        .await
    }
}

/// Render semantic Markdown into allowlisted email HTML for live compose preview.
#[uniffi::export]
pub fn render_email_markdown(markdown: String) -> Result<String> {
    dmsg_client::email::render_email_markdown(&markdown).map_err(Into::into)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receiving_waits_longer_after_each_failure_and_not_for_a_verdict() {
        let delay = |code: &str, failures| mail_retry_delay(code.into(), failures);
        assert_eq!(delay("NETWORK_UNAVAILABLE", 1), Some(5_000));
        assert_eq!(delay("NETWORK_UNAVAILABLE", 3), Some(30_000));
        assert_eq!(delay("SYNC_BUSY", 1), Some(60_000));
        // A login or an unlock starts the next one.
        assert_eq!(delay("AUTH_REQUIRED", 1), None);
        assert_eq!(delay("LOCKED", 1), None);
        assert_eq!(delay("FORBIDDEN", 1), None);
    }
}
