//! Named account-security operations. Native key handles, authorization tokens
//! and signable commitments never cross the public MobileEngine API.

use crate::{
    MobileEngine, ObjectSnapshot,
    error::{MobileError, Result},
    runtime,
};
use dmsg_client::{approval_key, client::LoginUnlock, hold::Hold};
use dmsg_types::{Error, Hash, ensure, ensure_valid};

/// Map failures of a known hardware step without relabelling network or
/// protocol-integrity errors from the surrounding operation.
pub(crate) fn hardware_failure(error: Error) -> MobileError {
    match error {
        Error::Forbidden => MobileError::Failure {
            code: "CANCELLED".into(),
        },
        Error::IntegrityFailed => MobileError::Failure {
            code: "HARDWARE_KEY_INVALIDATED".into(),
        },
        Error::Unavailable(ref message) if message.starts_with("hardware: ") => error.into(),
        Error::Unavailable(_) => MobileError::Failure {
            code: "HARDWARE_UNAVAILABLE".into(),
        },
        other => other.into(),
    }
}

impl MobileEngine {
    /// Complete a login's optional hardware step. `generation` is captured by
    /// the caller before preparation; it is never read again to accept work.
    pub(crate) async fn finish_login_unlock(
        &self,
        generation: u64,
        prepared: Option<LoginUnlock>,
    ) -> Result<()> {
        self.finish_login_unlock_inner(generation, prepared, None)
            .await
    }

    /// Complete a setup login unlock, retrying transient network or replica
    /// checks without prompting hardware presence again.
    pub(crate) async fn finish_setup_login_unlock(
        &self,
        generation: u64,
        prepared: Option<LoginUnlock>,
        retries: &dmsg_client::account::SetupRetries,
    ) -> Result<()> {
        self.finish_login_unlock_inner(generation, prepared, Some(retries))
            .await
    }

    async fn finish_login_unlock_inner(
        &self,
        generation: u64,
        prepared: Option<LoginUnlock>,
        retries: Option<&dmsg_client::account::SetupRetries>,
    ) -> Result<()> {
        let Some(prepared) = prepared else {
            return Ok(());
        };
        let (prepared, key) = runtime()
            .spawn_blocking(move || {
                let key = prepared.open();
                (prepared, key)
            })
            .await
            .map_err(|_| MobileError::Failure {
                code: "HARDWARE_UNAVAILABLE".into(),
            })?;
        let failure = key.as_ref().err().cloned().map(hardware_failure);
        let pending = std::sync::Arc::new(std::sync::Mutex::new(Some((prepared, key))));
        let attempt = || {
            let pending = std::sync::Arc::clone(&pending);
            let inner = self.host.inner.clone();
            async move {
                let mut item = pending.lock().unwrap_or_else(|e| e.into_inner()).take();
                let (result, item) = inner
                    .run_at(generation, move |c| {
                        Box::pin(async move {
                            let result = c.try_complete_login_unlock(&mut item).await.map(|_| ());
                            Ok((result, item))
                        })
                    })
                    .await?;
                if result.is_err() {
                    *pending.lock().unwrap_or_else(|e| e.into_inner()) = item;
                }
                result
            }
        };
        let completed = match retries {
            Some(retries) => retries.run(attempt).await,
            None => attempt().await,
        };
        // Session invalidation wins over a late hardware error.
        if matches!(completed, Err(Error::Locked)) {
            return Err(Error::Locked.into());
        }
        if let Some(error) = failure {
            return Err(error);
        }
        completed?;
        Ok(())
    }
}

#[uniffi::export]
impl MobileEngine {
    /// Independent system copies inherit the local binding's authentication
    /// policy. This read never refreshes account authority over the network.
    pub async fn system_export_policy(&self) -> Result<ObjectSnapshot> {
        let biometry_available = self.platform.supports_biometry_only();
        self.held_object(move |h| {
            Box::pin(async move {
                h.with(|c| {
                    let binding = c.device_binding_status()?;
                    let bound = binding["device_bound"]
                        .as_bool()
                        .ok_or(Error::IntegrityFailed)?;
                    ensure(
                        !bound || binding["bound_key_available"].as_bool() == Some(true),
                        Error::IntegrityFailed,
                    )?;
                    let biometry_only = if bound {
                        binding["bound_biometry_only"]
                            .as_bool()
                            .ok_or(Error::IntegrityFailed)?
                    } else {
                        false
                    };
                    Ok(serde_json::json!({
                        "biometry_only": biometry_only,
                        "biometry_available": biometry_available,
                        "autofill_biometry_only": c.autofill_biometry_only()?,
                    }))
                })
                .await
            })
        })
        .await
    }

    pub async fn hardware_security(&self) -> Result<ObjectSnapshot> {
        self.held_object(|h| Box::pin(async { approval_key::owner_security_status(h).await }))
            .await
    }

    pub async fn register_approval_key(&self, biometry_only: bool) -> Result<ObjectSnapshot> {
        self.held_object(move |h| {
            Box::pin(async move { approval_key::register_request(h, "gui", biometry_only).await })
        })
        .await
    }

    pub async fn approval_key_request(&self, biometry_only: bool) -> Result<ObjectSnapshot> {
        let generation = self.host.generation();
        let prepared = self
            .held(move |h| {
                Box::pin(async move { approval_key::prepare_key_request(h, biometry_only).await })
            })
            .await?;
        let _signature = prepared.cancellation();
        let host = self.host.inner.clone();
        let proved = runtime()
            .spawn_blocking(move || {
                ensure(generation == host.generation(), Error::Locked)?;
                prepared.prove()
            })
            .await
            .map_err(|_| MobileError::Failure {
                code: "HARDWARE_UNAVAILABLE".into(),
            })?;
        ensure(generation == self.host.inner.generation(), Error::Locked)?;
        let proved = proved.map_err(hardware_failure)?;
        let json = self
            .held(move |h| {
                Box::pin(async move {
                    let token = approval_key::complete_key_request(h, proved).await?;
                    h.with(|c| Ok(c.enrollment_fingerprints(&token)?.to_string()))
                        .await
                })
            })
            .await?;
        Ok(ObjectSnapshot { generation, json })
    }

    pub async fn approve_approval_key(
        &self,
        token: String,
        device: String,
    ) -> Result<ObjectSnapshot> {
        ensure_valid(
            token.len() <= 16 * 1024 && device.len() == 64,
            "approval key request",
        )?;
        self.held_object(move |h| {
            Box::pin(async move { approval_key::approve_request(h, "gui", &token, &device).await })
        })
        .await
    }

    pub async fn retire_approval_key(&self, device: Option<String>) -> Result<ObjectSnapshot> {
        let device = device
            .map(|value| {
                let bytes: [u8; 32] = hex::decode(value)
                    .ok()
                    .and_then(|b| b.try_into().ok())
                    .ok_or_else(|| dmsg_types::invalid("device"))?;
                Ok::<_, Error>(Hash::new(bytes))
            })
            .transpose()?;
        self.held_object(move |h| {
            Box::pin(async move { approval_key::retire_request(h, "gui", device).await })
        })
        .await
    }

    pub async fn set_hardware_policy(&self, purposes: Vec<String>) -> Result<ObjectSnapshot> {
        ensure_valid(purposes.len() <= 5, "hardware purposes")?;
        let purposes = purposes
            .iter()
            .map(|p| approval_key::purpose_named(p))
            .collect::<dmsg_types::Result<Vec<_>>>()?;
        self.held_object(move |h| {
            Box::pin(async move { approval_key::policy_request(h, "gui", purposes).await })
        })
        .await
    }

    pub async fn set_device_bound(
        &self,
        enabled: bool,
        biometry_only: bool,
    ) -> Result<ObjectSnapshot> {
        self.held(|h| {
            Box::pin(async {
                use dmsg_client::hold::Hold;
                h.with(|c| c.display_session().map(|_| ())).await?;
                h.ensure_login().await
            })
        })
        .await?;
        let generation = self.host.generation();
        let json = if enabled {
            let prepared = self
                .host
                .run_at(generation, move |c| {
                    Box::pin(async move { c.prepare_device_binding(biometry_only) })
                })
                .await?;
            let opened = runtime()
                .spawn_blocking(move || prepared.open())
                .await
                .map_err(|_| MobileError::Failure {
                    code: "HARDWARE_UNAVAILABLE".into(),
                })?;
            ensure(generation == self.host.inner.generation(), Error::Locked)?;
            let opened = opened.map_err(hardware_failure)?;
            self.host
                .run_at(generation, move |c| {
                    Box::pin(async move {
                        c.complete_device_binding(opened)
                            .await
                            .map(|v| v.to_string())
                    })
                })
                .await?
        } else {
            let (prepared, logged_out) = self
                .host
                .run_at(generation, |c| {
                    Box::pin(async {
                        let prepared = c.prepare_unbind_device().await?;
                        let logged_out = c.status()?.state == "logged_out";
                        Ok((prepared, logged_out))
                    })
                })
                .await?;
            if let Some(prepared) = prepared {
                let (prepared, key) = runtime()
                    .spawn_blocking(move || {
                        let key = prepared.open();
                        (prepared, key)
                    })
                    .await
                    .map_err(|_| MobileError::Failure {
                        code: "HARDWARE_UNAVAILABLE".into(),
                    })?;
                ensure(generation == self.host.inner.generation(), Error::Locked)?;
                self.host
                    .run_at(generation, move |c| {
                        Box::pin(async move {
                            c.complete_optional_fast_unlock(prepared, key)?;
                            c.device_binding_status().map(|v| v.to_string())
                        })
                    })
                    .await?
            } else if logged_out {
                serde_json::json!({"device_bound": false}).to_string()
            } else {
                self.host
                    .run_at(generation, |c| {
                        Box::pin(async { c.device_binding_status().map(|v| v.to_string()) })
                    })
                    .await?
            }
        };
        Ok(ObjectSnapshot { generation, json })
    }

    /// Migrate this workspace's device-bound hardware slot to the platform's
    /// current hardware tier (e.g., `rsa-oaep-v1` to `aes-gcm-256-v1`, or
    /// `se-p256-v1` to `se-hybrid-v1`) without unbinding.
    pub async fn migrate_device_bound(&self) -> Result<ObjectSnapshot> {
        self.held(|h| {
            Box::pin(async {
                use dmsg_client::hold::Hold;
                h.with(|c| c.display_session().map(|_| ())).await?;
                h.ensure_login().await
            })
        })
        .await?;
        let generation = self.host.generation();
        let prepared = self
            .host
            .run_at(generation, |c| {
                Box::pin(async { c.prepare_migrate_device_binding() })
            })
            .await?;
        let opened = runtime()
            .spawn_blocking(move || prepared.open())
            .await
            .map_err(|_| MobileError::Failure {
                code: "HARDWARE_UNAVAILABLE".into(),
            })?;
        ensure(generation == self.host.inner.generation(), Error::Locked)?;
        let opened = opened.map_err(hardware_failure)?;
        let json = self
            .host
            .run_at(generation, move |c| {
                Box::pin(async move {
                    c.complete_migrate_device_binding(opened)
                        .await
                        .map(|v| v.to_string())
                })
            })
            .await?;
        Ok(ObjectSnapshot { generation, json })
    }
}
