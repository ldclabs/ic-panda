# dMsg encryption design and implementation boundaries

English | [简体中文](dmsg_encryption_zh.md)

This document explains dMsg's keys, local hardware protection, encrypted storage, and recovery boundaries. See [Accounts and roots](protocol/account_root.md) for the exact account and root-bundle contract.

## 1. Scope

Service-account login, device authorization, content decryption and formal attestation are separate permissions. Login identities and handles are not content keys. Clients generate content roots; daily content operations do not invoke vetKD. Delayed login takeover is configured independently from content recovery (`None`, offline post-quantum recovery kit, or legacy `VetKdClassic`); only a replacement device completing takeover while `VetKdClassic` was previously enabled can request vetKD recovery derivation.

Clients also support a standalone workspace without login. It uses independent keys and hardware protection, or a local password on supported desktop hosts, without cloud or account-canister calls. References below to homes, device approvals and on-chain recovery concern service accounts; standalone mode is described in §5.1.

A `.dmsgvault` backup contains ordinary vault entries and linked attachments, excluding account control, device identities and dMsg-managed signing keys. It imports into an unlocked destination workspace and is not account recovery. The password of a new backup and the optional password of a share link need at least 12 extended grapheme clusters: what they protect can be copied and guessed at offline. Earlier backups still open with the password they were made with.

## 2. Trust boundaries and data location

| Component | Responsibilities | Encryption and authority boundary |
| ------------------------------------ | ----------------------------------------------------------- | ------------------------------------------------------------------------------------------ |
| Rust client (desktop daemon / mobile core) | Login, unlock, encryption/decryption, root wrapping, approval/execution and sync | Holds unlocked keys in memory; CLI/desktop obtain display plaintext through loopback and owner credentials. Binary/runtime are trusted endpoints |
| Workspace (SQLite) | Key envelopes, encrypted objects/chunks, sealed records, sync jobs and runtime metadata | Private payload encryption does not hide every index or state |
| OS credential store | Owner credential, fast-unlock key or Secure Enclave handle, device-bound slot, resident Agent ID copies, hint token | Stores what opens the workspace and what resident services need while locked; with `secure_storage = "file"` the owner credential is an owner-readable file and there is no fast unlock, device binding, resident Agent ID or Secure Enclave key |
| Secure Enclave (macOS / iOS) | Agreement/KEM keys for fast unlock and device binding (`se-hybrid-v1` on macOS/iOS 26+, `se-p256-v1` on earlier versions), approval keys, wallet cosigner keys | Private keys cannot be exported and are used only with `secure_storage = "system"` on macOS; every use needs presence (biometrics or device passcode/password; fingerprint-only keys accept only biometrics) |
| TPM 2.0 and Windows Hello (Windows) | TPM: workspace hardware anchors and Passkey login keys; Windows Hello: one user key for fast unlock, device binding and high-risk confirmation | With `secure_storage = "system"`, enrollment requires both at daemon startup. Existing workspace anchors still get checked; TPM keys cannot be exported and sign without asking; every Windows Hello use needs the face, a fingerprint or the PIN, with no fingerprint-only keys, approval keys or wallet cosigner keys |
| Android Keystore (Android) | Hardware-backed AES-256-GCM key (`aes-gcm-256-v1`; legacy `rsa-oaep-v1` readable and upgradable in place) for fast unlock and device binding | Non-exportable hardware key; hardware security level and per-use user authentication are verified |
| Bridge (connect.dmsg.net) | Relays web requests, keeps local operation index and result-unsealing keys | No account/device keys; requests/results are sealed from the relay |
| `dmsg_user` (account home) | AccountId, bindings, devices, approval keys and hardware policy, root commitments, recovery, receipts, unlock secrets, and per-device PQ public keys/policy (`pq/<account>` leaf) | Stores public keys, commitments and `master_secret`, not plaintext content roots, RootBundle bodies or offline PQ recovery seeds; approval keys only as public keys |
| `dmsg_cose` | Content-root vetKD public key and legacy recovery derivation | Derives the current generation only for the completed-recovery device until rotation when `VetKdClassic` was enabled, returning transport-encrypted results; unused under `None` or `OfflinePqKit`, and not ordinary content decryption |
| `dmsg_handle` / `dmsg_commerce` | Name ownership / commerce entitlement contract | Hold no content keys; name ownership or payment does not grant decryption |
| Public cloud service | Authenticated access, ciphertext storage/delivery, online channel/object control | Client checks identity, authority and integrity; encryption alone does not prove latest or complete history |

On ordinary private-content paths, plaintext and content keys stay on clients. Services see routing, account/device IDs, sizes, timing and the membership, recipient, contact and authorization relationships needed to operate. Formal attestation is separate: the text profile submits text to the canister, while digest profiles submit digests. Formal signing is not confidential computation.

AEAD prevents keyless ciphertext tampering, not refusal to deliver, hidden records or replayed valid copies. Key-holding endpoints, login identities, client updates, and control-service code/governance are separate trust boundaries. MLS, Double Ratchet and complete forward-secrecy/post-compromise recovery guarantees are not provided.

## 3. Identities and key roles

### 3.1 Distinct identifiers

| Identifier | Meaning |
| ------------------------- | -------------------------------------------------------------------------------------- |
| ICP Principal | Authenticated caller; accounts may bind independent login identities |
| On-chain `AccountId` | 12-byte Xid, canonical 20-character text, allocated by `dmsg_user`; bytes 4..9 identify its allocating home |
| Content `subjectId` | Account Xid in content AAD; standalone content uses the reserved zero ID |
| `deviceId` | 32-byte device identifier, a separate field from the device public key |
| Handle | Transferable name, never a key-derivation root |
| `account.issuer` | Account URI under an explicit namespace; formal statement signer identity |

### 3.2 Key inventory

| Key | Source and holder | Use |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------- |
| `unlock_secret` | User home: `digest("dmsg/unlock-secret/v1", (master_secret, account_id, device_id))`, issued only by login Principal for nonrevoked devices | Derives local unlock key |
| Local unlock key `LUK` | `HKDF(unlock_secret, ["dmsg/local-unlock/2", name])`, daemon memory only | Wraps LDK |
| Fast-unlock key `K_fast` | macOS / iOS: derived from Secure Enclave hybrid ML-KEM-768 + P-256 (`se-hybrid-v1` on OS 26+) or Secure Enclave P-256 ECDH (`se-p256-v1`), storing only the SE handle and peer/ciphertext context; Android: hardware-backed Android Keystore AES-256-GCM (`aes-gcm-256-v1`, legacy `rsa-oaep-v1` read-only decodable); Windows: `HKDF(Windows Hello's RSASSA-PKCS1-v1_5 signature over a random challenge, "dmsg/windows-hello/v1")`, then derived for the same `name`, storing the key name, public-key fingerprint and challenge; other platforms: random 32 bytes in OS credentials | Second LDK wrap, enabled by default after login unlock |
| Device-bound secret `S` | Default on hardware-capable platforms: Secure Enclave `se-hybrid-v1` / `se-p256-v1` secret, Android Keystore `aes-gcm-256-v1` secret, or Windows Hello signature-derived secret; the credential-store slot `<name>:device-bound` holds the handle and peer context (or challenge on Windows); `K_login = HKDF(LUK‖S, …)`, `K_fast = HKDF(S, …)` | Replaces the wrap under the LUK alone, so every unlock needs this device's hardware; existing slots upgrade in place without unbinding |
| Approval key | Optional, macOS: a Secure Enclave P-256 signing key, at most one registered per device; handle sealed under the LDK, public key registered in the user home | Signs an approval's hardware commitment `dmsg/hardware-approval/v1`; required for the purposes the account's policy names |
| Provisional key | Random 32 bytes before binding, stored in plaintext in workspace | Protects new device keys before content exists |
| `LocalDataKey` / `LDK` | Client-generated random 32 bytes | Seals device private keys, roots, file jobs and operation journals |
| Content root `VRK_g` | Administrator-device-generated random 32 bytes | Wraps each object-version key |
| Object-version key | Random 32 bytes per `write()` | Encrypts vault items, channel-key records and other payloads |
| File-version key | Random 32 bytes per new import | Encrypts chunks of one version; stored in encrypted manifest |
| Device signing seed | Random 32 bytes, LDK-sealed | Ed25519 account approvals, documents, root bundles and cloud commands |
| Device HPKE seed | Random 32 bytes, LDK-sealed | Classical X25519 root envelopes, channel epochs, inbox letters and web requests (legacy compatibility) |
| Device PQ KEM seed (`pq_hpke`) | Random 32-byte raw X-Wing seed (`draft-connolly-cfrg-xwing-kem`), LDK-sealed in `device_pq`; 1,216-byte public key registered in `dmsg_user` | Hybrid post-quantum X-Wing envelopes for `RootBundle v4`, channel epochs, inbox letters v2, `dmsg-connect` v2 and MCP Events v2 |
| Device PQ signing seed (`pq_signing`) | Random 32-byte ML-DSA-65 seed (FIPS 204), LDK-sealed in `device_pq`; 1,952-byte public key registered with proof of possession (`dmsg/pq-sig-key-pop/1`) | Dual-signing formal attestations alongside Ed25519 (`dmsg-attestation/2`) |
| Offline PQ Recovery Kit (`DMSG-PQK1-...`) | Random 16-byte `kit_id` + 32-byte raw X-Wing `rk_seed`, formatted as 88 Crockford Base32 characters (22 × 4 groups) with a 48-bit checksum; never persisted on disk; only `(kit_id, suite, rk_pub)` and its commitment digest are registered on-chain | Post-quantum offline asymmetric content-root recovery in `RootBundle v4` |
| Login key | II uses a client-generated session key; Passkey uses an independent hardware P-256 key and short-lived delegation | Separate from content keys; see [II](protocol/login-v1.md) / [Passkey](protocol/passkey-v1_zh.md) |
| Controller key | Random 32 bytes in a vault entry | Local Agent Delegation signing, synced under the root |
| Hosted Agent ID seed | Random 32 bytes in a vault entry whose ID its label determines; a resident Agent ID keeps a copy in the credential store | The Agent ID's Ed25519 signatures; while locked only resident Agent IDs sign |
| Wallet cosigner key | macOS: a Secure Enclave P-256 key; otherwise a software P-256 key sealed under the LDK and declared non-hardware | Multisig wallet cosigning; see the [wallet contract](protocol/wallet.md) |
| vetKD derived public key | COSE fixed-context public key; client checks name/fingerprint | Legacy `VetKdClassic` IBE recovery-envelope encryption |

The service-account protection chain is: login unlock material or hardware fast unlock → LDK → device keys and content roots → object-version keys → content. A file manifest also contains its chunk FileKey. Device binding adds a hardware secret to the LDK unlock requirements.
Like legacy `myIV`, `unlock_secret` is a canister-held secret: subnet node operators can read it, controller/SNS upgrades can expose `master_secret`, and API boundary nodes relay it as an ordinary query response in plaintext. These parties also need a device workspace copy for it to be useful; with device binding on, a copy made after binding also needs this Mac's Secure Enclave. `master_secret` has no rotation mechanism. Issuance depends on login Principal, not a device signature, which would let someone with a stolen workspace use its device key to fetch the secret.

## 4. Primitives, encoding and context

Implementation starts in `dmsg_client`'s [crypto.rs](../src/dmsg_client/src/crypto.rs), [pqc.rs](../src/dmsg_client/src/pqc.rs) and [codec.rs](../src/dmsg_client/src/codec.rs), sharing commitment and validation rules with `dmsg_protocol`'s [pqc.rs](../src/dmsg_protocol/src/pqc.rs); [`tests/vectors/client/`](../tests/vectors/client/README.md) defines the bytes.

| Purpose | Parameters |
| --------------------- | ---------------------------------------------------------------------------------------------- |
| Randomness | OS randomness (`getrandom`); keys/local object IDs default to 32 bytes |
| Symmetric encryption | AES-256-GCM, 96-bit nonce, 128-bit tag; untagged COSE_Encrypt0 |
| Local derivation `D(K,C)` | HKDF-SHA-256, 32 zero-byte salt, info=`CBOR(C)`, 32-byte output |
| Classical HPKE | X25519 / HKDF-SHA-256 / AES-256-GCM Base mode; context is both info and AAD |
| Hybrid PQ HPKE (`xwing-hkdf-sha256-aes256gcm`) | X-Wing KEM (`0x647a`, ML-KEM-768 + X25519, `draft-connolly-cfrg-xwing-kem`) / HKDF-SHA-256 / AES-256-GCM Base mode; 32-byte raw seed, 1,216-byte public key, 1,120-byte `enc`; context is both info and AAD |
| IBE (legacy `VetKdClassic`) | `ic-vetkeys` BLS12-381 IBE; COSE-derived public key and identity `CBOR([AccountId, generation])` |
| Device signature | Ed25519, with purpose-specific signing structure |
| PQ device signature (`ml-dsa-65`) | FIPS 204 / RFC 9964 ML-DSA-65 (empty context; 32-byte seed, 1,952-byte public key, 3,309-byte signature), paired with Ed25519 in `dmsg-attestation/2` |
| Offline PQ Recovery Kit (`DMSG-PQK1-...`) | 1-byte version (`1`) + 16-byte `kit_id` + 32-byte raw X-Wing seed + 6-byte SHA-256 checksum (`dmsg/pq-recovery-kit-card/1`), Crockford Base32 |
| Approval-key signature | P-256 ECDSA-SHA256 over a 32-byte digest, 64-byte `r‖s`, low S only |
| Digest | SHA-256; Agent events use SHA3-256 |
| Serialization | Canonical CBOR; JSON fields specify hex, unpadded base64url or Xid text |

Let `E(K,P,C)` denote the current `seal()`:

```text
protected = CBOR({1: 3})                          // alg = A256GCM
Enc_structure = CBOR(["Encrypt0", protected, CBOR(C)])
result = base64url(CBOR([
  protected, {5: nonce_12_bytes}, AES-GCM(K, nonce, P, Enc_structure)
]))
```

`open()` checks header structure, algorithm, IV length and authentication tag. Ordinary envelopes use random nonces; file chunks use section 7's deterministic nonce. Business context enters Enc_structure as external AAD. Local `codec::decode` rejects duplicate keys, indefinite lengths, noncanonical encoding, floats and trailing bytes, with limits of 24 levels and 50,000 nodes.

## 5. Local initialization, unlock and storage

### 5.1 Initialization and binding

A **standalone workspace** lives at `<home>/<environment>/local-account/`. Its reserved zero AccountId is `00000000000000000000`; each installation generates independent device, vault and file keys. It is neither an on-chain account nor a provisional login workspace. Versions remain `local_only` with no cloud sync jobs.

Protection is fixed at creation. Hardware and a system credential store provide user-presence protection where available. Desktop hosts permitting password mode use NFC UTF-8 passwords, at least 12 extended grapheme clusters at creation and at most 256 bytes. Argon2id uses a random 16-byte salt, 64 MiB memory, three iterations and four lanes to derive a 32-byte wrapping key. Temporary hardware failure never switches protection to password mode. Losing the only unlock credential leaves previously exported content backups as the recovery option. See [local.rs](../src/dmsg_client/src/local.rs).

The following initialization applies to a **service-account workspace**.

A new workspace (`dmsg_client::workspace`) generates the device ID, signing/HPKE seeds, LDK and provisional key:

```text
provisional = random32                                    // plaintext in workspace; deleted after binding
wrappedKey  = E(provisional, LDK, ["dmsg/local-key/2", "provisional:" + hex(deviceId)])
device      = E(LDK, CBOR({signing, hpke}), ["dmsg/local-private/1", hex(deviceId), "device"])
name        = "dmsg:" + environment + ":" + account + ":" + deviceId   // after account binding
```

Other records, including current/historical roots, import plans, rotation jobs, account/approval journals and MCP events, are LDK-sealed under `["dmsg/local-private/1", hex(deviceId), record_name]`. Writes before binding are rejected, so the provisional key protects only device keys not yet recognized by an account. Service-account use requires a bound II ([dmsg-login/1](protocol/login-v1.md)) or [Passkey](protocol/passkey-v1_zh.md) login: create a new account at a registration home with its initial device, or have an administrator device approve pairing to an existing account in the approval center (high-risk; with presence hardware the person must confirm, and approving adds the device and rotates the root). The client then queries `unlock_secret(account, device)`, rewraps the same LDK with `LUK` under `["dmsg/local-key/2", name]`, and deletes the provisional key.

Local key cleanup: after account binding, device binding, or replacing/removing an LDK wrapping, the client purges replaced database pages and compacts the transaction log before reporting success, and repeats cleanup when opening or locking a writable workspace. Read-only import copies remain untouched, and local cleanup cannot erase previously copied workspaces, filesystem snapshots, or keys already extracted.

### 5.2 Daily unlock

A service account uses a bound II or Passkey identity to obtain `unlock_secret` and derive LUK. With device binding enabled, it also needs this device's hardware secret `S` to unwrap LDK; copying the workspace and login identity is insufficient. Unwrapped keys remain in client-core memory.

| Local protection | Implementation and boundary |
| --- | --- |
| Apple hardware | On macOS 26+ and iOS 26+, Secure Enclave hybrid ML-KEM-768 + P-256 (`se-hybrid-v1`), combining `SHA-256("dmsg/se-hybrid-v1" ‖ mlkem_ss ‖ p256_ss ‖ p256_pub ‖ mlkem_ct)` under one evaluated `LAContext`; falls back to Secure Enclave P-256 (`se-p256-v1`) on earlier OS versions. Existing `se-p256-v1` bindings upgrade in place (`migrate-binding` / "Upgrade hardware protection") without unbinding |
| Windows hardware | A secret derived from Windows Hello's deterministic signature over a random challenge, checked twice by a new binding; every unlock needs the face, a fingerprint or the PIN. The anchor is in the TPM 2.0; clearing the TPM or resetting Windows Hello loses the keys |
| Android hardware | Android Keystore hardware-backed AES-256-GCM (`aes-gcm-256-v1`) wraps a random secret; hardware security level and per-use authentication are checked. Legacy `rsa-oaep-v1` bindings remain readable and upgrade in place to `aes-gcm-256-v1` without unbinding |
| Credential-store compatibility without hardware | Random 32-byte fast-unlock key, without user-presence assurance; requires login again 30 days after the last login unlock |
| `secure_storage = "file"` | No fast unlock |

Registration, pairing, recovery and ordinary login bind the device by default when hardware and a credential store are available. Login wrapping uses both `LUK` and `S`; fast wrapping uses `S`, with context binding environment, account, device and slot. Exact derivation formulas are in the [account contract](protocol/account_root.md). Cancellation or temporarily unavailable hardware never falls back to weaker wrapping; unbinding is explicit. An in-place upgrade accepts only a better tier than the current binding: when the hardware offers an equal or weaker key this time, the new key is dropped and the binding stays. Resetting a workspace or deleting an account on this device clears the fast-unlock, device-bound and staged upgrade slots and releases their named hardware keys.

Fast unlock defaults on and stays off when disabled by the user. Hardware-presence unlock permits continued reads of local copies while login delegations expire independently. Once online, the client checks the certified device table and clears a revoked device's local data; it cannot recall copies already taken. See the locking section for resident-Agent and background-online boundaries.

### 5.3 Plaintext storage boundary

Service-account workspaces live at `<home>/<environment>/accounts/<account>/`, unbound logins at `logins/<principal>/`, and standalone workspaces at `local-account/`. `workspace.sqlite` holds sealed records, encrypted objects and jobs; library ciphertext chunks live in `blobs/`. Accounts do not share device keys or LDKs. Different logins for one account share its local workspace.

| Data | At-rest protection |
| ---------------------------------------------------------------------------- | ------------------------------------------------ |
| Device signing/HPKE seeds, device PQ KEM/signing seeds (`device_pq`), current/historical roots | LDK-sealed (offline PQ Recovery Kit seeds are never written to disk) |
| Vault titles, tags, item types, bodies, hidden fields and controller private keys | Object-version encryption in `objects` / `chunks` |
| Library folders, names and version manifests including file keys | LDK-sealed; indexed in memory while unlocked |
| Library chunks | Per-version FileKey encryption, stored in `blobs/` by ciphertext SHA-256 |
| Import plans, FileKey, rotation jobs, account/approval journals, web operations, MCP events, the kept login, approval-key handles, software cosigner keys, Agent grants and Agent Mail keys | LDK-sealed in `sealed` |
| Received web requests | Original envelopes encrypted to local device HPKE key; opened after unlock |
| Sync jobs | Ciphertext, signatures and progress only in `jobs` |
| Provisional key before binding; workspace metadata including environment, device ID/public keys, account/time; object envelopes, approval state/deadlines and job indexes | Plaintext |

Hosted Agent ID connector state lives in `agents.sqlite` beside the account workspace and contains no private keys; see [`dmsg_agent`](../src/dmsg_agent/README.md).

### 5.4 Locking

Unlocked keys live in Rust client memory and use `Zeroizing` for cleanup. Desktop permits one daemon per home and defaults to a 15-minute idle lock; mobile hosts manage their session lifecycle. Lock clears content keys and in-memory login, while independent Passkey renewal credentials may remain. Explicit background-online mode may retain device signing keys and resident Agents may retain independent service keys, without keeping the account content root. Desktop renderers obtain display plaintext through controlled IPC/daemon interfaces; Secure Enclave does not perform ordinary content decryption.

Sources: [workspace.rs](../src/dmsg_client/src/workspace.rs), [store.rs](../src/dmsg_client/src/store.rs), [client.rs](../src/dmsg_client/src/client.rs), [secure.rs](../src/dmsg_client/src/secure.rs), [daemon.rs](../src/dmsg_cli/src/daemon.rs), [enclave.rs](../src/dmsg_cli/src/enclave.rs).

## 6. Object versions, AAD and local messages

Each `write()` creates a random `revision` and fresh `K_v`. Edits/deletions make new versions while preserving old ones; concurrent branches become visible conflicts, and resolving one is another write.

```text
ContentAAD = ["dmsg/content/1", environment, subjectId, generation,
              objectId, revision, deviceId, kind, parent, tombstone]
WrapAAD = ["dmsg/wrap/1", subjectId, objectId, generation, revision,
           "item-version"]

ciphertext  = E(K_v, CBOR(payload), ContentAAD)
keyEnvelope = E(VRK_generation, K_v, WrapAAD)
digest      = hex(SHA256(CBOR([ContentAAD, ciphertext, keyEnvelope])))
```

Reads check the digest, unwrap the version key and decrypt. After rotation, historical roots open older generations; new writes use the current root. Public recomputable digests check consistency but do not establish authorship independently. Cloud channel/message/file rules are in [cloud](protocol/cloud.md) and [channel contract](protocol/channel_migration.md).

## 7. File encryption and integrity

Plaintext chunks are 1 MiB. Each new file version gets an independent FileKey, file ID and version. Whole-file interfaces allow 100 MiB; chunked desktop-library import defaults to 4 GiB via `files_max_bytes`. Cloud backups and file requests depend on the certified plan: 100 MiB for ordinary tiers, 1000 MiB for an active Max plan. Existing backups restore up to 1000 MiB. Sharing and secret packages retain separate 100 MiB limits. A local import limit is not an upload limit.

```text
nonce_i = 0x644d7367 || uint64_be(i)
ChunkAAD_i = ["dmsg/file-chunk/1", fileId, version, i, chunkCount, plaintextLength_i]
chunk_i = E(FileKey, plaintext_i, ChunkAAD_i, nonce_i)
chunkDigest_i = SHA256(decoded COSE_Encrypt0 bytes)
```

Resumption requires matching name/size, verifies persisted plaintext chunk digests and reuses ciphertext. When the source changed after the interruption, the import goes on under a new version ID and FileKey: the part already checked is encrypted again and the old chunks are deleted, so one FileKey never encrypts two contents. An import nobody resumes for thirty days is removed with its chunks. The manifest holds name, MIME, total size, whole-file SHA-256, ordered chunk IDs/ciphertext digests/plaintext sizes and FileKey. The library LDK-seals it locally; explicit backup encrypts it under the account root. Channel/link sharing creates copies with independent keys/identities. Attachment manifests inside ordinary objects use the object-version key. Download verifies chunk ID/order, ciphertext digest, AEAD, individual/total lengths and whole-file plaintext digest.

Library files stay local by default; backup and cloud-copy deletion are explicit. Downloads obtain short-lived S3 GET URLs via authenticated APIs and verify ciphertext/decrypted content; root/vault/epoch envelopes retain authenticated reads. Share-session expiry, revocation and password wrapping are in the [cloud contract](protocol/cloud.md). Revoking a link cannot recall already obtained plaintext or keys.

File requests ([contract](protocol/cloud.md)) let people with no dMsg account upload files without decrypting anything: current `dmsg-request/2` links carry a 1,216-byte X-Wing public key (`pq_pub`) inside the page-key-sealed descriptor and seal each uploaded file manifest as `0x02 || enc(1120) || ciphertext` under `("dmsg/request-file/2", XWING_SUITE, account, request_id, upload_id, object_id, version_id)` (legacy `dmsg-request/1` classical X25519 links remain readable until expiry). Because the link's decryption seed stays sealed under the account content root, neither a leaked link nor the relay can open received files. Files are downloaded, verified, and re-encrypted under the library key only when saved; sender names and notes shown beforehand are unverified claims.

## 8. Content roots, rotation and recovery

### 8.1 RootBundle v3 and v4

Each generation wraps for active `VaultUnlock` devices, plus either an offline post-quantum recovery envelope (`OfflinePqKit`) or a legacy vetKD recovery envelope (`VetKdClassic`) when configured (the two are mutually exclusive). Legacy v2/v3 bundles remain readable during rollout. Exact bytes are in the [account/root contract](protocol/account_root.md):

```text
// RootBundle v3 (classical)
device_envelope_v3 = HPKE.Seal(device.hpke_pub, VRK_g, ["dmsg/device-root/1", environment, account, g, device_id])
recovery_envelope  = IBE.Encrypt(dpk, CBOR([AccountId, g]), VRK_g)
previous           = E(VRK_g, VRK_{g-1}, ["dmsg/previous-root/1", account, g, g-1, previous.digest])
commitment         = SHA256(HKDF(VRK_g, ["dmsg/root-commitment/1"]))

// RootBundle v4 (dmsg-root-v4: hybrid post-quantum / mixed-rollout compatible)
device_envelope_v4 = XWing/HPKE.Seal(recipient_pub, VRK_g,
                       ["dmsg/device-root/2", suite, environment, AccountId, g, device_id])
offline_recovery   = XWing.Seal(rk_pub, VRK_g,
                       ["dmsg/offline-recovery/1", "xwing-hkdf-sha256-aes256gcm", environment, AccountId, g, kit_id])
recipients_v3      = digest("dmsg/root-recipients/3",
                       (sorted (device_id, suite, pub_digest), g, has_vetkd_recovery, offline_recovery_digest))
signature_v4       = Ed25519(signer, digest("dmsg/root-bundle/4", body))
```

In `RootBundle v4`, `pub_digest` is `digest("dmsg/pq-kem-key/1", (suite, pq_pub))` for X-Wing recipients or `sha256(hpke_pub)` for classical X25519 recipients during mixed-client rollout, and `offline_recovery_digest` is `digest("dmsg/pq-recovery-kit-pub/1", (kit_id, suite, rk_pub))`. On-chain `ContentRootRef` binds `recipients_digest`, `body_digest` and `bundle_digest`. `CommitRoot` recomputes the current recipient set and requires the approver to be included. Revoked/non-VaultUnlock devices receive no new root; unapproved devices cannot be inserted. Rotation reserves, wraps, uploads and CAS-commits without chain-key derivation.

A device that opened an earlier root downloads only the bundles after it and checks that the previous root they wrap is exactly the one it holds. A new or recovered device reads the whole chain.

Upgraded devices automatically register their X-Wing KEM and ML-DSA-65 signing keys once the account home supports post-quantum keys. When every active `VaultUnlock` device holds a certified X-Wing key, an administrator device upgrades the content root to `dmsg-root-v4` during sync (or on demand via `upgrade-pq-root`). Because registration and automatic root upgrades serialize on the device's on-chain approval sequence, concurrent user approvals wait briefly or return `PolicyStale` rather than signing against stale account state, while local unlock and content reads proceed immediately without waiting.

### 8.2 Post-quantum recovery policy, `pq_lock` and content-root reset

Delayed login takeover (`recovery_enabled`, configurable 1–7 day waiting period) is decoupled from **content recovery mode**:

- `None`: login takeover can restore account authority after the waiting period, but no recovery envelope is sealed into the content root.
- `OfflinePqKit`: the client generates a random 16-byte `kit_id` and 32-byte raw X-Wing seed (`DMSG-PQK1-...` paper card), verifies user readback before submitting the policy change, registers only `(kit_id, suite, rk_pub)` on-chain, and never writes `rk_seed` to disk. Offline recovery becomes ready only after both the policy commitment and a `dmsg-root-v4` bundle sealing `offline_recovery` have committed.
- `VetKdClassic`: legacy BLS12-381 IBE recovery via `dmsg_cose`; requires delayed login takeover to be enabled and is mutually exclusive with `OfflinePqKit` and `pq_lock`.

On-chain strict post-quantum root tracking (`pq_root_strict` and `pq_since_generation`) is enforced by `dmsg_user` on `CommitRoot`:

- `pq_root_strict` becomes `true` (and `pq_since_generation` records the first contiguous strict generation) only when a `dmsg-root-v4` root commits with certified X-Wing envelopes for every active `VaultUnlock` device, zero classical device envelopes, and no `VetKdClassic` envelope.
- Committing any classical root or `VetKdClassic` envelope resets `pq_root_strict = false` and clears `pq_since_generation`, because the `previous` root chain would expose earlier roots to classical decryption.
- **One-way `pq_lock`**: Once every `VaultUnlock` device has registered a certified X-Wing key and `VetKdClassic` is disabled, an administrator can enable `pq_lock`. While `pq_lock = true`, `dmsg_user` rejects classical root commits, `VetKdClassic` policies, and adding or granting `VaultUnlock` to any device without a certified X-Wing key (enforced atomically via the optional `pq_public_key` field on `AddDevice` / `AddSuccessor`). Turning `pq_lock` off later requires a high-risk approval carrying an explicit history-exposure warning.
- **Post-takeover content-root reset**: If all authorized devices are lost while content recovery is `None` or the offline paper card is lost, a device that completed delayed login takeover can invoke `ResetContentRoot`, permanently abandoning unreadable earlier encrypted history and starting a fresh content root while preserving `AccountId` and identity control.

### 8.3 Recovery scope

New accounts start with delayed login takeover and content recovery off; existing accounts retain their policy. Security settings submit one device approval and automatically rotate the root after a mode change, pausing writes until completion. Disabling takeover cancels pending recovery and rejects takeover and vetKD derivation. Previously delivered keys and copied content cannot be recalled. Device-approved migration and encrypted cloud backups remain available while recovery is off.

| Situation | Recoverable scope |
| ------------------------------- | --------------------------------------------------------------------------------------------------------- |
| Local data remains and a bound login is accessible | `unlock_secret` opens local content and device keys; with device binding on, this device's hardware slot (`se-hybrid-v1` / `se-p256-v1`, `aes-gcm-256-v1`, or Windows Hello) is needed too |
| Local data remains with fast unlock enabled | Hardware-presence unlock keeps local content accessible after II expiry; plain credential-store keys require login again after 30 days |
| Device-bound slot lost or invalid (such as a fingerprint-only key after the fingerprints change) | This copy no longer opens and does not fall back to the old wrap; reset the workspace and recover the content as a new device through pairing or recovery |
| New device with an administrator device available | Administrator approves pairing in the approval center (high-risk) and rotates; the new device downloads and opens its envelope. If the account requires hardware approval, the administrator device's approval key is needed too |
| Hardware approval required and a device's approval key lost | That device cannot perform protected operations; it can make a new key and token locally for an administrator device with a key to register; with no usable key left, only previously enabled login recovery remains |
| All devices lost, bound login retained, `OfflinePqKit` enabled beforehand | Request recovery → waiting period (default 3 days, cancellable by any old device) → complete takeover supplying the `DMSG-PQK1-...` paper card → X-Wing decapsulates `offline_recovery` locally without calling vetKD → rotate |
| All devices lost, bound login retained, `VetKdClassic` enabled beforehand | Request recovery → waiting period (default 3 days, cancellable by any old device) → replace devices/bindings, retire every approval key and turn hardware approval off → one vetKD derivation opens recovery envelope → rotate |
| All devices lost, bound login retained, takeover enabled with content recovery `None` (or lost paper card) | Complete delayed login takeover → invoke `ResetContentRoot` to establish a fresh content root while retaining `AccountId` and identity control; earlier encrypted history is permanently unrecoverable |
| All authorized devices lost with recovery off | A login cannot recover content; an independent backup restores only its exported content |
| Bound logins and all devices lost | Account control is unrecoverable; content backups can still import into another workspace |
| dMsg service unavailable | Read accessible local content or import a `.dmsgvault` into a standalone workspace; this does not recover on-chain control or unbacked cloud content |

Under legacy `VetKdClassic`, only the device registered by `complete_recovery` may derive the current generation; before rotation, a new approval may derive again (consuming daily execution count), and rotation removes that authority. When a derivation fails on chain or its result expired, the client signs a new request with the same recovery seed instead of staying on the old one. When delayed takeover is enabled, the waiting period mitigates stolen logins: no device response during the delay exposes account control (and content, if a recovery envelope is present and accessible).

Sources: [root.rs](../src/dmsg_client/src/root.rs), [pqc.rs](../src/dmsg_client/src/pqc.rs), [client account.rs](../src/dmsg_client/src/account.rs), [account.rs](../src/dmsg_user/src/account.rs), [user pqc.rs](../src/dmsg_user/src/pqc.rs), [recovery.rs](../src/dmsg_user/src/recovery.rs), [COSE](../src/dmsg_cose/README.md).

## 9. On-chain permissions

`dmsg_user` verifies actual caller login binding, device signature/state/sequence, security epoch, expiry, role and entry-point capability such as `RootManage`, `FormalApprove` or `WalletApprove` (legacy `PaymentOffer` is kept only for decoding existing devices and cannot be newly granted). Cloud `ContentSign` and `VaultUnlock` govern ciphertext writes/reads respectively; root envelopes likewise include only active VaultUnlock devices, enforcing revocation cryptographically for new roots. Changes to devices, bindings, the recovery delay and execution policy, approval keys and the hardware policy advance security_epoch and clear candidate roots, invalidating approvals in flight. Recipient changes, recovery mode changes or login recovery mark the committed root `RekeyRequired`; other bindings/capabilities do not require rotation. On-chain changes do not themselves re-encrypt client history.

Security evidence uses certified values: `SecuritySnapshot` schema 5 includes explicit `recovery_enabled`; legacy accounts without it retain enabled recovery and schema 4. The leaf uses the single raw AccountId path; `devices_root = digest("dmsg/devices/v1", devices)` for the full device map; plus `recovery_delay_ms`, `pending_recovery_digest`, root generation/digests, `vault_write_state` and `principal_updated_at`. Match device records to the commitment before using public keys. Certificate time may lead the local clock by at most 10 seconds, and now must be before certificate time +60 seconds. When a certificate is genuine and only its time disagrees with the local clock, the client reports `CLOCK_SKEW` and asks for the clock to be corrected; it does not use the data and does not call it tampering.

Post-quantum account state and per-device PQ public keys are stored in dedicated stable storage—with compact certified digests kept in the hot `pq/<account>` tree leaf (`PqSnapshot`, `PQ_SNAPSHOT_SCHEMA = 1`) and optional raw X-Wing / ML-DSA-65 public keys offloaded to separate cold blob storage—leaving legacy `SecuritySnapshot` (schema 4/5), `Device` and `devices_root` byte-identical for pre-PQ readers. A client remembers on this device that an account's home has certified PQ state; from then on an answer without that evidence is `PolicyStale` and is read again, so a single replica cannot return a client to classical wrapping by leaving it out. `PqSnapshot` commits `pq_keys_root = digest("dmsg/pq-keys/v1", active_device_pq_commitments)`, `pq_lock`, `pq_root_strict`, `pq_since_generation`, `offline_recovery_digest` and `content_root_reset_generation`. `SetDevicePqKey` validates the 1,216-byte X-Wing public key directly in canister wasm (checking FIPS 203 §7.2 12-bit polynomial coefficients `< 3329` and a nonzero X25519 tail); `SetDevicePqSigningKey` verifies an ML-DSA-65 proof of possession over `digest("dmsg/pq-sig-key-pop/1", (home, account_id, device_id, suite, public_key))`.

Hardware approval is verified only in the user home's device-approval check; exact encoding is in the [account contract](protocol/account_root.md#approval-keys):

```text
key_id = digest("dmsg/hardware-key/v1", public_key)                         // SEC1 compressed point
H      = digest("dmsg/hardware-approval/v1", (approval_message, key_id))     // the device's Ed25519 signs approval_message
Approval.hardware = { key_id, signature = P256(approval_key, H) }
```

- A purpose the account's policy requires needs a valid proof by the currently registered key; a proof that comes along otherwise is verified too. Only account state decides what is required, so once on, old clients (Candid without the `hardware` field) are refused.
- Purposes: `AccountControl` (approval keys, both policies, recovery delay, login bindings), `DeviceControl` (adding and revoking devices, changing capabilities) and `PrincipalControl` (enabling the Agent principal, registering and retiring controllers) are always included once on; `Payment` (cash checkout and PANDA subscription application approvals, `AuthorizeHandle`) and `Attestation` (`attest`, `attest_app_action`, third-party authentication) are optional. Root rotation, recovery disputes, the principal display document, controller renames and compromise marks, multisig wallet approvals and recovery derivation are not protected.
- Registration needs the new key's proof of possession over `digest("dmsg/approval-key/v1", (home, account, device_id, public_key))`, and one key cannot be registered to two devices. Any active device manages its own key; registering or retiring another device's key needs an administrator. Revoking a device retires its key. Turning the policy on needs a valid proof from the approving device itself.
- Approval keys and the policy live in account state and are returned by `AccountInfo`; they are not in `Device`, `devices_root` or the security leaf, so cloud and `dmsg_directory` security evidence is unchanged. See [dMsg Canisters](dmsg_canisters.md#persistence-and-upgrades) for current stable schema versions.

## 10. Device signatures, formal attestation and external requests

The device Ed25519 key signs COSE Sig_structure with kid equal to its RFC 9679 thumbprint, then approves `(statement, origin, signature)` under `dmsg/attest/v1`. Once a device has registered a certified ML-DSA-65 signing key, formal attestations dual-sign with both Ed25519 and ML-DSA-65 as a tagged hybrid `COSE_Sign` (`dmsg-attestation/2`), exporting both Ed25519 and ML-DSA-65 AKP public `COSE_Key`s and storing a schema 3 certified receipt (while classical `dmsg-attestation/1` tagged `COSE_Sign1` and schema 2 receipts remain valid). User-home `attest` / `attest_app_action` verifies, charges monthly allowance and stores the certified receipt. Without a receipt, a signature proves mathematical validity, not dMsg authorization.

Channel epochs, inbox letters, web requests, MCP Events and Nearby Share negotiate hybrid X-Wing envelopes when recipient devices carry certified PQ keys, falling back to classical X25519 for legacy devices during rollout:

- **Channels (`dmsg-channel-client/3`)**: Epoch and history payloads seal per device using X-Wing (`ChannelPqEnvelope`, `v = 2`, 1,120-byte `enc`) for PQ-capable devices and classical HPKE for legacy devices. Live channel PQ status (`channel_pq_status`) reports effective anti-HNDL protection only when every current member has certified `pq_root_strict == true`, every active `ContentSign` device holds a certified X-Wing key, the active epoch's envelopes are all X-Wing-sized (`>= 1,120` bytes), and each member's `pq_since_generation` remained unbroken across that epoch.
- **Inbox letters (`dmsg/inbox-envelope/2`)**: Single-layer binary CBOR X-Wing envelopes bound to `("dmsg/inbox-envelope/2", suite, sender, recipient, order, version)` when the recipient holds a certified PQ key.
- **MCP Events (`dmsg/mcp-event/2`)**: Relay-sealed with X-Wing under `("dmsg/mcp-event/2", suite, account, device, id, seq)` for PQ-enrolled devices (classical HPKE fallback otherwise) and signature-checked before LDK storage.
- **Nearby Share (`dmsg-nearby-share/2`)**: 4-frame ephemeral X-Wing handshake with backward-compatible v1 discovery fallback; see [nearby_share.md](protocol/nearby_share.md).
- **Web requests ([dmsg-connect/1](protocol/connect-v1.md), sections 6.2–6.5)**: The bridge encrypts `COSE_Sign1(ConnectRequest)` with a random `cek`, wrapped for every unrevoked account device with `FormalApprove` (using v2 `XWing` when certified device PQ keys are present, or classical v1 HPKE Base mode otherwise). For v2 requests carrying a `result_secret`, the responding device seals the reply with AES-256-GCM derived via HKDF from `result_secret` and signs it with the device key (`application/vnd.dmsg.connect-response+cose;v=2`), providing end-to-end post-quantum confidentiality for both request and response; v1 replies retain HPKE-Auth to the bridge's ephemeral result key:

```text
// Request wrapping (v1 classical / v2 hybrid PQ)
aad_v1     = ["dmsg/connect-request/v1", account_id, pairing_id, request_id]
aad_v2     = ["dmsg/connect-request/v2", account_id, pairing_id, request_id]
ciphertext = AES-256-GCM(cek, nonce, COSE_Sign1(ConnectRequest), aad)
wrapped_v1 = HPKE.Seal(device.hpke_pub, cek, info = aad = ["dmsg/connect-wrap/v1", account_id, pairing_id, request_id, device_id])
wrapped_v2 = XWing/HPKE.Seal(recipient_pub, cek, info = aad = ["dmsg/connect-wrap/v2", suite, account_id, pairing_id, request_id, device_id])

// Response sealing (v1 classical HPKE-Auth / v2 PQ-derived AES-256-GCM + signed COSE_Sign1)
sealed_v1  = HPKE-Auth.Seal(skS = responding_device_hpke_private_key, pkR = result_key, ConnectResponse,
                            info = aad = ["dmsg/connect-response/v1", account_id, pairing_id, request_id, version, device_id])
resp_key   = HKDF(result_secret, ["dmsg/connect-response-key/v2", account_id, pairing_id, request_id, version, device_id])
sealed_v2  = AES-256-GCM(resp_key, nonce, COSE_Sign1(ConnectResponse, typ = "application/vnd.dmsg.connect-response+cose;v=2",
                         external_aad = ["dmsg/connect-response-sig/v2", ...]),
                         aad = ["dmsg/connect-response/v2", account_id, pairing_id, request_id, version, device_id])
```

Locked devices retain original envelopes, opening and checking pairing grants/page signatures only after unlock before approval. Relays cannot read replies and parties without the responding device key cannot forge them. Page origin is a pairing-key-signed bridge claim displayed after registration checks, not cryptographic origin proof. II requests a 30-day target-restricted delegation including ledgers. Passkey uses an independent parent delegation (12 hours by default, up to 30 days) and a restricted local session; see the respective login contracts. Signatures prove device approval of fixed data, not that a human read it.

Where the account requires an approval key (section 9), the user confirms presence once via hardware (for example, a single evaluated Secure Enclave prompt) before the device assembles and signs both the Ed25519 approval and its hardware commitment `H`. Protected formal attestations likewise prompt before signing, and devices without a registered approval key reject protected operations locally (`APPROVAL_KEY_REQUIRED`). Once enabled, a device without a usable key can generate one locally and sign a `dmsg-approval-key/1` proof-of-possession token for an administrator device to approve. Hardware approval prevents a stolen software device key and login from immediately executing protected operations, while previously enabled login recovery can still take over after its waiting period (during which any existing device can veto it). It proves the registered key participated in the approval, not the physical hardware model or human intent.

## 11. Verification boundaries

Fixed vectors, independent JavaScript verification and Rust tests cover primitives and encoding; PocketIC regressions cover account authorization and upgrades. Check platform records separately for hardware, signed distribution, real services and recovery drills. Software substitutes do not prove hardware non-exportability, and a valid signature does not prove a person read the approved content.

## 12. Source and verification entry points

Full commands and platform limits are in the [integration guide](../tests/dmsg_integration/README.md), [client README](../src/dmsg_client/README.md) and [credential-use contract](protocol/secrets.md).

| Topic | Evidence |
| ------------------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Primitives/encoding | [crypto.rs](../src/dmsg_client/src/crypto.rs), [pqc.rs](../src/dmsg_client/src/pqc.rs), [protocol pqc.rs](../src/dmsg_protocol/src/pqc.rs), [codec.rs](../src/dmsg_client/src/codec.rs), [client vectors](../tests/vectors/client/README.md) |
| Post-quantum cryptography and vectors | [pqc.rs](../src/dmsg_client/src/pqc.rs), [user pqc.rs](../src/dmsg_user/src/pqc.rs), [pqc-xwing-v1.json](../tests/vectors/client/pqc-xwing-v1.json), [pqc-recovery-kit-v1.json](../tests/vectors/client/pqc-recovery-kit-v1.json), [pqc-attestation-v2.json](../tests/vectors/client/pqc-attestation-v2.json), [nearby_share.md](protocol/nearby_share.md) |
| Local keys/content/files/roots | [workspace.rs](../src/dmsg_client/src/workspace.rs), [content.rs](../src/dmsg_client/src/content.rs), [files.rs](../src/dmsg_client/src/files.rs), [library](../src/dmsg_client/src/library), [root.rs](../src/dmsg_client/src/root.rs) |
| Storage/locking | [store.rs](../src/dmsg_client/src/store.rs), [client.rs](../src/dmsg_client/src/client.rs), [daemon.rs](../src/dmsg_cli/src/daemon.rs) |
| Accounts/devices/recovery/root commit | [User types](../src/dmsg_types/src/user.rs), [account.rs](../src/dmsg_user/src/account.rs), [user pqc.rs](../src/dmsg_user/src/pqc.rs), [recovery.rs](../src/dmsg_user/src/recovery.rs), [client account.rs](../src/dmsg_client/src/account.rs) |
| Recovery derivation/attestation | [COSE types](../src/dmsg_types/src/cose.rs), [COSE API](../src/dmsg_cose/src/api.rs), [attest.rs](../src/dmsg_client/src/attest.rs), [protocol](protocol/README.md) |
| Web requests | [connect.rs](../src/dmsg_client/src/connect.rs), [dmsg-connect/1](protocol/connect-v1.md) |
| Hardware approval/device binding | [hardware.rs](../src/dmsg_protocol/src/hardware.rs), [approval_key.rs](../src/dmsg_client/src/approval_key.rs), [workspace.rs](../src/dmsg_client/src/workspace.rs), [enclave.rs](../src/dmsg_cli/src/enclave.rs), [Enclave.swift](../src/dmsg_cli/swift/Enclave.swift), [AppleSecurity.swift](../src/dmsg_ios/Platform/AppleSecurity.swift), [AndroidSecurity.kt](../src/dmsg_android/app/src/main/java/net/dmsg/android/platform/AndroidSecurity.kt), [account contract](protocol/account_root.md) |
| Tests | `dmsg_client`'s `*_tests.rs` and `vectors.rs`, `dmsg_user`'s [tests.rs](../src/dmsg_user/src/tests.rs), [hardware.rs](../tests/dmsg_integration/tests/control_plane/hardware.rs), [desktop.rs](../tests/dmsg_integration/tests/desktop.rs), [test-dmsg-hardware-upgrade.sh](../scripts/test-dmsg-hardware-upgrade.sh) |
