//! UniFFI bindings for encrypted contacts, unified picker search, safety warnings,
//! and `InboxDO` execution projection sync (M1a).

use super::*;
use dmsg_client::contacts::{
    ContactFilter, ContactInput, ContactSafetyWarning, review_contact_identity,
    sync_contact_projections,
};

fn parse_contact_filter(kind: &str, group: Option<String>) -> Result<ContactFilter> {
    match kind {
        "" | "all" => Ok(ContactFilter::All),
        "dmsg" => Ok(ContactFilter::Dmsg),
        "external" => Ok(ContactFilter::External),
        "blocked" => Ok(ContactFilter::Blocked),
        "group" => Ok(ContactFilter::Group(
            group.ok_or_else(|| dmsg_types::invalid("group"))?,
        )),
        _ => Err(dmsg_types::invalid("filter").into()),
    }
}

#[uniffi::export]
impl MobileEngine {
    /// List decrypted contacts in the unlocked workspace.
    pub async fn contacts_list(&self, include_deleted: bool) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.contacts_list(include_deleted)).await })
        })
        .await
    }

    /// Fetch a single contact by hex ID.
    pub async fn contact_get(&self, id: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| Box::pin(async move { h.with(|c| c.contact_get(&id)).await }))
            .await
    }

    /// Search contacts using the unlocked in-memory search cache (also powers ContactPicker).
    pub async fn contacts_search(
        &self,
        query: String,
        filter_kind: String,
        group: Option<String>,
        limit: u32,
    ) -> Result<ObjectSnapshot> {
        let filter = parse_contact_filter(&filter_kind, group)?;
        let cap = (limit as usize).clamp(1, dmsg_client::contacts::MAX_CONTACTS);
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.search_contacts(&query, filter, cap)).await })
        })
        .await
    }

    /// List all distinct contact group names.
    pub async fn contact_groups(&self) -> Result<Vec<String>> {
        self.held(|h| Box::pin(async move { h.with(|c| c.contact_groups()).await }))
            .await
    }

    /// Create or update an encrypted contact from a JSON [`ContactInput`] payload.
    pub async fn contact_upsert_json(
        &self,
        id: Option<String>,
        parent: Option<String>,
        input_json: String,
    ) -> Result<ObjectSnapshot> {
        let input: ContactInput =
            serde_json::from_str(&input_json).map_err(|_| dmsg_types::invalid("contact input"))?;
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| c.contact_upsert(id.as_deref(), parent.as_deref(), input))
                    .await
            })
        })
        .await
    }

    /// Tombstone-delete a contact.
    pub async fn contact_delete(
        &self,
        id: String,
        parent: Option<String>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.contact_delete(&id, parent.as_deref())).await })
        })
        .await
    }

    /// Toggle global block status on a contact (unblocking clears all cloud block sources).
    pub async fn contact_set_blocked(&self, id: String, blocked: bool) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.contact_set_blocked(&id, blocked)).await })
        })
        .await
    }

    /// Globally block or unblock any dMsg account ID (with or without a saved contact card).
    pub async fn contact_block_account(
        &self,
        account_id: String,
        blocked: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.contact_block_account(&account_id, blocked)?;
                    Ok(json!({ "blocked_accounts": c.blocked_accounts()? }))
                })
                .await
            })
        })
        .await
    }

    /// Block or unblock an external email address or domain.
    pub async fn contact_block_external(
        &self,
        rule: String,
        blocked: bool,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.contact_block_external(&rule, blocked)?;
                    Ok(json!({
                        "projection": c.cached_contact_projection()?,
                        "pending_jobs": c.pending_contact_projection_jobs()?.len()
                    }))
                })
                .await
            })
        })
        .await
    }

    /// Mark a dMsg contact as verified out-of-band.
    pub async fn contact_mark_verified(&self, id: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.contact_mark_verified(&id)).await })
        })
        .await
    }

    /// Fetch current peer evidence for the revision displayed on the review sheet.
    pub async fn contact_review_identity(
        &self,
        id: String,
        revision: String,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { review_contact_identity(h, &id, &revision).await })
        })
        .await
    }

    /// Apply only the evidence the user reviewed, while the same contact revision is active.
    pub async fn contact_accept_review(
        &self,
        id: String,
        revision: String,
        warnings_json: String,
    ) -> Result<ObjectSnapshot> {
        let reviewed: Vec<ContactSafetyWarning> = serde_json::from_str(&warnings_json)
            .map_err(|_| dmsg_types::invalid("contact warnings"))?;
        self.held_object(move |h| {
            Box::pin(async move {
                let current = review_contact_identity(h, &id, &revision).await?;
                ensure(!current.blocked, Error::Forbidden)?;
                ensure(current.warnings == reviewed, Error::VersionConflict)?;
                h.with(|c| {
                    ensure(
                        c.contact_get(&id)?.revision == revision,
                        Error::VersionConflict,
                    )?;
                    match reviewed.as_slice() {
                        [] => c.contact_mark_verified(&id),
                        [
                            ContactSafetyWarning::HandleTransferred {
                                observed_account_id,
                                pinned_handle,
                                ..
                            },
                        ] => c.contact_confirm_identity_change(
                            &id,
                            Some(observed_account_id),
                            Some(pinned_handle),
                            None,
                        ),
                        [
                            ContactSafetyWarning::ContentRootReset {
                                observed_reset_generation,
                                ..
                            },
                        ] => c.contact_confirm_identity_change(
                            &id,
                            None,
                            None,
                            Some(*observed_reset_generation),
                        ),
                        _ => Err(Error::VersionConflict),
                    }
                })
                .await
            })
        })
        .await
    }

    /// Evaluate Handle transfer and content-root reset warnings for a recipient account.
    pub async fn contact_check_safety(
        &self,
        account_id: String,
        resolved_handle_owner: Option<String>,
        observed_reset_generation: Option<u64>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.check_contact_safety(
                        &account_id,
                        resolved_handle_owner.as_deref(),
                        observed_reset_generation,
                    )
                })
                .await
            })
        })
        .await
    }

    /// Update pinned identity after explicit user confirmation of a Handle transfer or root reset.
    pub async fn contact_confirm_identity_change(
        &self,
        id: String,
        new_account_id: Option<String>,
        new_pinned_handle: Option<String>,
        new_reset_generation: Option<u64>,
    ) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    c.contact_confirm_identity_change(
                        &id,
                        new_account_id.as_deref(),
                        new_pinned_handle.as_deref(),
                        new_reset_generation,
                    )
                })
                .await
            })
        })
        .await
    }

    /// Inspect cached cloud contact projection and count of pending local retry jobs.
    pub async fn contact_projection_status(&self) -> Result<ObjectSnapshot> {
        self.held_object(|h| {
            Box::pin(async move {
                h.with(|c| {
                    Ok(json!({
                        "projection": c.cached_contact_projection()?,
                        "pending_jobs": c.pending_contact_projection_jobs()?.len()
                    }))
                })
                .await
            })
        })
        .await
    }

    /// Drain pending projection jobs to `InboxDO` and reconcile cross-device updates.
    pub async fn sync_contact_projections(&self) -> Result<ObjectSnapshot> {
        let turn = self.read_turns.lane("contact-projection");
        self.held_object(move |h| {
            Box::pin(async move {
                let _turn = turn.lock().await;
                let projection = sync_contact_projections(h).await?;
                let pending = h
                    .with(|c| Ok(c.pending_contact_projection_jobs()?.len()))
                    .await?;
                Ok(json!({
                    "projection": projection,
                    "pending_jobs": pending
                }))
            })
        })
        .await
    }

    /// Export all active contacts as an RFC 6350 vCard 4.0 (`.vcf`) string.
    pub async fn contacts_export_vcard(&self) -> Result<String> {
        self.held(|h| Box::pin(async move { h.with(|c| c.export_contacts_vcard()).await }))
            .await
    }

    /// Parse and import contacts from a vCard 3.0/4.0 (`.vcf`) string.
    pub async fn contacts_import_vcard(&self, vcard: String) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { h.with(|c| c.import_contacts_vcard(&vcard)).await })
        })
        .await
    }
}
