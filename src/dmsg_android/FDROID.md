# Publishing dMsg to F-Droid (Official Main Repository)

The standalone Android APK (`productionNoneRelease`, `arm64-v8a`, no GMS or Firebase) is built for GitHub Releases. The F-Droid submission uses [Reproducible Builds](https://f-droid.org/docs/Reproducible_Builds/) so F-Droid can verify and distribute the same signed APK after acceptance.

## 1. Signing identity and service admission (one-time setup)

The standalone direct/F-Droid release certificate is isolated from the Google Play upload key and pinned in [scripts/android/direct-signing.json](../../scripts/android/direct-signing.json):

- Package ID: `net.dmsg.android`
- ABI: `arm64-v8a`
- Release asset name: `dMsg-android-arm64.apk`
- Certificate SHA-256 (colon): `69:6F:8D:DF:D9:9D:92:9D:5A:09:42:C4:27:B4:A5:29:11:E3:13:FC:83:A5:54:3E:B4:6C:91:FE:B8:2A:5E:D3`
- Certificate SHA-256 (hex / `AllowedAPKSigningKeys`): `696f8ddfd99d929d5a0942c427b4a52911e313fc83a5543eb46c91feb82a5ed3`

Before users sign in or register passkeys on the standalone/F-Droid APK, publish the updated trust files through SNS governance:

1. Deploy `src/dmsg_frontend` so `https://dmsg.net/.well-known/assetlinks.json` includes the direct release SHA-256.
2. Deploy `src/dmsg_connect` so `https://connect.dmsg.net/.well-known/assetlinks.json` includes the direct release SHA-256.
3. Run `bash scripts/android/make-signer-proposal.sh`, review `proposal-message.json`, and submit with `quill send proposal-message.json` to call `admin_set_android_signers` on `dmsg_auth`.

## 2. GitHub Actions release secrets (one-time setup)

Configure the following secrets in GitHub **Settings → Environments → `dmsg-release`**:

- `ANDROID_DIRECT_KEYSTORE_BASE64`: Base64 of `net.dmsg.android-direct.p12` (`base64 -i "$HOME/Library/Application Support/dMsg/DirectSigning/net.dmsg.android-direct.p12" | tr -d '\n'`)
- `ANDROID_DIRECT_STORE_PASSWORD`: Keystore password (on macOS: `security find-generic-password -w -s net.dmsg.android.direct-release -a dmsg-direct`)
- `ANDROID_DIRECT_KEY_PASSWORD`: Same password as `ANDROID_DIRECT_STORE_PASSWORD`

Back up the `.p12` file and password in an offline encrypted vault; losing this key breaks in-place upgrades for all GitHub Direct APK and F-Droid installations.

## 3. Release checklist

1. Update `versionName` in `src/dmsg_android/app/build.gradle.kts` to match the CLI and desktop release. A beta may use its base version name. Increment `versionCode` for every published APK, including betas. Android update checks use this number, so a stable build must have a higher code than its beta.
2. Add a concise (`<= 500` chars) release note at `fastlane/metadata/android/en-US/changelogs/<versionCode>.txt` (and `zh-CN` if desired).
3. Run `python3 src/dmsg_android/tools/sync-fdroid-metadata.py` (checked by `bash scripts/android/verify.sh resources`).
4. Merge to `main`, wait for push CI, and push the bare tag `X.Y.Z` or `X.Y.Z-beta.N`.
5. Confirm `.github/workflows/dmsg-release.yml` publishes `dMsg-android-arm64.apk` and `dMsg-android-arm64.apk.sha256` on the GitHub Release.

## 4. Submitting to `fdroid/fdroiddata`

1. Fork <https://gitlab.com/fdroid/fdroiddata> on GitLab.
2. Choose a published stable release carrying `dMsg-android-arm64.apk`. The `2.2.4` tag predates the APK workflow. Set `RELEASE_COMMIT` to the Git SHA of the workflow run that built the APK. For a recovery publish this can differ from the tag's commit. From the ic-panda repository root, render the [recipe template](fdroid/net.dmsg.android.yml.in) from that commit and copy the result to `metadata/net.dmsg.android.yml` in your fork.
   ```sh
   python3 src/dmsg_android/tools/sync-fdroid-metadata.py --recipe "$RELEASE_COMMIT" > net.dmsg.android.yml
   ```
3. Verify locally with `fdroidserver` (Docker buildserver image):
   ```sh
   fdroid readmeta
   fdroid rewritemeta net.dmsg.android
   fdroid lint net.dmsg.android
   fdroid build -v -l net.dmsg.android
   ```
   Confirm `fdroid scanner` reports zero errors and the reproducible binary comparison against `dMsg-android-arm64.apk` succeeds.
4. Open a Merge Request titled `New App: dMsg (net.dmsg.android)` against `fdroid/fdroiddata` and note:
   - `productionNone` has zero Google Play Services, Firebase, ads, or analytics; `gms-dependencies.txt` and `src/gms` are removed before build.
   - `dependenciesInfo` is disabled in `app/build.gradle.kts` and enforced by `scripts/android/verify-package.py`.
   - Both builds remove `gradle-daemon-jvm.properties`, use JDK 21 and select NDK `28.2.13676358` for the Rust core.
   - `NonFreeNet` is declared explicitly because delivery/sync uses closed-source relay workers at `api.dmsg.net` alongside open-source ICP canisters.
   - The scanner does not recognize the [upstream Rustls Maven archive](https://github.com/rustls/rustls-platform-verifier/tree/maven-archive/android-release-support/maven). The recipe excludes only `src/dmsg_android/settings.gradle.kts` from the scan and verifies its SHA-256 before building. Review repository changes before updating that checksum. Gradle's strict verification pins the Rustls AAR and POM.
5. Optional: capture clean device screenshots and place them under `fastlane/metadata/android/en-US/images/phoneScreenshots/` before the next release tag.
6. After F-Droid publishes `https://f-droid.org/packages/net.dmsg.android/`, enable the F-Droid badge/link on `dmsg.net`.
