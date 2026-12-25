# Android certificate verifier source (`rustls-platform-verifier`)

- Upstream repository: https://github.com/rustls/rustls-platform-verifier
- Upstream tag: `v/0.7.1`
- Upstream commit: `252e25161a91af476cbea620e29d277592d27ec7`
- Matching Cargo crates: `rustls-platform-verifier 0.7.1`, `rustls-platform-verifier-android 0.2.0`

The files under `src/main/` (`AndroidManifest.xml`, `java/org/rustls/platformverifier/CertificateVerifier.kt`, and `res/xml/network_security_config.xml`) are copied from `android/rustls-platform-verifier/src/main/` at the upstream commit above.

`CertificateVerifier.kt` has one local change; the other two files are unchanged. dMsg checks several connections at the same time, so each check creates its own `CertificateFactory`, the cache of trusted roots is a concurrent set, and reads of the system key store take a lock. Apply it again after copying a newer upstream version.

Licensed under Apache-2.0 OR MIT; both upstream license files (`LICENSE-APACHE` and `LICENSE-MIT`) are included verbatim.

dMsg compiles this Android library module directly from source with AGP's built-in Kotlin support instead of downloading a prebuilt AAR from the upstream GitHub Maven archive. `BuildConfig.TEST` is always `false`, including debug builds, so the verifier always uses Android's system trust store.

When updating `rustls-platform-verifier` or `rustls-platform-verifier-android` in `Cargo.lock`, update the vendored files here from the corresponding upstream commit and keep the version pin in this README in sync (checked by `app/build.gradle.kts` and `tools/sync-fdroid-metadata.py`).
