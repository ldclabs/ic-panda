# PQMail Profile B: Witnessed Global Key Transparency Log (Draft v0.5)

Optional specification `pqmail-kt/1` (Working Draft). Each participating domain maintains a **256-level bitmap-compressed sparse state tree** and appends each epoch's global state root to an **RFC 9162 append-only epoch log** cosigned by an independent witness. Whether a domain hosts a hundred or tens of millions of mailboxes, the log operator and witness cosign only **1 global root per epoch (`O(1)`)**, disclosing zero plaintext mailbox names to the witness while providing uniform global equivocation resistance even on first lookup. Proofs are carried in the key bundle's `unprotected[-65540]` header as `{1: "pqmail-kt/1", 2: proof_bytes}`. [Core Specification §4](pqmail-v1.md#4-public-key-discovery-and-deadlock-free-rollover) · [Proof CDDL](pqmail-profile-b-v1.cddl).

## 1. Trust Root and Two-Layer Tree Construction

A verifier pins two distinct raw ML-DSA-65 public keys (ordered `[log_public_key, witness_public_key]`, 1,952 bytes each) for an exact lowercase ASCII domain via out-of-band trusted configuration. Below, `C` denotes Core §2.4 deterministic CBOR, `H` denotes SHA-256, and `MAX_CLOCK_SKEW = 300` seconds:

```text
anchor      = H(C(["pqmail/b/anchor/1", domain, log_public_key, witness_public_key]))
slot        = H(C(["pqmail/b/slot/1", anchor, lookup_local]))
state_leaf  = H(0x00 || C([bundle.address, bundle.version, H(bundle_payload_bytes)]))
empty_0     = H(0x02)
node(l, r)  = H(0x01 || l || r)
epoch_leaf  = H(0x00 || state_root)
head        = C(["pqmail/b/head/1", anchor, log_size, log_root, issued_at])
proof_bytes = C([log_size, issued_at, bitmap, state_siblings, log_inclusion, log_consistency, log_sig, witness_sig])
```

- **Bitmap-Compressed Sparse State Tree (256 levels)**: Define `empty_{i+1} = node(empty_i, empty_i)`. Walking leaf-to-root (`i = 0..255`), corresponding to bit `255 - i` from the root of `slot` (bit `i % 8` of `slot[31 - floor(i / 8)]`): if the sibling at level `i` differs from `empty_i`, set the corresponding bit in `bitmap` to `1` and append that 32-byte sibling to `state_siblings` in ascending `i` order; if the sibling equals `empty_i`, the bitmap bit **MUST** be `0` and the sibling **MUST** be omitted (non-canonical redundant `empty_i` siblings **MUST** be rejected).
- **Append-Only Epoch Log ([RFC 9162 §2.1](https://www.rfc-editor.org/rfc/rfc9162#section-2.1))**: Each epoch appends the latest global `state_root` as `epoch_leaf` at the tail of the log (index `log_size - 1`). `log_inclusion` proves only that the tail entry `log_size - 1` belongs to `log_root`; `log_consistency` proves that `log_root` extends the client's cached global checkpoint `(old_log_size, old_log_root)`. Clients may append `?pqmail-b-from=N` (`N = 0` on first lookup) to request a consistency proof from their cached log size.

## 2. Verification

1. Verify the target mailbox identity, bundle validity period, and bundle self-signature per Core §2.1 and §4.1. Extract the unique `pqmail-kt/1` entry from `unprotected[-65540]` and strictly decode `proof_bytes` per the CDDL.
2. Require `bundle.issued_at <= issued_at <= now + MAX_CLOCK_SKEW` and `now - issued_at < 3600` seconds.
3. Verify `state_siblings.length == popcount(bitmap)`, reject any sibling equal to `empty_i`, and reconstruct `state_root` from `state_leaf`, `bitmap`, and `state_siblings`. Reconstruct `log_root` from `epoch_leaf = H(0x00 || state_root)` and `log_inclusion` (whose length **MUST** equal the popcount of `log_size - 1`). Verify both raw ML-DSA-65 signatures (`log_sig`, `witness_sig`, empty context per RFC 9964 §5) over `head` using the pinned keys.
4. Load the domain's shared global checkpoint `(old_log_size, old_log_root, old_issued_at)`: on first acceptance, `log_consistency` **MUST** be empty; when a checkpoint exists, reject if `log_size < old_log_size` or `issued_at < old_issued_at`; if `log_size == old_log_size`, require `log_root == old_log_root` and empty `log_consistency`; if `log_size > old_log_size`, verify the full RFC 9162 §2.1.4.2 consistency proof.
5. Run Core §4.3 pin-update checks, then atomically persist the updated global checkpoint and mailbox pin.

## 3. Reproducible Conformance Vectors

[profile-b.vectors.json](../../tests/vectors/pqmail-v1/profile-b.vectors.json) covers multiple mailboxes sharing an epoch root, non-power-of-two log growth from size 3 to 5, non-tail epoch leaf rejection, redundant `empty_i` bitmap rejection, and clock-skew boundary checks:

```sh
node scripts/gen-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
cmp /tmp/pqmail-b.json tests/vectors/pqmail-v1/profile-b.vectors.json
node scripts/verify-pqmail-vectors.mjs --profile-b /tmp/pqmail-b.json
```
