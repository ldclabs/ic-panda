//! Daemon RPC methods for encrypted contacts (`contacts/*`) and unified blocklist
//! projection sync (M1a).
//!
//! Strictly uses [`Hold::with`] for synchronous `Client` reads/writes and never
//! holds the client lock across `.await`.

use crate::daemon::Daemon;
use crate::params::{number, optional, parse, text, to_json};
use dmsg_client::contacts::{
    ContactFilter, ContactInput, review_contact_identity, sync_contact_projections,
};
use dmsg_client::hold::Hold;
use dmsg_types::{Error, Result, ensure};
use serde_json::{Value, json};

/// The methods this module serves.
pub(crate) const METHODS: [&str; 17] = [
    "contacts/list",
    "contacts/get",
    "contacts/search",
    "contacts/groups",
    "contacts/upsert",
    "contacts/delete",
    "contacts/set_blocked",
    "contacts/block_account",
    "contacts/block_external",
    "contacts/mark_verified",
    "contacts/check_safety",
    "contacts/confirm_identity_change",
    "contacts/projection",
    "contacts/sync_projection",
    "contacts/names",
    "contacts/export_vcard",
    "contacts/import_vcard",
];

/// The events a method's success announces.
pub(crate) fn events_of(method: &str) -> &'static [&'static str] {
    match method {
        "contacts/upsert"
        | "contacts/delete"
        | "contacts/set_blocked"
        | "contacts/block_account"
        | "contacts/block_external"
        | "contacts/mark_verified"
        | "contacts/confirm_identity_change"
        | "contacts/sync_projection"
        | "contacts/import_vcard" => &["contacts/changed", "names/changed"],
        _ => &[],
    }
}

fn parse_filter(params: &Value) -> Result<ContactFilter> {
    if params["filter"].is_null() {
        return Ok(ContactFilter::All);
    }
    if let Some(s) = params["filter"].as_str() {
        return match s {
            "all" | "" => Ok(ContactFilter::All),
            "dmsg" => Ok(ContactFilter::Dmsg),
            "external" => Ok(ContactFilter::External),
            "blocked" => Ok(ContactFilter::Blocked),
            _ => Err(Error::InvalidInput(format!("unknown contact filter: {s}"))),
        };
    }
    parse(params, "filter")
}

impl Daemon {
    /// Serve one of [`METHODS`].
    pub(crate) async fn call_contacts(&self, method: &str, params: &Value) -> Result<Value> {
        let hold = self.hold();
        match method {
            "contacts/list" => {
                let include_deleted = params["include_deleted"].as_bool().unwrap_or(false);
                hold.with(|c| Ok(to_json(&c.contacts_list(include_deleted)?)))
                    .await
            }
            "contacts/get" => {
                let id = text(params, "id")?;
                hold.with(|c| Ok(to_json(&c.contact_get(&id)?))).await
            }
            "contacts/search" => {
                let query = optional(params, "query", text)?.unwrap_or_default();
                let filter = parse_filter(params)?;
                let limit = optional(params, "limit", number::<usize>)?.unwrap_or(100);
                hold.with(|c| Ok(to_json(&c.search_contacts(&query, filter, limit)?)))
                    .await
            }
            "contacts/groups" => hold.with(|c| Ok(to_json(&c.contact_groups()?))).await,
            "contacts/upsert" => {
                let id = optional(params, "id", text)?;
                let parent = optional(params, "parent", text)?;
                let input: ContactInput = parse(params, "input")?;
                hold.with(|c| {
                    Ok(to_json(&c.contact_upsert(
                        id.as_deref(),
                        parent.as_deref(),
                        input,
                    )?))
                })
                .await
            }
            "contacts/delete" => {
                let id = text(params, "id")?;
                let parent = optional(params, "parent", text)?;
                hold.with(|c| Ok(to_json(&c.contact_delete(&id, parent.as_deref())?)))
                    .await
            }
            "contacts/set_blocked" => {
                let id = text(params, "id")?;
                let blocked = params["blocked"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("missing blocked".into()))?;
                hold.with(|c| Ok(to_json(&c.contact_set_blocked(&id, blocked)?)))
                    .await
            }
            "contacts/block_account" => {
                let account_id = text(params, "account_id")?;
                let blocked = params["blocked"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("missing blocked".into()))?;
                hold.with(|c| {
                    c.contact_block_account(&account_id, blocked)?;
                    Ok(json!({ "blocked_accounts": c.blocked_accounts()? }))
                })
                .await
            }
            "contacts/block_external" => {
                let rule = text(params, "rule")?;
                let blocked = params["blocked"]
                    .as_bool()
                    .ok_or_else(|| Error::InvalidInput("missing blocked".into()))?;
                hold.with(|c| {
                    c.contact_block_external(&rule, blocked)?;
                    Ok(json!({
                        "projection": c.cached_contact_projection()?,
                        "pending_jobs": c.pending_contact_projection_jobs()?.len()
                    }))
                })
                .await
            }
            "contacts/mark_verified" => {
                let id = text(params, "id")?;
                let parent = optional(params, "parent", text)?;
                hold.with(|c| {
                    if let Some(revision) = parent {
                        ensure(
                            c.contact_get(&id)?.revision == revision,
                            Error::VersionConflict,
                        )?;
                    }
                    Ok(to_json(&c.contact_mark_verified(&id)?))
                })
                .await
            }
            "contacts/check_safety" => {
                if let Some(id) = optional(params, "id", text)? {
                    let revision = text(params, "parent")?;
                    return Ok(to_json(
                        &review_contact_identity(&hold, &id, &revision).await?,
                    ));
                }
                let account_id = text(params, "account_id")?;
                let resolved_handle_owner = optional(params, "resolved_handle_owner", text)?;
                let observed_reset_generation =
                    optional(params, "observed_reset_generation", number::<u64>)?;
                hold.with(|c| {
                    Ok(to_json(&c.check_contact_safety(
                        &account_id,
                        resolved_handle_owner.as_deref(),
                        observed_reset_generation,
                    )?))
                })
                .await
            }
            "contacts/confirm_identity_change" => {
                let id = text(params, "id")?;
                let new_account_id = optional(params, "new_account_id", text)?;
                let new_pinned_handle = optional(params, "new_pinned_handle", text)?;
                let new_reset_generation = optional(params, "new_reset_generation", number::<u64>)?;
                let parent = optional(params, "parent", text)?;
                hold.with(|c| {
                    if let Some(revision) = parent {
                        ensure(
                            c.contact_get(&id)?.revision == revision,
                            Error::VersionConflict,
                        )?;
                    }
                    Ok(to_json(&c.contact_confirm_identity_change(
                        &id,
                        new_account_id.as_deref(),
                        new_pinned_handle.as_deref(),
                        new_reset_generation,
                    )?))
                })
                .await
            }
            "contacts/projection" => {
                hold.with(|c| {
                    let projection = c.cached_contact_projection()?;
                    let pending = c.pending_contact_projection_jobs()?;
                    Ok(json!({
                        "projection": projection,
                        "pending_jobs": pending.len(),
                    }))
                })
                .await
            }
            "contacts/sync_projection" => {
                let projection = sync_contact_projections(&hold).await?;
                let pending = hold
                    .with(|c| Ok(c.pending_contact_projection_jobs()?.len()))
                    .await?;
                Ok(json!({
                    "projection": projection,
                    "pending_jobs": pending,
                }))
            }
            "contacts/names" => {
                hold.with(|c| Ok(to_json(&c.contact_display_names()?)))
                    .await
            }
            "contacts/export_vcard" => {
                hold.with(|c| Ok(json!({ "vcard": c.export_contacts_vcard()? })))
                    .await
            }
            "contacts/import_vcard" => {
                let vcard = text(params, "vcard")?;
                hold.with(|c| Ok(to_json(&c.import_contacts_vcard(&vcard)?)))
                    .await
            }
            _ => Err(Error::InvalidInput(format!("unknown method {method}"))),
        }
    }
}
