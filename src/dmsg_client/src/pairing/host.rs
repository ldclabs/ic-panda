//! An administrator's one active relay invitation, scoped to its unlocked session.

use super::Receiver;
use crate::hold::{Hold, Unlocked};
use dmsg_types::{Error, Hash, Result};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex, PoisonError};

/// One invitation per host, fenced across cancellation and replacement.
#[derive(Default)]
pub struct InvitationHost {
    slot: Mutex<Slot>,
}

#[derive(Default)]
struct Slot {
    revision: u64,
    receiver: Option<Arc<Receiver>>,
}

impl InvitationHost {
    /// Replace the active invitation, preflighting the administrator before issuing an account QR.
    /// # Errors
    /// Propagates session, protocol and relay errors.
    pub async fn start<H: Hold>(&self, h: &H, with_login: bool) -> Result<Value> {
        self.start_with_options(h, with_login, false, None).await
    }

    /// Replace the active invitation with optional single-approval `dmsg-device-invite/4:`
    /// enrollment, quota preflight and optional replacement target `replaces`.
    ///
    /// When `single_enroll` is `true` and the account's plan device quota is full
    /// without `replaces`, returns `{ "route": "quota_full", "quota": ..., "replaceable_devices": ... }`
    /// without consuming a relay mailbox so the caller can choose a device to replace.
    pub async fn start_with_options<H: Hold>(
        &self,
        h: &H,
        with_login: bool,
        single_enroll: bool,
        replaces: Option<Hash>,
    ) -> Result<Value> {
        let (revision, previous) = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            slot.revision += 1;
            (slot.revision, slot.receiver.take())
        };
        if let Some(previous) = previous {
            let _ = previous.cancel(h).await;
        }
        let session = Unlocked::new(h).await?;
        let mut quota_view = None;
        let mut approval_key_required = false;
        if with_login || single_enroll {
            let state = crate::account::refreshed(&session).await?;
            approval_key_required = !state.info.hardware_policy.is_empty();
            let route = session.with(|c| c.invitation_route(&state)).await?;
            if route["route"] != "approve" {
                return Ok(route);
            }
            if single_enroll {
                let quota = crate::account::account_device_quota(
                    &session,
                    state.info.home_user,
                    &state.info.account_id,
                    &state.security,
                )
                .await;
                if quota["quota_full"] == true && replaces.is_none() {
                    return Ok(json!({
                        "route": "quota_full",
                        "account": state.info.account_id.to_string(),
                        "quota": quota,
                        "replaceable_devices": quota["replaceable_devices"],
                    }));
                }
                quota_view = Some(quota);
            }
        }
        let receiver = Arc::new(
            Receiver::register(
                &session,
                with_login,
                single_enroll,
                replaces,
                approval_key_required,
            )
            .await?,
        );
        let mut view = receiver.view()?;
        if let Some(quota) = quota_view {
            view["route"] = json!("approve");
            view["quota"] = quota;
        }
        {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.revision == revision {
                slot.receiver = Some(receiver);
                return Ok(view);
            }
        }
        let _ = receiver.cancel(h).await;
        Err(Error::VersionConflict)
    }

    /// Read the current invitation.
    /// # Errors
    /// Propagates session, protocol and relay errors.
    pub async fn status<H: Hold>(&self, h: &H, id: &str) -> Result<Value> {
        let receiver = self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .receiver
            .as_ref()
            .filter(|receiver| receiver.id() == id)
            .cloned()
            .ok_or(Error::NotFound)?;
        let result = receiver.status(h).await;
        // A reply must still belong to the currently displayed invitation.
        if !self
            .slot
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .receiver
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, &receiver))
        {
            return Err(Error::NotFound);
        }
        result
    }

    /// Discard this invitation and cancel its mailboxes.
    /// # Errors
    /// Propagates session, protocol and relay errors.
    pub async fn cancel<H: Hold>(&self, h: &H, id: &str) -> Result<()> {
        let receiver = {
            let mut slot = self.slot.lock().unwrap_or_else(PoisonError::into_inner);
            if slot
                .receiver
                .as_ref()
                .is_some_and(|receiver| receiver.id() == id)
            {
                slot.revision += 1;
                slot.receiver.take()
            } else {
                None
            }
        };
        if let Some(receiver) = receiver {
            receiver.cancel(h).await?;
        }
        Ok(())
    }
}
