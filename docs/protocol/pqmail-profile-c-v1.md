# PQMail Profile C: Configurable Quorum Registry Certified State (Draft v0.5)

Optional specification `pqmail-state/1` (Working Draft). A registry committee of `n` locally configured validators signs a finalized global sparse state tree root whenever at least `threshold` validators agree; clients verify the target mailbox's current key bundle along a bitmap-compressed sparse tree path (reducing path size by more than 90% compared to an uncompressed 8 KiB path). Proofs are carried in the key bundle's `unprotected[-65540]` header as `{1: "pqmail-state/1", 2: proof_bytes}`. [Core Specification §4](pqmail-v1.md#4-public-key-discovery-and-deadlock-free-rollover) · [Proof CDDL](pqmail-profile-c-v1.cddl).

## 1. Configurable Trust Root and Bitmap-Compressed State Tree

A verifier pins a list of raw ML-DSA-65 validator public keys (`1 <= n <= 64`, strictly ascending by unsigned lexicographic byte order with no duplicates, indexed `0 .. n-1`) and a quorum threshold `threshold` (`1 <= threshold <= n`; a typical BFT configuration sets `threshold >= floor(2n / 3) + 1`) for an exact lowercase ASCII domain. Below, `C` denotes Core §2.4 deterministic CBOR, `H` denotes SHA-256, and `MAX_CLOCK_SKEW = 300` seconds:

```text
anchor      = H(C(["pqmail/c/anchor/1", domain, threshold, sorted_public_keys]))
slot        = H(C(["pqmail/c/slot/1", domain, lookup_local]))
leaf        = H(0x00 || C([bundle.address, bundle.version, H(bundle_payload_bytes)]))
empty_0     = H(0x02)
node(l, r)  = H(0x01 || l || r)
head        = C(["pqmail/c/head/1", anchor, height, root, issued_at])
proof_bytes = C([height, issued_at, bitmap, siblings, votes])
```

- **Bitmap-Compressed Path**: Shares the exact 256-level bitmap-compressed sparse tree construction of [Profile B](pqmail-profile-b-v1.md). `bitmap` (32 bytes) marks levels with non-empty siblings, and `siblings` carries only non-default sibling digests in leaf-to-root order (including a default `empty_i` digest in `siblings` **MUST** be rejected).
- **Quorum Votes**: `votes` contains at least `threshold` `[validator_index, ml_dsa_65_sig]` pairs with strictly ascending `validator_index < n`, where each validator signs the identical `head` using raw ML-DSA-65 (empty context per [RFC 9964 §5](https://www.rfc-editor.org/rfc/rfc9964#section-5)).

## 2. Verification

1. Verify the target mailbox identity, bundle validity period, and bundle self-signature per Core §2.1 and §4.1. Select the locally configured `(threshold, sorted_public_keys)` for the domain, extract the unique `pqmail-state/1` entry from `unprotected[-65540]`, and strictly decode `proof_bytes` per the CDDL.
2. Require `bundle.issued_at <= issued_at <= now + MAX_CLOCK_SKEW` and `now - issued_at < 3600` seconds.
3. Verify `siblings.length == popcount(bitmap)` and reject any non-canonical sibling equal to `empty_i`; reconstruct `root` along `slot` and construct `head`.
4. Verify `votes.length >= threshold`, all `validator_index` values are strictly ascending within `0 .. n-1`, and every signature verifies against the corresponding validator public key.
5. Load the shared global checkpoint keyed by `anchor`: reject any rollback in `height` or `issued_at`; for equal `height`, require identical `root` and `issued_at`. Execute Core §4.3 pin-update checks, then atomically persist the updated global checkpoint and mailbox pin.

## 3. Reproducible Conformance Vectors

[profile-c.vectors.json](../../tests/vectors/pqmail-v1/profile-c.vectors.json) covers configurable quorums (including a `5-of-7` expanded committee), multiple mailboxes sharing a state height, cross-mailbox height-rollback prevention, bitmap compression, and redundant `empty_i` sibling rejection:

```sh
node scripts/gen-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
cmp /tmp/pqmail-c.json tests/vectors/pqmail-v1/profile-c.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-c /tmp/pqmail-c.json
```
