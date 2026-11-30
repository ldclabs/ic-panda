//! Public mobile app version check exposed to iOS and Android over UniFFI.

use super::*;
use dmsg_client::cloud::Cloud;
use dmsg_client::updates::{ClientPlatform, check_client_update};
use dmsg_types::Environment;

/// Update availability evaluated against the configured relay's `/public/client-versions`.
#[derive(uniffi::Record, Clone, Debug, PartialEq, Eq)]
pub struct AppUpdateInfo {
    /// `"up_to_date"`, `"available"`, or `"required"`.
    pub status: String,
    /// Version reported by the running app.
    pub current_version: String,
    /// Published latest version for this platform, when present.
    pub latest_version: Option<String>,
    /// Published minimum supported version for this platform, when configured.
    pub min_version: Option<String>,
    /// Validated official store or release URL when an update is available or required.
    pub store_url: Option<String>,
    /// Latest published Android build number, if present in the manifest.
    pub latest_version_code: Option<u64>,
}

#[uniffi::export]
impl MobileEngine {
    /// Check the configured relay's public `/public/client-versions` manifest without authenticating.
    pub async fn check_app_update(
        &self,
        platform: String,
        current_version: String,
        current_build: Option<u64>,
    ) -> Result<AppUpdateInfo> {
        let platform = ClientPlatform::parse(&platform)?;
        let relay = self.config.relay.clone();
        let local = self.config.environment == Environment::Local;
        let result = runtime()
            .spawn(async move {
                let cloud = Cloud::new(&relay, local)?;
                check_client_update(&cloud, platform, &current_version, current_build).await
            })
            .await
            .map_err(|_| Error::Unavailable("app update check".into()))??;
        Ok(AppUpdateInfo {
            status: result.kind.as_str().into(),
            current_version: result.current_version,
            latest_version: result.latest_version,
            min_version: result.min_version,
            store_url: result.store_url,
            latest_version_code: result.latest_version_code,
        })
    }
}
