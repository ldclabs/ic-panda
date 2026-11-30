//! Public mobile client version checking against the configured relay's
//! `/public/client-versions` manifest.

use crate::cloud::Cloud;
use dmsg_types::{Error, Result};
use serde::Deserialize;
use serde_json::Value as Json;
use std::cmp::Ordering;
use url::Url;

/// Canonical App Store listing for dMsg on iOS.
pub const DEFAULT_IOS_STORE_URL: &str = "https://apps.apple.com/app/id6827050680";

/// Canonical Google Play listing for dMsg on Android (`gms` builds).
pub const DEFAULT_ANDROID_PLAY_URL: &str =
    "https://play.google.com/store/apps/details?id=net.dmsg.android";

/// Canonical release page for direct Android (`none`) builds.
pub const DEFAULT_ANDROID_RELEASE_URL: &str = "https://github.com/ldclabs/ic-panda/releases";

/// Public relay path serving the client version manifest.
pub const CLIENT_VERSIONS_PATH: &str = "/public/client-versions";

/// Target mobile platform and distribution channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientPlatform {
    /// iOS App Store distribution.
    Ios,
    /// Android Google Play (`gms`) distribution.
    AndroidGms,
    /// Android direct (`none`) distribution without Google services.
    AndroidDirect,
}

impl ClientPlatform {
    /// Parse a wire platform identifier (`"ios"`, `"android_gms"`, `"android_direct"`).
    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "ios" => Ok(Self::Ios),
            "android_gms" => Ok(Self::AndroidGms),
            "android_direct" => Ok(Self::AndroidDirect),
            _ => Err(dmsg_types::invalid("platform")),
        }
    }

    /// Return the default official download/store URL for this platform.
    pub const fn default_store_url(self) -> &'static str {
        match self {
            Self::Ios => DEFAULT_IOS_STORE_URL,
            Self::AndroidGms => DEFAULT_ANDROID_PLAY_URL,
            Self::AndroidDirect => DEFAULT_ANDROID_RELEASE_URL,
        }
    }
}

/// Update availability classification relative to the running client version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateKind {
    /// Running version meets or exceeds the published version (or no manifest entry exists).
    UpToDate,
    /// A newer version is published in the store.
    Available,
    /// Running version is below the published minimum supported version.
    Required,
}

impl UpdateKind {
    /// Stable wire string (`"up_to_date"`, `"available"`, `"required"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::UpToDate => "up_to_date",
            Self::Available => "available",
            Self::Required => "required",
        }
    }
}

/// Evaluated update check result for one mobile client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClientUpdateStatus {
    /// Whether the client is up to date, has an optional update, or is below the minimum version.
    pub kind: UpdateKind,
    /// Version string reported by the running client.
    pub current_version: String,
    /// Latest published version string for this platform, if present in the manifest.
    pub latest_version: Option<String>,
    /// Latest published Android build number, if present in the manifest.
    pub latest_version_code: Option<u64>,
    /// Minimum supported version string for this platform, if configured.
    pub min_version: Option<String>,
    /// Validated official store or release URL when an update is available or required.
    pub store_url: Option<String>,
}

#[derive(Deserialize)]
struct Manifest {
    ios: Option<IosEntry>,
    android: Option<AndroidEntry>,
}

#[derive(Deserialize)]
struct IosEntry {
    latest_version: String,
    #[serde(default)]
    min_version: Option<String>,
    #[serde(default)]
    store_url: Option<String>,
}

#[derive(Deserialize)]
struct AndroidEntry {
    latest_version: String,
    latest_version_code: u64,
    #[serde(default)]
    min_version: Option<String>,
    #[serde(default)]
    min_version_code: Option<u64>,
    #[serde(default)]
    play_url: Option<String>,
    #[serde(default)]
    release_url: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SemVer {
    major: u64,
    minor: u64,
    patch: u64,
    prerelease: bool,
}

fn parse_segment(raw: &str) -> Option<u64> {
    if raw.is_empty() || (raw.len() > 1 && raw.starts_with('0')) {
        return None;
    }
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok()
}

fn parse_semver(raw: &str) -> Option<SemVer> {
    let trimmed = raw.trim();
    let without_build = trimmed.split('+').next()?;
    let (core, prerelease) = match without_build.split_once('-') {
        Some((core, pre)) if !pre.is_empty() => (core, true),
        Some(_) => return None,
        None => (without_build, false),
    };
    let mut parts = core.split('.');
    let major = parse_segment(parts.next()?)?;
    let minor = parse_segment(parts.next()?)?;
    let patch = parse_segment(parts.next()?)?;
    if parts.next().is_some() {
        return None;
    }
    Some(SemVer {
        major,
        minor,
        patch,
        prerelease,
    })
}

fn compare_semver(left: SemVer, right: SemVer) -> Ordering {
    (left.major, left.minor, left.patch)
        .cmp(&(right.major, right.minor, right.patch))
        .then_with(|| match (left.prerelease, right.prerelease) {
            (true, false) => Ordering::Less,
            (false, true) => Ordering::Greater,
            _ => Ordering::Equal,
        })
}

fn is_older_semver(current: SemVer, target: &str) -> bool {
    parse_semver(target).is_some_and(|parsed| {
        !parsed.prerelease && compare_semver(current, parsed) == Ordering::Less
    })
}

fn validated_store_url(candidate: Option<&str>, platform: ClientPlatform) -> String {
    if let Some(raw) = candidate
        && let Ok(url) = Url::parse(raw)
        && url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
    {
        let allowed = match platform {
            ClientPlatform::Ios => {
                url.host_str() == Some("apps.apple.com")
                    && url.path().trim_end_matches('/').ends_with("/id6827050680")
            }
            ClientPlatform::AndroidGms => {
                let mut ids = url.query_pairs().filter(|(k, _)| k == "id");
                url.host_str() == Some("play.google.com")
                    && url.path() == "/store/apps/details"
                    && ids.next().is_some_and(|(_, id)| id == "net.dmsg.android")
                    && ids.next().is_none()
            }
            ClientPlatform::AndroidDirect => {
                (url.host_str() == Some("github.com")
                    && (url.path() == "/ldclabs/ic-panda/releases"
                        || url.path().starts_with("/ldclabs/ic-panda/releases/")))
                    || url.host_str() == Some("dmsg.net")
            }
        };
        if allowed {
            return url.to_string();
        }
    }
    platform.default_store_url().into()
}

/// Evaluate a parsed `/public/client-versions` JSON payload for the running client.
///
/// # Errors
/// Returns `Error::InvalidInput` if `current_version` is not a valid SemVer string, or
/// `Error::IntegrityFailed` if the manifest JSON shape is invalid.
pub fn evaluate_manifest(
    payload: &Json,
    platform: ClientPlatform,
    current_version: &str,
    current_build: Option<u64>,
) -> Result<ClientUpdateStatus> {
    let current = parse_semver(current_version).ok_or_else(|| dmsg_types::invalid("version"))?;
    let manifest: Manifest =
        serde_json::from_value(payload.clone()).map_err(|_| Error::IntegrityFailed)?;

    let mut status = ClientUpdateStatus {
        kind: UpdateKind::UpToDate,
        current_version: current_version.trim().into(),
        latest_version: None,
        latest_version_code: None,
        min_version: None,
        store_url: None,
    };

    match platform {
        ClientPlatform::Ios => {
            let Some(entry) = manifest.ios else {
                return Ok(status);
            };
            let Some(latest) = parse_semver(&entry.latest_version).filter(|v| !v.prerelease) else {
                return Err(Error::IntegrityFailed);
            };
            status.latest_version = Some(entry.latest_version);
            status.min_version = entry.min_version;
            if compare_semver(current, latest) == Ordering::Less {
                let required = status
                    .min_version
                    .as_deref()
                    .is_some_and(|min| is_older_semver(current, min));
                status.kind = if required {
                    UpdateKind::Required
                } else {
                    UpdateKind::Available
                };
                status.store_url = Some(validated_store_url(entry.store_url.as_deref(), platform));
            }
        }
        ClientPlatform::AndroidGms | ClientPlatform::AndroidDirect => {
            let Some(entry) = manifest.android else {
                return Ok(status);
            };
            let Some(latest) = parse_semver(&entry.latest_version).filter(|v| !v.prerelease) else {
                return Err(Error::IntegrityFailed);
            };
            if entry.latest_version_code == 0 {
                return Err(Error::IntegrityFailed);
            }
            status.latest_version = Some(entry.latest_version);
            status.latest_version_code = Some(entry.latest_version_code);
            status.min_version = entry.min_version;

            let current_build = current_build.filter(|&code| code > 0);
            // Android stores identify releases by versionCode, including rebuilds with the same name.
            let available = current_build.map_or_else(
                || compare_semver(current, latest) == Ordering::Less,
                |code| code < entry.latest_version_code,
            );
            if !available {
                return Ok(status);
            }
            let required = entry
                .min_version_code
                .is_some_and(|min| current_build.is_some_and(|code| code < min))
                || status
                    .min_version
                    .as_deref()
                    .is_some_and(|min| is_older_semver(current, min));
            let candidate = match platform {
                ClientPlatform::AndroidGms => entry.play_url.as_deref(),
                ClientPlatform::AndroidDirect => entry.release_url.as_deref(),
                ClientPlatform::Ios => unreachable!(),
            };
            status.kind = if required {
                UpdateKind::Required
            } else {
                UpdateKind::Available
            };
            status.store_url = Some(validated_store_url(candidate, platform));
        }
    }
    Ok(status)
}

/// Fetch `/public/client-versions` from the relay and evaluate update status locally.
///
/// If the relay returns `404 Not Found` (older deployment without this endpoint),
/// returns [`UpdateKind::UpToDate`] without error.
///
/// # Errors
/// Returns `Error::InvalidInput` for invalid version strings, or relay/network errors.
pub async fn check_client_update(
    cloud: &Cloud,
    platform: ClientPlatform,
    current_version: &str,
    current_build: Option<u64>,
) -> Result<ClientUpdateStatus> {
    parse_semver(current_version).ok_or_else(|| dmsg_types::invalid("version"))?;
    let Some(payload) = cloud.public(CLIENT_VERSIONS_PATH).await? else {
        return Ok(ClientUpdateStatus {
            kind: UpdateKind::UpToDate,
            current_version: current_version.trim().into(),
            latest_version: None,
            latest_version_code: None,
            min_version: None,
            store_url: None,
        });
    };
    evaluate_manifest(&payload, platform, current_version, current_build)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ios_version_comparison_respects_semver_and_reviewer_builds() {
        let manifest = json!({
            "ios": {
                "latest_version": "1.10.0",
                "min_version": "1.2.0",
                "store_url": "https://apps.apple.com/app/id6827050680"
            },
            "android": null
        });

        // Up to date and newer reviewer builds must never prompt.
        for version in ["1.10.0", "1.10.1", "2.0.0"] {
            let status = evaluate_manifest(&manifest, ClientPlatform::Ios, version, None).unwrap();
            assert_eq!(status.kind, UpdateKind::UpToDate, "{version}");
            assert_eq!(status.store_url, None);
        }

        // Older minor (1.9.0 < 1.10.0, not lexicographical).
        let available = evaluate_manifest(&manifest, ClientPlatform::Ios, "1.9.0", None).unwrap();
        assert_eq!(available.kind, UpdateKind::Available);
        assert_eq!(available.latest_version.as_deref(), Some("1.10.0"));
        assert_eq!(available.store_url.as_deref(), Some(DEFAULT_IOS_STORE_URL));

        // Prerelease of the latest version is older than the stable release.
        let pre = evaluate_manifest(&manifest, ClientPlatform::Ios, "1.10.0-beta.1", None).unwrap();
        assert_eq!(pre.kind, UpdateKind::Available);

        // Below minimum supported version.
        let required = evaluate_manifest(&manifest, ClientPlatform::Ios, "1.1.9", None).unwrap();
        assert_eq!(required.kind, UpdateKind::Required);
        assert_eq!(required.min_version.as_deref(), Some("1.2.0"));
        assert_eq!(required.store_url.as_deref(), Some(DEFAULT_IOS_STORE_URL));
    }

    #[test]
    fn android_comparison_checks_version_code_and_channel_urls() {
        let manifest = json!({
            "ios": null,
            "android": {
                "latest_version": "1.2.0",
                "latest_version_code": 15,
                "min_version": "1.0.5",
                "min_version_code": 10,
                "play_url": "https://play.google.com/store/apps/details?id=net.dmsg.android",
                "release_url": "https://github.com/ldclabs/ic-panda/releases"
            }
        });

        // Current matches latest.
        let same =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.2.0", Some(15)).unwrap();
        assert_eq!(same.kind, UpdateKind::UpToDate);

        // Reviewer build with higher versionCode never prompts even if versionName matches.
        let review =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.2.0", Some(16)).unwrap();
        assert_eq!(review.kind, UpdateKind::UpToDate);

        // GMS channel points to Play Store; direct channel points to GitHub releases.
        let gms =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.1.0", Some(13)).unwrap();
        assert_eq!(gms.kind, UpdateKind::Available);
        assert_eq!(gms.store_url.as_deref(), Some(DEFAULT_ANDROID_PLAY_URL));

        let direct =
            evaluate_manifest(&manifest, ClientPlatform::AndroidDirect, "1.1.0", Some(13)).unwrap();
        assert_eq!(direct.kind, UpdateKind::Available);
        assert_eq!(
            direct.store_url.as_deref(),
            Some(DEFAULT_ANDROID_RELEASE_URL)
        );

        // Same versionName but newer hotfix versionCode triggers optional update.
        let hotfix =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.2.0", Some(14)).unwrap();
        assert_eq!(hotfix.kind, UpdateKind::Available);
        assert_eq!(hotfix.latest_version_code, Some(15));

        let same_code =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.0.0", Some(15)).unwrap();
        assert_eq!(same_code.kind, UpdateKind::UpToDate);
        assert_eq!(same_code.store_url, None);

        let version_only =
            evaluate_manifest(&manifest, ClientPlatform::AndroidDirect, "1.1.0", None).unwrap();
        assert_eq!(version_only.kind, UpdateKind::Available);

        // Below min_version_code triggers required update.
        let required =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.1.0", Some(9)).unwrap();
        assert_eq!(required.kind, UpdateKind::Required);
    }

    #[test]
    fn untrusted_store_urls_fall_back_to_official_defaults() {
        let manifest = json!({
            "ios": {
                "latest_version": "2.0.0",
                "store_url": "https://apps.apple.com/app/id123456789"
            },
            "android": {
                "latest_version": "2.0.0",
                "latest_version_code": 20,
                "play_url": "https://play.google.com/store/apps/details?id=net.dmsg.android&id=com.other.app",
                "release_url": "https://github.com/ldclabs/ic-panda/releases-preview"
            }
        });

        let ios = evaluate_manifest(&manifest, ClientPlatform::Ios, "1.0.0", None).unwrap();
        assert_eq!(ios.store_url.as_deref(), Some(DEFAULT_IOS_STORE_URL));

        let gms =
            evaluate_manifest(&manifest, ClientPlatform::AndroidGms, "1.0.0", Some(1)).unwrap();
        assert_eq!(gms.store_url.as_deref(), Some(DEFAULT_ANDROID_PLAY_URL));

        let direct =
            evaluate_manifest(&manifest, ClientPlatform::AndroidDirect, "1.0.0", Some(1)).unwrap();
        assert_eq!(
            direct.store_url.as_deref(),
            Some(DEFAULT_ANDROID_RELEASE_URL)
        );
    }

    #[test]
    fn missing_platform_entry_reports_up_to_date_and_invalid_version_errors() {
        let empty = json!({ "ios": null, "android": null });
        let status = evaluate_manifest(&empty, ClientPlatform::Ios, "1.3.2", None).unwrap();
        assert_eq!(status.kind, UpdateKind::UpToDate);
        assert!(evaluate_manifest(&empty, ClientPlatform::Ios, "not-a-version", None).is_err());
    }

    async fn serve_once(status_line: &'static str, body: &'static str) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut req = [0u8; 1024];
            let _ = stream.read(&mut req).await;
            let response = format!(
                "{status_line}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = stream.write_all(response.as_bytes()).await;
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn check_client_update_reads_public_manifest_and_handles_missing_endpoint() {
        let origin = serve_once(
            "HTTP/1.1 200 OK",
            r#"{"ok":true,"data":{"ios":{"latest_version":"1.4.0","min_version":null,"store_url":"https://apps.apple.com/app/id6827050680"},"android":{"latest_version":"1.2.0","latest_version_code":14,"min_version":null,"min_version_code":null,"play_url":"https://play.google.com/store/apps/details?id=net.dmsg.android","release_url":"https://github.com/ldclabs/ic-panda/releases"}}}"#,
        )
        .await;
        let cloud = Cloud::new(&origin, true).unwrap();
        let ios = check_client_update(&cloud, ClientPlatform::Ios, "1.3.2", None)
            .await
            .unwrap();
        assert_eq!(ios.kind, UpdateKind::Available);
        assert_eq!(ios.latest_version.as_deref(), Some("1.4.0"));
        assert_eq!(ios.store_url.as_deref(), Some(DEFAULT_IOS_STORE_URL));

        let missing = serve_once(
            "HTTP/1.1 404 Not Found",
            r#"{"ok":false,"error":{"code":"NOT_FOUND","message":"Not found"}}"#,
        )
        .await;
        let old_cloud = Cloud::new(&missing, true).unwrap();
        let fallback =
            check_client_update(&old_cloud, ClientPlatform::AndroidGms, "1.1.0", Some(13))
                .await
                .unwrap();
        assert_eq!(fallback.kind, UpdateKind::UpToDate);
        assert_eq!(fallback.latest_version, None);
    }
}
