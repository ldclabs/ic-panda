# Account control and root-envelope contract

English | [简体中文](account_root_zh.md)

This document describes authentication bindings, service-account workspaces, post-quantum root bundles (`RootBundle v4`), and on-chain/offline recovery in the shared client core. See the [Apple](mobile_zh.md) and [Android](android_zh.md) contracts for platform entry points.

## Account control

`dmsg_client::account` directly uses command types from `dmsg_types`. Client and canister use the same `dmsg_protocol` deterministic CBOR: Principal, AccountId and fixed-byte fields are byte strings, and unit variants are text. Account creation uses `dmsg/create-account/v1`; when the home configures an admission public key, it also requires a cloud ticket for `dmsg/account-admission/v1` binding home, caller and expiry. Account changes use `dmsg/device-approval/v2`, `dmsg/account/v2` and `dmsg/account-operation/v2`; classical and hybrid attestations use `dmsg/attest/v1` and `dmsg/attest/v2` respectively, root derivation `dmsg/derive-root/v1`, recovery-device PoP `dmsg/recovery-device/v1`, and controller-registration PoP `dmsg/controller-pop/v1`. Signatures cover the actual home/caller, account, command, version, device sequence, request ID and deadline.

The client does not fix one user home. It reads `dmsg_handle.get_handle_config()` for `user_homes`, the authoritative list (`config.toml`'s `user_homes` are optional pins that must all be listed), and `registration_homes`, the currently accepting subset from which registration picks randomly. After login, it calls `my_account` on all listed homes in parallel. Once all succeed it selects the first matching account in list order; any failed query means unknown, never fallback registration. An account's `home_user` is fixed for its lifetime.

Before network access, the client writes the full request into the workspace's encrypted journal. A lost reply is reconciled through `my_account` / `get_operation` for the original operation. Successful authentication or an account ID is not treated as device approval. IC certificates first authenticate the current security leaf (schema 5 for explicit recovery policy; schema 4 for legacy accounts), complete device map, versions and root digests; an older reply cannot overwrite a higher observed version or installed root.

A new-device request binds the target account, home, device public keys, role, capabilities, expected version and request ID for administrator review. Upgraded homes also accept the composite command `EnrollDevice { device, proof, pending_auth, pq_public_key, approval_key, replaces }`: the joining device signs `dmsg/device-enroll/v1` over `(home, account_id, device_id, signing_pub, hpke_pub, pq_kem_digest, approval_key_id, pending_auth, request_id)` (`pq_kem_digest` is the digest of the X-Wing suite and public key, `approval_key_id` the ID of the approval key; an absent one is null) without locking in role, capabilities, account version or replaced device ID. An approving administrator can therefore adjust the granted role (`Administrator` / `Member`) and capabilities, atomically replace an active device via `replaces` when at plan capacity (preserving at least one active administrator holding `RootManage`), and register a 10-minute pending login binding (which the new login still accepts as its own IC caller via `accept_auth_binding`), X-Wing public key and hardware approval key in one commit without invalidating the QR code on unrelated `account_version` increments. Unupgraded homes continue to use `AddDevice` / `AddSuccessor` / `BindAuth` / `SetApprovalKey`. Members default to ContentSign/VaultUnlock; administrators additionally get RootManage, but not FormalApprove/WalletApprove by default (legacy `PaymentOffer` is deprecated and cannot be newly granted). Root bundles wrap only for active devices with `VaultUnlock`: a new device with it can read the root after administrator rotation; devices without it receive no envelope and do not attempt opening. The cloud likewise requires `VaultUnlock` for account ciphertext reads. Initial devices and login-recovery replacement devices require both `RootManage` and `VaultUnlock`. Authentication binding has three steps: the new login creates a local nonce and sends home/account/Principal/nonce to an administrator device; approval of `BindAuth { principal, nonce }` (or `EnrollDevice` with `pending_auth`) records a pending entry valid for 10 minutes; the new login calls `accept_auth_binding` with that nonce to complete binding. Login identity is distinct from device authorization. Human-readable device names and platform labels stay out of on-chain `DeviceInput` and sync as end-to-end encrypted `kind = "device_meta"` (`"dmsg-device-meta/1"`) content objects under `VRK_g`.

Client authentication binding (`dmsg_client::security`) has two routes, both requiring administrator approval through the approval center:

- **Across devices:** a new login without an account creates a token, base64url deterministic CBOR `{format: "dmsg-auth-request/1", home, account, principal, nonce, expires_at}`, valid for 5 minutes. The nonce stays in that login's workspace. The administrator checks home, account and expiry, and a person enters the login Principal displayed on the other side before creating approval. Once approved, the new login calls `accept_auth_binding` and selects the account workspace: an already-bound local workspace unlocks directly; otherwise pairing or recovery follows.
- **On one device:** the unlocked device starts a login for binding. When the daemon receives the second login's delegation, it does not switch accounts; it verifies that the identity has no account, generates a nonce and creates approval. Approval submits `BindAuth`, then calls `accept_auth_binding` as the second login. That identity remains in memory for at most 10 minutes.

`RemoveAuth` (which cannot remove the current login), `SetPolicy` (freeze, daily executions and allowed purposes), `SetRecoveryDelay` and `DisputeRecovery` also go through the approval center. Approval records store login Principals as text, converted to commands only before signing.

Device benefits: Free / Plus / Pro / Max admit up to 2 / 3 / 5 / 10 active devices. Revoked devices do not use a slot. Existing accounts above the limit and expired subscriptions retain their devices and security maintenance; only new enrollments are limited. `AddDevice` returns the existing `QuotaExceeded` at capacity or `MembershipStale` for an invalid entitlement. Committed requests still replay their receipts. Limits derive from the existing commerce plan ID, preserving account/device records, Candid, signed encodings and security leaves.

With `pq_lock`, offline PQ recovery, or takeover without vetKD content recovery enabled, `AddDevice` and `AddSuccessor` must register the X-Wing public key in the optional `pq_public_key` field in the same update that grants `VaultUnlock`. On an upgraded home the administrator's client fills the field whenever the request carries a key, after verifying the joining device's signature on it. The joining device attaches its key only when every device that may approve the request (each administrator with `RootManage`, or the predecessor for a succession) has registered a PQ key, or when the account has `pq_lock`, offline recovery or a v4 root: clients from before PQ reject requests with unknown fields. Omitting the field preserves the original signed bytes. A legacy client requesting vault access must upgrade if the current root or any previous bundle uses v4.

### Device succession

An account at its device limit replaces a device without first giving up a slot: the device being replaced approves `AddSuccessor { device, proof }` for its successor. The successor signs `successor_device_message = digest("dmsg/add-successor/v1", (home, account_id, device, expected_version, request_id, predecessor))`, where `predecessor` is the approving device, so no other device can approve it. The approver needs what `AddDevice` needs (an administrator with `RootManage`, and its approval key when the hardware policy is on), and the successor holds no capability the approver lacks. The plan's device limit does not apply, but an account has one succession at a time; the 16-record table and its eviction are unchanged, so an account above its limit after a downgrade still replaces devices one by one. Like `AddDevice`, it increments `security_epoch` and needs a new root when the successor holds `VaultUnlock`.

Until the succession ends, the approving device approves only the handover: `SetApprovalKey` for the successor, `ReserveRoot` and `CommitRoot` (it rotates the root after approving, as for a pairing), `DisputeRecovery`, and `RevokeDevice` of itself (completing the succession) or of the successor (cancelling it). Every other account command, application approval, authentication and attestation it approves returns `Forbidden`. Seven days after the successor joined, `unlock_secret` refuses the approving device with `DeviceNotApproved`. Revoking either device ends the succession, and a completed login recovery clears it. The optional `AccountInfo.successions` map lists current predecessor-to-successor pairs only. It is absent from `Device`, `devices_root`, and the certified security leaf.

### Approval keys

An account may require some device approvals to carry the signature of an "approval key" as well: a P-256 key the device's hardware keeps (on macOS the Secure Enclave, `.userPresence`, or optionally `.biometryCurrentSet` for the fingerprints enrolled now). Each device has at most one, registered in the user home's account state; keys are not in `Device`, `devices_root` or the security leaf, so `dmsg_directory` and the cloud's security evidence are unchanged.

```text
key_id     = digest("dmsg/hardware-key/v1", public_key)            // SEC1 compressed, 33 bytes
possession = P256(key, digest("dmsg/approval-key/v1", (home, account_id, device_id, public_key)))
M          = approval_message(home, account_id, domain, command, approval)   // what the device signs with Ed25519
H          = digest("dmsg/hardware-approval/v1", (M, key_id))
Approval.hardware = { key_id, signature = P256(key, H) }          // r || s, low s; not part of M
```

The P-256 signature is ECDSA-SHA256 over the 32 bytes of `H` (CryptoKit's `signature(for: Data(H))`); the user home refuses a high `s`. `AccountInfo` returns every device's `approval_keys` and the account's `hardware_policy`.

- `SetApprovalKey { device_id, key }` registers, replaces (`key` with the new public key and its proof of possession) or retires (`None`) a key. Any active device sets its own; another device's needs an administrator; one key cannot be registered for two devices. Revoking a device retires its key.
- `SetHardwarePolicy { purposes }`: empty turns it off; otherwise it must include the three control purposes. Turning it on needs the approving device's own valid proof.
- Purposes: `AccountControl` (approval keys, both policies, the recovery delay, login bindings), `DeviceControl` (`AddDevice`, `AddSuccessor`, `EnrollDevice`, `RevokeDevice`, `SetDeviceCapabilities`) and `PrincipalControl` (`EnablePrincipal`, `RegisterController`, `RetireController`) are always included; `Payment` (`approve_application` for `CashCheckout` and `PandaSubscription`, `AuthorizeHandle`) and `Attestation` (`attest`, `attest_app_action`, `approve_authentication`) are optional. Root rotation, recovery disputes, the principal's display document, controller labels and compromise marks, multisig wallet approvals and recovery derivation are not covered.
- Only the user home's device-approval check verifies: a purpose the policy requires needs a valid proof by the device's registered key, and a proof sent anyway is verified too. The account state alone decides; old Candid without the `hardware` field is refused once the policy is on. Registering, replacing or retiring a key and changing the policy increment `security_epoch`, so approvals in flight lapse; commerce, membership and multisig wallets keep re-verifying records and epochs through `verify_application_authorization` unchanged.
- Login recovery needs no approval key: `complete_recovery` retires every key and clears the policy at the same commit, and the replacement device registers and enables them again. With hardware approval on, taking over an account moves from "immediately, with the device's software key and a login" to "only through a delayed recovery that any device can dispute".

The client (`dmsg_client::approval_key`) seals key handles under the LDK and shows them in no view or log. When a high-risk request the account protects comes to a device with a registered key, the person answers once, before the approval is assembled: the daemon obtains that presence answer without holding the client, then builds the approval, signs it with Ed25519 and signs `H` with the same answer, so waiting for the person neither holds the device sequence nor asks a second time. Once the policy is on, a device without a working key makes a key, signs its proof of possession right there and hands over a token (base64url deterministic CBOR `{format: "dmsg-approval-key/1", home, account, device_id, key}`) for an administrator device with a key to register.

## Local workspaces

Each account has its own invisible-to-other-accounts workspace: `<home>/<environment>/accounts/<account>/` contains `workspace.sqlite` and Agent connector state `agents.sqlite`. A login without an account uses `logins/<principal>/`; once it creates or binds an account, the directory is renamed to `accounts/<account>/`. Login locates the account with `my_account` and selects its workspace, or the login's own workspace if there is none. Different logins for the same account share a workspace. `current` stores the last selected account for daemon restart and fast unlock. Switching accounts locks first and discards resident keys. Each workspace has its own device ID and keys, so different accounts on the same computer are distinct devices.

Each workspace also has a hardware anchor: a platform P-256 signing key (Apple Secure Enclave, Android Keystore or a Windows TPM 2.0) that works once the device has been unlocked after it started, only on that device, and never asks the person. The check runs before any unlock, so its handle and public key are kept in plain text in the workspace metadata. At start, when the hardware is attached and whenever it selects a workspace, the client signs `digest("dmsg/hardware-anchor/v1", (environment, deviceId, challenge))` with it and verifies the signature. A handle this hardware cannot open (a system migration or a restored backup copied the workspace to another device) makes the workspace moved. On Apple platforms that holds only when the hardware can make a new key at that moment and still refuses this one; any other failure counts as temporarily unavailable. Before the next unlock and before a moved workspace is set aside, the hardware is asked again, and a right answer clears the verdict; hardware that cannot answer for now changes nothing and is asked again later. A moved workspace never unlocks, writes to a server or receives pushes, and no revocation check erases it. Once the person confirms, its whole directory is renamed to `moved/<account>-<first 8 hex digits of the device ID>/` with a plaintext `moved.json`, and this device then joins the account as a new device; the copy stays for import and is deleted only when the person confirms. A workspace that already held hardware keys (a presence fast-unlock key or a device-bound slot) before its anchor existed gets a `late` anchor: the first hardware key that then opens confirms the original device, and one this device cannot use makes it moved. Platforms without hardware-anchor support skip the check.

## Local unlock

This section covers local unlock for service accounts. Standalone local workspaces support hardware or password protection; see [encryption](../dmsg_encryption.md). A [password-protected vault backup](vault_backup.md) restores selected content, not on-chain accounts, logins or device authority. The basic service-account wrapping below is replaced when hardware binding is enabled:

```text
name        = "dmsg:" + environment + ":" + account + ":" + deviceId
LUK         = HKDF(unlock_secret, ["dmsg/local-unlock/2", name])
wrappedKey  = E(LUK, LDK, ["dmsg/local-key/2", name])
fastWrapped = E(K_fast, LDK, ["dmsg/local-key/2", "fast:" + name])   // optional
```

- `unlock_secret(account_id, device_id)` is an authenticated user-home query: the caller must be an account login Principal and the device must exist and not be revoked. It returns the 32-byte `digest("dmsg/unlock-secret/v1", (master_secret, account_id, device_id))`, where `digest(domain, value) = SHA256(CBOR([1, domain, value]))`. The home's initialization timer generates `master_secret` once with `raw_rand`, preserving it across upgrades. Revoked devices no longer receive unlock material.
- Before account binding, a new workspace wraps LDK under a temporary random key stored in plaintext. It contains only newly generated device keys, no content, and refuses content writes. After account creation or pairing approval, the client obtains `unlock_secret`, rewraps LDK under LUK and deletes the temporary key.
- Ordinary unlock: II or Passkey login ([II](login-v1.md) delegation lasts at most 30 days; [Passkey](passkey-v1_zh.md) delegations last 12 hours by default and up to 30 days, with the session private key held by the client core) → `unlock_secret` → LUK → LDK → Bundle, all in memory. `login_unlocked_at` records the latest login unlock.
- Fast unlock defaults on after login unlock and stays off if the person disables it; `secure_storage = "file"` has no fast unlock. `K_fast` wraps only a second LDK copy. On macOS, Secure Enclave key agreement recovers it, requiring Touch ID or the Mac login password each time and restoring the LDK-sealed 30-day login. Platforms without hardware-presence support store a random 32-byte key in the credential store without user-presence verification or saved login. Hardware-presence fast unlock (including macOS, iOS and Android) is independent of the II login lifetime; only plain credential-store keys are refused at 30 days after login unlock. An expired II delegation is deleted rather than restored, without blocking local unlock or reads. Once online after fast unlock, the certified device table is checked; a revoked device's local data, including the sealed login, is cleared. When the Secure Enclave reports it cannot ask now (no Touch ID keyboard, locked out), fast unlock stays; only a key that certainly cannot be rebuilt turns it off.
- Device binding (default with a credential store and supported hardware) keeps the same LDK and changes only its wrapping. A separate credential-store slot `<name>:device-bound` holds the platform key handle and wrapping context. On OS 26+ with Secure Enclave ML-KEM support, Apple derives secret `S` via Secure Enclave hybrid `se-hybrid-v1` (`ML-KEM-768 + P-256`, falling back to `se-p256-v1` on other supported devices); Android unwraps `S` through hardware-backed Android Keystore `aes-gcm-256-v1` (reading and upgrading legacy `rsa-oaep-v1` slots in place); Windows derives `S` from Windows Hello backed by a TPM 2.0 anchor. Each unlock requires user presence:

  ```text
  slot      = digest("dmsg/device-bound-key/v1", peer)
  context   = (1, environment, account, deviceId, slot)
  K_login   = HKDF(LUK || S, ["dmsg/local-login-bound/v1", context])
  K_fast    = HKDF(S, ["dmsg/local-fast-bound/v1", context])
  ldk-bound = E(K_login, LDK, ["login", context]);  ldk-fast = E(K_fast, LDK, ["fast", context])
  ```

  Enabling first recovers `S` with the new key once, then in one transaction writes `ldk-bound` and a new `ldk-fast` and deletes the copy under LUK alone; from then on both login and fast unlock need this device's hardware. Turning fast unlock off deletes only `ldk-fast`; signing out and any failure leave the slot, which only a workspace reset or unbinding deletes. A fingerprint-only slot reports itself lost once the fingerprints change and unavailable while the hardware cannot ask; neither falls back to the old wrapping. Unbinding wraps the LDK under LUK again. It protects only copies made after enabling: earlier copies still open the same LDK with a login, and the device signing key kept in memory with background online and resident Agent IDs' copies in the credential store are outside it, which enabling lists.

Default binding rules: joins after registration, pairing or recovery and ordinary logins share the local binding flow, reusing the existing `unlock_secret` query result without additional updates or everyday vetKD calls. Confirmation runs outside the client executor. Content keys stay unavailable until confirmation; cancellation or failure cannot fall back, and completion revalidates the session and device authorization. Old unbound fast unlock returns `AuthRequired` until a login migrates it. Workspace metadata `bound_declined` defaults to false, becomes true on explicit unbind and clears on manual rebind; disabling fast unlock does not change it. The compatibility path remains without a credential store or supported hardware. An existing hardware anchor prevents treating temporarily unavailable presence as absent hardware. Earlier copies retain their earlier protection boundary.

Migration uses approval by the old device and `dmsg-device-transfer/1` for local data; the new device does not inherit the old identity or hardware slot. Without the old device, previously enabled on-chain recovery covers already uploaded cloud content, not unuploaded files inside a hardware-bound copy. Default binding prefers an existing hardware fast-unlock key. New bound slots record `created_at` (older slots default to zero); only keys predating the hardware anchor may establish its origin, so a key made on the new machine cannot validate an old copied workspace.

Hardware fast unlock allows continued offline reads of already cached content; clearing a remotely revoked copy requires the client to learn the certified revocation. First binding, disabled fast unlock, lost hardware keys and default-binding migration of old workspaces keep their existing paths, without weakening protection when II expires.

## Immutable RootBundle v4 and v3

When every active `VaultUnlock` device has a certified X-Wing key, an administrator can upgrade to `RootBundle v4` during sync. Version 4 also supports mixed recipient sets when policy permits. Existing v2 and v3 bundles remain readable even when `pq_lock` prevents new classical commits.

### Post-quantum key commitments (`PqSnapshot`) and `RootBundle v4`

Each account's post-quantum state is certified on `dmsg_user` under an independent tree leaf at `b"pq/" || AccountId[12]` (`PqSnapshot`, `schema = 1`), leaving legacy `SecuritySnapshot` (schema 4/5) and `devices_root` unchanged for pre-PQ consumers. `PqSnapshot` commits:

- `pq_keys_root = digest("dmsg/pq-keys/v1", active_device_pq_commitments)` over each active device's X-Wing KEM digest (`digest("dmsg/pq-kem-key/1", (suite, pq_pub))`) and optional ML-DSA-65 signing digest (`digest("dmsg/pq-sig-key/1", (suite, sig_pub))`);
- While `pq_lock` is enabled, the home rejects classical root commits, `VetKdClassic` and `VaultUnlock` grants without a certified X-Wing key. An administrator can explicitly approve disabling the lock.
- `pq_root_strict` and `pq_since_generation`: whether the current root and its contiguous chain since `pq_since_generation` are strictly X-Wing with zero classical device or vetKD envelopes;
- `offline_recovery_digest`: commitment `digest("dmsg/pq-recovery-kit-pub/1", (kit_id, suite, rk_pub))` when `OfflinePqKit` recovery is active;
- `content_root_reset_generation` is the generation of the most recent `ResetContentRoot`, or absent before the first reset. It is not a count of resets.

The authenticated `get_account_pq` query returns `content_recovery`. The certified `PqSnapshot` does not contain this enum. Match its `security_epoch` and `content_root_generation` against `SecuritySnapshot` under the same certificate. For `ContentRootRef.suite = "dmsg-root-v4"`, the bundle uses `body.format = "dmsg-root-bundle/4"` and camelCase field names.

- Each `VaultUnlock` device envelope wraps `VRK_g` using hybrid X-Wing (`xwing-hkdf-sha256-aes256gcm`, 1,120-byte `enc`) with context `["dmsg/device-root/2", suite, environment, AccountId, g, device_id]` (retaining classical X25519 only for unmigrated devices before `pq_lock`).
- When `OfflinePqKit` recovery is enabled, an `offlineRecovery` X-Wing envelope wraps `VRK_g` to the offline recovery kit's public key (`DMSG-PQK1-...` Crockford Base32 card, seed never written to disk) with context `["dmsg/offline-recovery/1", "xwing-hkdf-sha256-aes256gcm", environment, AccountId, g, kit_id]`. `OfflinePqKit` and `VetKdClassic` are mutually exclusive.
- `recipients_digest = digest("dmsg/root-recipients/3", (sorted (device_id, suite, pub_digest), g, has_vetkd_recovery, offline_recovery_digest))` and `signature` signs `digest("dmsg/root-bundle/4", body)`.

### Classical RootBundle v3 (legacy compatibility)

Bytes use deterministic CBOR:

```text
{ body: {
    format: "dmsg-root-bundle/3",
    context: { account, environment, generation, opId, securityEpoch },
    commitment: hex(SHA256(HKDF(VRK, ["dmsg/root-commitment/1"]))),
    envelopes: [ { device, enc, ciphertext } ... ],      // ascending device order; one per active VaultUnlock device
    recoveryKey?: { homeCose, keyName, publicKey },        // COSE content-root vetKD public key
    recovery?: base64url(IbeCiphertext),                   // IBE to identity CBOR([AccountId, generation])
    previous: null | { digest, uploadId, generation, envelope },
    device, signingPublic
  }, signature: bytes64 }
```

In v3, `recoveryKey` and `recovery` appear together or are both omitted while recovery is off. `ContentRootRef.recovery_enabled` must match account policy and the recipients digest. Legacy v2 bundles remain readable; pending v2 jobs retain their original suite and digests, and v2 commits require recovery enabled. Signature and bundle-digest domains remain version 2; the body format discriminates the encoding.

On the classical path, clients select v2 for certified schema-4 accounts without `recovery_enabled`, preserving their enabled recovery policy and compatibility with unupgraded homes. An explicit schema-5 policy selects v3. This decision comes from verified account state, never from retrying an integrity failure with weaker checks. An uncommitted v3 draft for a legacy account is rebuilt after reconciling its account journal; its live reservation and candidate are retained, while immutable upload bytes receive a new plan. Already committed bundles are opened unchanged.

Device enrollment/revocation and root rotation are separate commits. Once the device change commits, a rotation failure stays reconcilable and must not ask the person to enroll again. Clients also resume affected older approvals marked failed when their persisted, already-approved operation still has the incompatible legacy-account draft. The new device waits for its root envelope; a lost login requires signing in again.

Public keys, COSE_Encrypt0 and HPKE envelope bytes use unpadded base64url; digests and device/operation/upload IDs use lowercase hex. The account is a canonical 20-character Xid, generations are positive safe integers, and `securityEpoch` is the reserved slot's security version.

- `signature` is the device's Ed25519 signature over `digest("dmsg/root-bundle/2", body)`. Mathematical validity alone does not prove device authority; reading the current root also requires the user's certified root commitment.
- Device envelope: `HPKE.Seal(device.hpke_pub, VRK, info = aad = CBOR(["dmsg/device-root/1", environment, account, generation, device_id]))`, using the same RFC 9180 X25519/HKDF-SHA256/AES-256-GCM primitives as channel epoch keys. After opening, readers check `commitment` so every device receives the same root.
- Recovery envelope: `ic-vetkeys`' `IbeCiphertext::encrypt(dpk, identity, VRK, seed)`. `dpk` is the 96-byte derived public key returned by COSE `root_public_key(account_id, generation)`; all accounts share the context public key. `identity = CBOR([AccountId bytes12, generation])`. The client checks home, environment, generation, derivation version 2, account, `SHA256(public_key)` fingerprint and key name (`key_1` in production).
- `previous.envelope` wraps the previous VRK under the new VRK with AAD `["dmsg/previous-root/1", account, generation, previous.generation, previous.digest]`. `previous.digest` is SHA-256 of the previous bundle's **bytes**, the cloud manifest digest, and `uploadId` locates it. Readers verify the digest and strictly decreasing generations. A device that opened an earlier generation reads up to that one and checks the wrapped VRK against the one it holds; other readers follow the whole chain, at most 1,024 generations at a time.
- On-chain `ContentRootRef { generation, suite: "dmsg-root-v3", recovery_enabled, recipients_digest, body_digest, bundle_digest }`: `recipients_digest = digest("dmsg/root-recipients/2", [sorted device_id bytes, generation, recovery_enabled])`, `body_digest = SHA256(CBOR(body))`, and `bundle_digest = digest("dmsg/root-bundle-digest/2", [recipients_digest, body_digest])`. `CommitRoot` recomputes recipients from currently active `VaultUnlock` devices and requires the approving device to be included. Any mismatch fails, excluding revoked, non-VaultUnlock and unapproved devices from new roots.

Each bundle is at most 64,000 bytes. It is stored as a cloud `kind=root` upload: the manifest is the raw bundle, and the required single chunk is the deterministic CBOR empty array `0x80`. The cloud ObjectRef digest is the manifest SHA-256; the client downloads by it and verifies the on-chain `bundle_digest`.

Deploy reader support before the user canister and client update; older clients must upgrade to read v3 roots or schema-5 accounts.

## Initialization and root rotation

1. Verify account and device capabilities and obtain a root-generation slot: on initial account creation, `create_account` may carry an optional `root_op_id` to pre-reserve generation 1 for 15 minutes (keeping the `dmsg/create-account/v1` signing domain unchanged so unupgraded homes ignore it). Rotations, expired slots and unupgraded homes reserve a generation with a separate `op_id` via `ReserveRoot`. Abandoned/expired reservations can leave generation gaps.
2. Generate a random VRK locally. The rotation job and candidate root are LDK-sealed in `root-job` and reused on retries. Wrap for every active `VaultUnlock` device in the certified table; add an IBE envelope only for `VetKdClassic` or an X-Wing recovery envelope for `OfflinePqKit`. Encode one immutable bundle.
3. Persist the upload plan and `upload_id`. Fresh `kind=root` uploads of at most 64 KiB use `POST /v1/accounts/:account/uploads/inline` (falling back to the query/reserve/chunk/finalize path on 404 or retry while reusing the same plan and ciphertext). The relay checks every chunk and manifest SHA-256 before committing; the client does not re-download the manifest after finalize.
4. Perform the unique user `CommitRoot` CAS. Successful upload does not substitute for successful on-chain commit.
5. Activate the root once `CommitRoot` receives subnet consensus confirmation and persists its version floor (clearing the pre-commit security cache so subsequent relay calls refresh to `Ready`). On initial binding the workspace belongs to the account once bound; after rotation, old roots are read through the new bundle's `previous` chain.

Rotation requires no vetKD derivation. Changes to root recipients or content recovery, enabling `pq_lock` on a non-strict root, and completed takeover can set `vault_write_state` to `RekeyRequired`. An administrator rotates the root. Other recipients download the bundle and open their own envelopes.

## Recovery after losing every device

`SetPqRecoveryPolicy { takeover_enabled, delay_ms, content_recovery, pq_lock }` controls delayed login takeover and content recovery separately. The account’s `recovery_enabled` flag controls takeover. On a v4 `ContentRootRef`, `recovery_enabled` indicates a vetKD envelope only.

- New accounts start with takeover off and `content_recovery = None`. A bound login can request takeover only if enabled beforehand. A recovery card alone cannot replace the login.
- With `OfflinePqKit`, the client checks the supplied card’s public commitment **before** `complete_recovery` replaces devices. After takeover it opens `offlineRecovery` locally with X-Wing, follows `previous` to historical roots and rotates.
- `ResetContentRoot` requires the replacement device and an eligible generation (`post_recovery_reset_generation`). The new root omits the link to the previous root and cannot open old history. The account ID and identity remain unchanged.
- `VetKdClassic` requires takeover enabled and `pq_lock` disabled. Only this mode permits vetKD recovery.

Changing takeover or content recovery via `SetPqRecoveryPolicy` cancels pending recovery and clears derivation eligibility. Outstanding derivations must settle first (`Pending`). Changing only the delay or takeover switch does not itself require a new envelope. Daily `unlock_secret` remains a query. Previously delivered keys and copies cannot be recalled.

The optional stored `recovery_enabled` is absent for legacy accounts: they retain enabled recovery and schema-4 certification without a bulk rewrite. New accounts and explicit policy choices emit schema 5 with a required Boolean; `get_account` must match the certified leaf.

Client implementation is in `dmsg_client::recovery`. The request is sealed in the new device's workspace and resent unchanged after lost replies, without restarting the wait. For `VetKdClassic`, derivation approval and transport-key seed are sealed as `recover-root:<digest>` under the committed root digest, and `max_cycles` is fixed at 70 billion.

1. Log in on the new device using a bound login identity and submit `request_recovery(account_id, RecoveryRequest { op_id, new_auth = caller, device, expires_at }, device_proof)` with PoP `dmsg/recovery-device/v1`. This path is unavailable if all bound logins are lost.
2. Wait `recovery_delay_ms`, default 3 days and configurable from 1 to 7 days with `SetRecoveryDelay`. Existing devices see `pending_recovery_digest` in the certified leaf. Any valid device can cancel with `DisputeRecovery { op_id }`; removing the requesting login with `RemoveAuth` also invalidates it.
3. After the delay, `complete_recovery(account_id, op_id)` replaces all devices and login bindings, retires every approval key and turns the hardware policy off, increments `security_epoch`, marks the existing root `RekeyRequired` and records `recovered_device = (device_id, generation)` only for `VetKdClassic` with an existing root.
4. The recovering device obtains `unlock_secret` to bind locally, then recovers content according to the account's policy:
   - Under `OfflinePqKit`: decapsulates `offlineRecovery` locally using the `DMSG-PQK1-...` card and rotates to a new `dmsg-root-v4` generation.
   - Under legacy `VetKdClassic`: calls `derive_root(DeriveRootRequest { generation, transport_public_key, max_cycles, approval })` (`dmsg/derive-root/v1`), decrypts the vetKey from `dmsg_cose`, opens the IBE envelope, and rotates (removing derivation authority).
   - Under `None` (or lost kit): explicitly calls `ResetContentRoot` to begin a fresh content epoch.

For legacy `VetKdClassic`, derivation and formal attestation share the account policy's daily execution limit (20 by default, at most 64 through `SetPolicy`) and 64-result retention window. With delayed login takeover enabled, a stolen bound login without a timely device dispute can still take over account control (including old content under `VetKdClassic`, whereas `OfflinePqKit` also requires the card). Disabling takeover rejects that path.
