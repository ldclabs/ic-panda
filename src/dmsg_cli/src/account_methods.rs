//! The daemon methods of account security, recovery, name transfers, payout
//! revisions, the execution allowance and commerce maintenance. Changes
//! that sign with the device become approval requests; only a person
//! answers them, in the desktop approval window or at an interactive
//! terminal.

use crate::daemon::Daemon;
use crate::params::{account, hash, number, optional, parse, source, text, to_json};
use dmsg_client::{
    account::SetupRetries,
    approval_key,
    commerce::{self, Records},
    handle,
    hold::{Hold, Unlocked},
    security::{AccountChange, account_request},
    succession,
};
use dmsg_types::{DAY, Error, Hash, KeyPurpose, Result};
use serde_json::{Value, json};

impl Daemon {
    pub(crate) async fn initialize_account(&self) -> Result<Value> {
        let session = self.client().lock().await.session_generation();
        let _turn = self.turn("account/create").await;
        self.hold().ensure_login().await?;
        let check_session = |client: &dmsg_client::Client| {
            dmsg_types::ensure(client.session_generation() == session, Error::Locked)
        };
        let retries = SetupRetries::default();
        // Registration and root mutations share the client's single persisted
        // account journal. Serialize each attempt, releasing the client during
        // backoff and while the OS confirms the device.
        let prepared = retries
            .run(|| {
                self.under_lock(async |client| {
                    check_session(client)?;
                    client.prepare_initialize_account().await
                })
            })
            .await?;
        if prepared.is_some() {
            self.finish_setup_login_unlock(session, prepared, &retries)
                .await?;
        }
        let (account, generation) = retries
            .run(|| {
                self.under_lock_signing(async |client| {
                    check_session(client)?;
                    client.finish_initialize_account().await
                })
            })
            .await?;
        Ok(json!({"account": account.id.to_string(), "root_generation": generation}))
    }
}

/// The methods this module serves.
pub(crate) const METHODS: [&str; 55] = [
    "account/security",
    "account/hardware_policy",
    "device/key",
    "device/key_register",
    "device/key_request",
    "device/key_approve",
    "device/key_retire",
    "device/ensure_pq_keys",
    "device/label_set",
    "device/local_hint",
    "device/quota",
    "device/join_resolve",
    "device/join_active",
    "device/join_poll",
    "device/succession_request",
    "device/succession_review",
    "device/succession_approve",
    "device/successions",
    "device/succession_status",
    "device/succession_run",
    "device/succession_skip",
    "device/succession_cancel",
    "account/bind_request",
    "account/bind_accept",
    "account/bind_approve",
    "account/unbind",
    "account/policy",
    "account/recovery_delay",
    "account/recovery_policy",
    "account/pq_recovery_policy",
    "account/upgrade_pq_root",
    "recovery/status",
    "recovery/request",
    "recovery/complete",
    "recovery/generate_pq_kit",
    "recovery/verify_pq_kit",
    "recovery/reset_content_root",
    "recovery/dispute",
    "handle/transfer",
    "handle/transfer_commit",
    "handle/accept",
    "handle/operations",
    "handle/reconcile",
    "handle/token",
    "handle/forget",
    "attest/usage",
    "approval/quote",
    "ops/orders",
    "ops/transfers",
    "ops/claims",
    "ops/reconcile_order",
    "ops/process_transfer",
    "ops/revise_transfer",
    "ops/claim",
    "ops/sweep",
];

/// The events a method's success announces.
pub(crate) fn events_of(method: &str) -> &'static [&'static str] {
    match method {
        "account/bind_accept"
        | "recovery/request"
        | "recovery/complete"
        | "recovery/reset_content_root" => &["session/changed", "approval/changed"],
        "account/upgrade_pq_root" | "device/ensure_pq_keys" | "device/label_set" => {
            &["session/changed"]
        }
        "account/bind_approve"
        | "account/unbind"
        | "account/hardware_policy"
        | "device/key_register"
        | "device/key_approve"
        | "device/key_retire"
        | "account/policy"
        | "account/recovery_delay"
        | "account/recovery_policy"
        | "account/pq_recovery_policy"
        | "recovery/dispute"
        | "handle/transfer_commit"
        | "handle/accept"
        | "approval/quote"
        | "device/succession_approve" => &["approval/changed"],
        // Steps ask in the approval center or rotate cosigner keys.
        "device/succession_run" => &["approval/changed", "wallet/changed"],
        "device/succession_request" => &["wallet/changed"],
        _ => &[],
    }
}

/// An amount in base units, as a decimal string or a number.
fn amount(params: &Value, name: &str) -> Result<u128> {
    match &params[name] {
        Value::String(text) => text.parse().ok(),
        Value::Number(n) => n.as_u64().map(u128::from),
        _ => None,
    }
    .ok_or_else(|| Error::InvalidInput(format!("{name}: amount")))
}

fn purpose(name: &str) -> Result<KeyPurpose> {
    match name {
        "file_attestation" | "FileAttestation" => Ok(KeyPurpose::FileAttestation),
        "statement" | "Statement" => Ok(KeyPurpose::Statement),
        "app_action" | "AppAction" => Ok(KeyPurpose::AppAction),
        _ => Err(Error::InvalidInput(format!("purpose {name}"))),
    }
}

fn after(params: &Value) -> Result<Option<Hash>> {
    optional(params, "after", hash)
}

impl Daemon {
    /// Run one of [`METHODS`].
    pub(crate) async fn call_account(&self, method: &str, params: &Value) -> Result<Value> {
        match method {
            "handle/transfer" | "handle/accept" => {
                let shared = self.hold();
                let h = Unlocked::new(&shared).await?;
                if method == "handle/transfer" {
                    let (job, token) = handle::transfer_prepare(
                        &h,
                        &text(params, "name")?,
                        &account(params, "target")?,
                    )
                    .await?;
                    return Ok(json!({"operation":job.view(),"token":token}));
                }
                let job = handle::accept_prepare(&h, &text(params, "token")?).await?;
                return handle::request(&h, source(params)?, &job.id).await;
            }

            // The user home answers without the client.
            "account/security" => {
                return dmsg_client::security::account_security(&self.hold()).await;
            }
            "device/key" => return approval_key::status(&self.hold()).await,
            "device/key_register" => {
                let biometry_only = params["biometry_only"].as_bool().unwrap_or(false);
                return approval_key::register_request(
                    &self.hold(),
                    source(params)?,
                    biometry_only,
                )
                .await;
            }
            // The new key proves itself here, so the person is asked on
            // this device, without the client.
            "device/key_request" => {
                let biometry_only = params["biometry_only"].as_bool().unwrap_or(false);
                let h = self.hold();
                let token = approval_key::key_request(&h, biometry_only).await?;
                let mut view = h.with(|c| c.enrollment_fingerprints(&token)).await?;
                view["qr"] = json!(dmsg_client::qr::png_data(&token).ok());
                return Ok(view);
            }
            "device/key_approve" => {
                let (token, device) = (text(params, "token")?, text(params, "device")?);
                return approval_key::approve_request(
                    &self.hold(),
                    source(params)?,
                    &token,
                    &device,
                )
                .await;
            }
            "device/key_retire" => {
                let device = optional(params, "device", hash)?;
                return approval_key::retire_request(&self.hold(), source(params)?, device).await;
            }
            "device/ensure_pq_keys" => {
                self.hold().ensure_login().await?;
                let outcome = dmsg_client::account::sync_device_pq_keys(&self.hold()).await?;
                return Ok(to_json(&outcome));
            }
            "device/label_set" => {
                let device = hash(params, "device")?;
                let label = params["label"].as_str();
                let record =
                    dmsg_client::device_meta::set_device_label(&self.hold(), device, label).await?;
                self.request_content_sync();
                return Ok(to_json(&record));
            }
            "device/local_hint" => {
                let label = params["label"].as_str();
                let platform = params["platform"].as_str();
                let hint = self
                    .hold()
                    .with(|c| c.set_local_device_hint(label, platform))
                    .await?;
                return Ok(to_json(&hint));
            }
            "device/quota" => {
                return dmsg_client::account::current_account_device_quota(&self.hold()).await;
            }
            "device/join_resolve" => {
                return dmsg_client::account::resolve_join_target(
                    &self.hold(),
                    params["target"].as_str(),
                )
                .await;
            }
            "device/join_active" => {
                let replaces = optional(params, "replaces", hash)?;
                let mut view = dmsg_client::account::active_join_request(
                    &self.hold(),
                    params["target"].as_str(),
                    replaces,
                )
                .await?;
                if let Some(token) = view["token"].as_str() {
                    view["qr"] = json!(dmsg_client::qr::png_data(token).ok());
                }
                return Ok(view);
            }
            "device/join_poll" => {
                let hint = optional(params, "account", account)?;
                let before = self
                    .hold()
                    .with(|c| {
                        let s = c.session_state();
                        Ok((s.state, s.account))
                    })
                    .await?;
                let view = dmsg_client::account::poll_join_progress(&self.hold(), hint).await?;
                if let Ok(after) = self
                    .hold()
                    .with(|c| {
                        let s = c.session_state();
                        Ok((s.state, s.account))
                    })
                    .await
                    && after != before
                {
                    self.emit("session/changed", json!({"state": after.0}));
                }
                return Ok(view);
            }
            // The new device's keys prove themselves here, so the person is
            // asked on this device, without the client.
            "device/succession_request" => {
                let mut made =
                    succession::request(&self.hold(), hash(params, "predecessor")?).await?;
                let qr = made["token"]
                    .as_str()
                    .and_then(|token| dmsg_client::qr::png_data(token).ok());
                made["qr"] = json!(qr);
                return Ok(made);
            }
            "device/succession_review" => {
                return succession::review(&self.hold(), &text(params, "token")?).await;
            }
            "device/succession_approve" => {
                let token = text(params, "token")?;
                let device = params["device"].as_str().unwrap_or("");
                return succession::accept(&self.hold(), source(params)?, &token, device).await;
            }
            "device/successions" => {
                if params["trimmed"] == true {
                    return succession::list_trimmed(&self.hold()).await;
                }
                return succession::list(&self.hold()).await;
            }
            "device/succession_status" => {
                return succession::status(&self.hold(), hash(params, "id")?).await;
            }
            "device/succession_run" => {
                let (id, step) = (hash(params, "id")?, parse(params, "step")?);
                return succession::run(&self.hold(), source(params)?, id, step).await;
            }
            "device/succession_skip" => {
                let (id, step) = (hash(params, "id")?, parse(params, "step")?);
                let skipped = optional(params, "skipped", parse)?.unwrap_or_default();
                return succession::skip(&self.hold(), id, step, skipped).await;
            }
            "device/succession_cancel" => {
                return succession::cancel(&self.hold(), hash(params, "id")?).await;
            }
            "account/hardware_policy" => {
                let purposes = params["purposes"]
                    .as_array()
                    .ok_or_else(|| Error::InvalidInput("purposes".into()))?
                    .iter()
                    .map(|p| approval_key::purpose_named(p.as_str().unwrap_or_default()))
                    .collect::<Result<Vec<_>>>()?;
                return approval_key::policy_request(&self.hold(), source(params)?, purposes).await;
            }
            "recovery/status" => {
                return dmsg_client::recovery::status(&self.hold()).await;
            }
            "handle/transfer_commit" => {
                let id = text(params, "id")?;
                return handle::request(&self.hold(), source(params)?, &id).await;
            }
            // The registry and the user homes answer without the client.
            "handle/operations" => {
                if params["refresh"] == false {
                    return self
                        .hold()
                        .with(|c| Ok(Value::Array(c.handle_operations()?)))
                        .await;
                }
                return Ok(Value::Array(handle::operations(&self.hold()).await?));
            }
            "handle/token" => {
                let token = self
                    .client()
                    .lock()
                    .await
                    .handle_token(&text(params, "id")?)?;
                return Ok(json!({"token": token}));
            }
            "handle/forget" => {
                self.client()
                    .lock()
                    .await
                    .handle_forget(&text(params, "id")?)?;
                return Ok(json!({"forgotten": true}));
            }
            "attest/usage" => return dmsg_client::attest::execution_usage(&self.hold()).await,
            "ops/orders" => {
                return commerce::commerce_records(&self.hold(), Records::Orders, after(params)?)
                    .await;
            }
            "ops/transfers" => {
                return commerce::commerce_records(
                    &self.hold(),
                    Records::Transfers,
                    after(params)?,
                )
                .await;
            }
            "ops/claims" => {
                return commerce::commerce_records(&self.hold(), Records::Claims, after(params)?)
                    .await;
            }
            "ops/reconcile_order" => {
                return commerce::commerce_reconcile_order(&self.hold(), &hash(params, "id")?)
                    .await;
            }
            "ops/process_transfer" => {
                return commerce::commerce_process_transfer(&self.hold(), &hash(params, "id")?)
                    .await;
            }
            "ops/revise_transfer" => {
                let (id, fee) = (hash(params, "id")?, amount(params, "fee")?);
                return commerce::commerce_revise_transfer(&self.hold(), &id, fee).await;
            }
            "ops/claim" => {
                let refresh = params["refresh"].as_bool().unwrap_or(false);
                return commerce::commerce_claim(&self.hold(), &hash(params, "id")?, refresh).await;
            }
            "ops/sweep" => {
                return Ok(json!({"swept": commerce::commerce_sweep(&self.hold()).await?}));
            }
            // Requests for an account change read the account without the
            // client.
            "account/bind_approve" => {
                let request = self
                    .client()
                    .lock()
                    .await
                    .inspect_binding(&text(params, "token")?)?;
                if let Some(expected) = params["principal"]
                    .as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    && request.principal.to_text() != expected
                {
                    return Err(Error::InvalidInput(
                        "principal does not match the request".into(),
                    ));
                }
                let change = AccountChange::BindLogin {
                    principal: request.principal.to_text(),
                    nonce: request.nonce,
                };
                return account_request(&self.hold(), source(params)?, change).await;
            }
            "account/unbind" => {
                let principal = text(params, "principal")?;
                let change = AccountChange::RemoveLogin { principal };
                return account_request(&self.hold(), source(params)?, change).await;
            }
            "account/policy" => {
                let purposes = params["allowed_purposes"]
                    .as_array()
                    .map(|values| {
                        values
                            .iter()
                            .map(|p| purpose(p.as_str().unwrap_or_default()))
                            .collect::<Result<Vec<_>>>()
                    })
                    .transpose()?;
                return dmsg_client::security::policy_request(
                    &self.hold(),
                    source(params)?,
                    params["frozen"].as_bool(),
                    optional(params, "daily_executions", number)?,
                    purposes,
                )
                .await;
            }
            "account/recovery_delay" => {
                let days = number::<u64>(params, "days")?;
                let change = AccountChange::RecoveryDelay {
                    delay_ms: days.saturating_mul(DAY),
                };
                return account_request(&self.hold(), source(params)?, change).await;
            }
            "account/recovery_policy" => {
                let enabled = params["enabled"]
                    .as_bool()
                    .ok_or_else(|| dmsg_types::invalid("enabled"))?;
                let days = number::<u64>(params, "days")?;
                return account_request(
                    &self.hold(),
                    source(params)?,
                    AccountChange::RecoveryPolicy {
                        enabled,
                        delay_ms: days.saturating_mul(DAY),
                    },
                )
                .await;
            }
            "account/pq_recovery_policy" => {
                let takeover_enabled = params["takeover_enabled"]
                    .as_bool()
                    .ok_or_else(|| dmsg_types::invalid("takeover_enabled"))?;
                let days = number::<u64>(params, "days")?;
                let mode = text(params, "content_recovery")?;
                let kit_id = params["kit_id"].as_str();
                let rk_pub = params["rk_pub"].as_str();
                let content_recovery =
                    dmsg_client::pqc::parse_content_recovery_mode(&mode, kit_id, rk_pub)?;
                let pq_lock = serde_json::from_value::<Option<bool>>(params["pq_lock"].clone())
                    .map_err(|_| dmsg_types::invalid("pq_lock"))?;
                return dmsg_client::security::pq_recovery_policy_request(
                    &self.hold(),
                    source(params)?,
                    takeover_enabled,
                    days.saturating_mul(DAY),
                    content_recovery,
                    pq_lock,
                )
                .await;
            }
            "account/upgrade_pq_root" => {
                self.hold().ensure_login().await?;
                // Serialize root rotation with other account mutations.
                let generation = self
                    .under_lock_signing(async |client| client.upgrade_pq_root_if_ready().await)
                    .await?;
                return Ok(json!({
                    "upgraded": generation.is_some(),
                    "root_generation": generation,
                }));
            }
            "recovery/generate_pq_kit" => {
                let shared = self.hold();
                let _ = Unlocked::new(&shared).await?;
                return dmsg_client::pqc::generate_pq_recovery_kit_card();
            }
            "recovery/verify_pq_kit" => {
                dmsg_client::pqc::verify_pq_recovery_kit_readback(
                    &text(params, "card_text")?,
                    &text(params, "kit_id")?,
                    &text(params, "rk_pub")?,
                )?;
                return Ok(json!({"verified": true}));
            }
            "account/bind_accept" => {
                let account = account(params, "account")?;
                self.hold().ensure_login().await?;
                // Serialize accepting the binding with selecting its workspace.
                // The prepared hardware prompt can then run outside the lock.
                let prepared = self
                    .under_lock(async |client| client.prepare_bind_accept(&account).await)
                    .await?;
                return Ok(to_json(&self.finish_login_unlock(prepared).await?));
            }
            "recovery/complete" => {
                let pq_kit = match params["pq_kit"].as_str().map(str::trim) {
                    Some(card) if !card.is_empty() => {
                        Some(dmsg_client::pqc::PqRecoveryKit::parse_card_text(card)?)
                    }
                    _ => None,
                };
                self.hold().ensure_login().await?;
                // The takeover journal is serialized; its local hardware
                // confirmation must not hold Client while waiting for a person.
                let kit_digest = pq_kit.as_ref().map(|kit| kit.public_digest());
                let (prepared, session) = self
                    .under_lock(async |client| {
                        let prepared = client.prepare_recovery_with_kit_digest(kit_digest).await?;
                        Ok((prepared, client.session_generation()))
                    })
                    .await?;
                self.finish_login_unlock(prepared).await?;
                return self
                    .under_lock_signing(async |client| {
                        if client.session_generation() != session {
                            return Err(Error::Locked);
                        }
                        let status = match &pq_kit {
                            Some(kit) => client.recovery_complete_with_pq_kit(kit).await?,
                            None => client.recovery_complete().await?,
                        };
                        Ok(to_json(&status))
                    })
                    .await;
            }
            "recovery/reset_content_root" => {
                if params["confirm"].as_bool() != Some(true) {
                    return Err(dmsg_types::invalid("confirm"));
                }
                self.hold().ensure_login().await?;
                let (prepared, session) = self
                    .under_lock(async |client| {
                        let prepared = client.prepare_recovery_complete().await?;
                        Ok((prepared, client.session_generation()))
                    })
                    .await?;
                self.finish_login_unlock(prepared).await?;
                return self
                    .under_lock_signing(async |client| {
                        if client.session_generation() != session {
                            return Err(Error::Locked);
                        }
                        Ok(to_json(&client.recovery_reset_content_root().await?))
                    })
                    .await;
            }
            _ => {}
        }
        // Logins, recovery, handles and payments still wait on the IC under
        // the client.
        if matches!(
            method,
            "account/bind_request"
                | "recovery/request"
                | "recovery/dispute"
                | "handle/reconcile"
                | "approval/quote"
        ) {
            self.hold().ensure_login().await?;
        }
        self.under_lock(async |client| match method {
            "account/bind_request" => {
                let token = client.bind_request(&account(params, "account")?).await?;
                Ok(json!({"qr": dmsg_client::qr::png_data(&token)?, "token": token}))
            }
            "recovery/request" => client.recovery_request().await,
            "recovery/dispute" => {
                let status = client.recovery_status().await?;
                let op_id = status["pending"]["op_id"]
                    .as_str()
                    .and_then(|h| hex::decode(h).ok())
                    .and_then(|b| b.try_into().ok())
                    .map(Hash::new)
                    .ok_or(Error::NotFound)?;
                client
                    .account_request(source(params)?, AccountChange::DisputeRecovery { op_id })
                    .await
            }
            "handle/reconcile" => {
                let block = u64::try_from(amount(params, "block")?)
                    .map_err(|_| Error::InvalidInput("block: out of range".into()))?;
                client.handle_reconcile(&text(params, "id")?, block).await
            }
            "approval/quote" => {
                // The CLI names a request by a unique prefix.
                let id = client.approval_id(&text(params, "id")?)?;
                client
                    .approval_quote(&id, &text(params, "selection")?)
                    .await
            }
            _ => Err(Error::NotFound),
        })
        .await
    }
}
