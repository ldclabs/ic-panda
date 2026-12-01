/**
 * Post-quantum primitives for Phase 0/1: X-Wing HPKE (`0x647a`, HKDF-SHA256,
 * AES-256-GCM, Base mode) and the offline asymmetric `PQ Recovery Kit` paper
 * card format (`DMSG-PQK1-...`).
 *
 * X-Wing secret keys are stored and exchanged directly as the 32-byte raw
 * X-Wing seed (`draft-connolly-cfrg-xwing-kem`), matching Rust
 * `dmsg_client::pqc` without an extra HPKE `DeriveKeyPair` layer.
 */
import { expand as hkdfExpand, extract as hkdfExtract } from "@noble/hashes/hkdf.js";
import { sha256 } from "@noble/hashes/sha2.js";
import { ml_kem768_x25519 } from "@noble/post-quantum/hybrid.js";
import { DmsgError, ensure } from "./cose-errors.ts";
import { canonical, concat, digest, utf8 } from "./encoding.ts";

/** Protocol suite identifier for Phase 1 X-Wing HPKE Base mode. */
export const XWING_SUITE = "xwing-hkdf-sha256-aes256gcm";

/** IANA / HPKE KEM identifier for X-Wing (`MLKEM768-X25519`). */
export const XWING_KEM_ID = 0x647a;

/** IANA / HPKE KDF identifier for HKDF-SHA256. */
export const XWING_KDF_ID = 0x0001;

/** IANA / HPKE AEAD identifier for AES-256-GCM. */
export const XWING_AEAD_ID = 0x0002;

/** Byte length of an X-Wing raw private seed. */
export const XWING_SEED_LEN = 32;

/** Byte length of an X-Wing encapsulation (public) key. */
export const XWING_PUBLIC_LEN = 1216;

/** Byte length of an X-Wing encapsulated key (`enc`). */
export const XWING_ENC_LEN = 1120;

/** Byte length of deterministic encapsulation randomness (ML-KEM 32 B + X25519 32 B). */
export const XWING_ENCAP_RANDOMNESS_LEN = 64;

/** Maximum HPKE `info` length accepted across Rust and TypeScript. */
export const MAX_HPKE_INFO_LEN = 65_530;

/** Byte length of a `PQ Recovery Kit` identifier. */
export const PQ_RECOVERY_KIT_ID_LEN = 16;

/** Format version byte embedded inside a `PQ Recovery Kit` v1 paper card. */
export const PQ_RECOVERY_KIT_VERSION = 1;

/** Canonical human-readable prefix of a `PQ Recovery Kit` v1 paper card. */
export const PQ_RECOVERY_KIT_PREFIX = "DMSG-PQK1-";

const PQ_RECOVERY_KIT_CHECKSUM_LEN = 6;
const PQ_RECOVERY_KIT_RAW_LEN =
  1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN + PQ_RECOVERY_KIT_CHECKSUM_LEN;
const PQ_RECOVERY_KIT_CROCKFORD_LEN = (PQ_RECOVERY_KIT_RAW_LEN * 8) / 5;
const CROCKFORD_ALPHABET = "0123456789ABCDEFGHJKMNPQRSTVWXYZ";
const MLKEM768_Q = 3329;
const MLKEM768_POLY_VEC_BYTES = 1152;

const EMPTY = new Uint8Array(0);
const HPKE_VERSION = utf8("HPKE-v1");
const HPKE_SUITE_ID = concat(
  utf8("HPKE"),
  Uint8Array.of(
    (XWING_KEM_ID >> 8) & 0xff,
    XWING_KEM_ID & 0xff,
    (XWING_KDF_ID >> 8) & 0xff,
    XWING_KDF_ID & 0xff,
    (XWING_AEAD_ID >> 8) & 0xff,
    XWING_AEAD_ID & 0xff,
  ),
);
const LABEL_PSK_ID_HASH = utf8("psk_id_hash");
const LABEL_INFO_HASH = utf8("info_hash");
const LABEL_SECRET = utf8("secret");
const LABEL_KEY = utf8("key");
const LABEL_BASE_NONCE = utf8("base_nonce");
const MODE_BASE = Uint8Array.of(0x00);

/** An X-Wing HPKE base-mode envelope carrying raw binary bytes (`bstr` in CBOR). */
export interface XWingEnvelope {
  /** The 1,120-byte X-Wing encapsulated key (`enc`). */
  enc: Uint8Array;
  /** AES-256-GCM ciphertext and 16-byte authentication tag. */
  ciphertext: Uint8Array;
}

/** Offline asymmetric X-Wing recovery kit (`kitId` + 32-byte raw `seed`). */
export interface PqRecoveryKit {
  /** 16-byte random identifier tying the paper card to the on-chain commitment. */
  kitId: Uint8Array;
  /** 32-byte raw X-Wing decapsulation seed (`rk_seed`). */
  seed: Uint8Array;
}

function ownedBytes(bytes: Uint8Array): Uint8Array<ArrayBuffer> {
  const out = new Uint8Array(new ArrayBuffer(bytes.byteLength));
  out.set(bytes);
  return out;
}

function u16be(value: number): Uint8Array {
  return Uint8Array.of((value >> 8) & 0xff, value & 0xff);
}

function labeledExtract(
  salt: Uint8Array,
  label: Uint8Array,
  ikm: Uint8Array,
): Uint8Array {
  return hkdfExtract(
    sha256,
    concat(HPKE_VERSION, HPKE_SUITE_ID, label, ikm),
    salt,
  );
}

function labeledExpand(
  prk: Uint8Array,
  label: Uint8Array,
  info: Uint8Array,
  length: number,
): Uint8Array {
  return hkdfExpand(
    sha256,
    prk,
    concat(u16be(length), HPKE_VERSION, HPKE_SUITE_ID, label, info),
    length,
  );
}

function keyScheduleBase(sharedSecret: Uint8Array, info: Uint8Array): {
  key: Uint8Array;
  nonce: Uint8Array;
} {
  const pskIdHash = labeledExtract(EMPTY, LABEL_PSK_ID_HASH, EMPTY);
  const infoHash = labeledExtract(EMPTY, LABEL_INFO_HASH, info);
  const context = concat(MODE_BASE, pskIdHash, infoHash);
  const secret = labeledExtract(sharedSecret, LABEL_SECRET, EMPTY);
  try {
    const key = labeledExpand(secret, LABEL_KEY, context, 32);
    const nonce = labeledExpand(secret, LABEL_BASE_NONCE, context, 12);
    return { key, nonce };
  } finally {
    secret.fill(0);
  }
}

/** Derive the 1,216-byte X-Wing public key from a raw 32-byte X-Wing seed. */
export function xwingPublic(seed: Uint8Array): Uint8Array {
  ensure(
    seed instanceof Uint8Array && seed.length === XWING_SEED_LEN,
    "INVALID_INPUT",
  );
  return ml_kem768_x25519.getPublicKey(seed);
}

/** Validate that `publicKey` is a syntactically valid 1,216-byte X-Wing key. */
export function xwingValidatePublic(publicKey: Uint8Array): void {
  ensure(
    publicKey instanceof Uint8Array && publicKey.length === XWING_PUBLIC_LEN,
    "INTEGRITY_FAILED",
  );
  // FIPS 203 §7.2 encapsulation key modulus check: every 12-bit coefficient < q=3329.
  for (let i = 0; i < MLKEM768_POLY_VEC_BYTES; i += 3) {
    const b0 = publicKey[i]!;
    const b1 = publicKey[i + 1]!;
    const b2 = publicKey[i + 2]!;
    const c0 = b0 | ((b1 & 0x0f) << 8);
    const c1 = (b1 >> 4) | (b2 << 4);
    ensure(c0 < MLKEM768_Q && c1 < MLKEM768_Q, "INTEGRITY_FAILED");
  }
  // X25519 public key tail [1184..1216] must not be the all-zero low-order point.
  let nonzero = 0;
  for (let i = 1184; i < XWING_PUBLIC_LEN; i++) {
    nonzero |= publicKey[i]!;
  }
  ensure(nonzero !== 0, "INTEGRITY_FAILED");
}

/** Commitment digest for a device PQ KEM public key (`dmsg/pq-kem-key/1`). */
export function pqKemKeyDigest(suite: string, publicKey: Uint8Array): Uint8Array {
  return digest("dmsg/pq-kem-key/1", [suite, publicKey]);
}

/** Commitment digest for a `PQ Recovery Kit` public key (`dmsg/pq-recovery-kit-pub/1`). */
export function pqRecoveryKitDigest(
  kitId: Uint8Array,
  suite: string,
  publicKey: Uint8Array,
): Uint8Array {
  ensure(
    kitId instanceof Uint8Array && kitId.length === PQ_RECOVERY_KIT_ID_LEN,
    "INVALID_INPUT",
  );
  return digest("dmsg/pq-recovery-kit-pub/1", [kitId, suite, publicKey]);
}

/**
 * Seal `plaintext` to a 1,216-byte X-Wing public key under HPKE Base mode
 * (`X-Wing + HKDF-SHA256 + AES-256-GCM`). Defaults `aad` to `info`.
 *
 * Pass `randomness` (64 bytes) only in deterministic test-vector verification.
 */
export async function xwingSeal(
  recipient: Uint8Array,
  plaintext: Uint8Array,
  info: Uint8Array,
  aad: Uint8Array = info,
  randomness?: Uint8Array,
): Promise<XWingEnvelope> {
  ensure(info.length <= MAX_HPKE_INFO_LEN, "QUOTA_EXCEEDED");
  xwingValidatePublic(recipient);
  if (randomness !== undefined) {
    ensure(
      randomness instanceof Uint8Array &&
        randomness.length === XWING_ENCAP_RANDOMNESS_LEN,
      "INVALID_INPUT",
    );
  }
  let enc: Uint8Array;
  let sharedSecret: Uint8Array;
  try {
    const result = ml_kem768_x25519.encapsulate(recipient, randomness);
    enc = result.cipherText;
    sharedSecret = result.sharedSecret;
  } catch {
    throw new DmsgError("INTEGRITY_FAILED");
  }

  let key: Uint8Array | undefined;
  let nonce: Uint8Array | undefined;
  try {
    ({ key, nonce } = keyScheduleBase(sharedSecret, info));
    const cryptoKey = await crypto.subtle.importKey(
      "raw",
      ownedBytes(key),
      "AES-GCM",
      false,
      ["encrypt"],
    );
    const sealed = await crypto.subtle.encrypt(
      {
        name: "AES-GCM",
        iv: ownedBytes(nonce),
        additionalData: ownedBytes(aad),
      },
      cryptoKey,
      ownedBytes(plaintext),
    );
    return { enc, ciphertext: new Uint8Array(sealed) };
  } finally {
    sharedSecret.fill(0);
    key?.fill(0);
    nonce?.fill(0);
  }
}

/** Open an X-Wing HPKE Base-mode envelope with the recipient's raw 32-byte seed. */
export async function xwingOpen(
  seed: Uint8Array,
  envelope: XWingEnvelope,
  info: Uint8Array,
  aad: Uint8Array = info,
): Promise<Uint8Array> {
  ensure(info.length <= MAX_HPKE_INFO_LEN, "QUOTA_EXCEEDED");
  ensure(
    seed instanceof Uint8Array && seed.length === XWING_SEED_LEN,
    "INVALID_INPUT",
  );
  ensure(
    envelope.enc instanceof Uint8Array &&
      envelope.enc.length === XWING_ENC_LEN &&
      envelope.ciphertext instanceof Uint8Array &&
      envelope.ciphertext.length >= 16,
    "INTEGRITY_FAILED",
  );
  let sharedSecret: Uint8Array;
  try {
    sharedSecret = ml_kem768_x25519.decapsulate(envelope.enc, seed);
  } catch {
    throw new DmsgError("INTEGRITY_FAILED");
  }

  let key: Uint8Array | undefined;
  let nonce: Uint8Array | undefined;
  try {
    ({ key, nonce } = keyScheduleBase(sharedSecret, info));
    const cryptoKey = await crypto.subtle.importKey(
      "raw",
      ownedBytes(key),
      "AES-GCM",
      false,
      ["decrypt"],
    );
    const plain = await crypto.subtle.decrypt(
      {
        name: "AES-GCM",
        iv: ownedBytes(nonce),
        additionalData: ownedBytes(aad),
      },
      cryptoKey,
      ownedBytes(envelope.ciphertext),
    );
    return new Uint8Array(plain);
  } catch {
    throw new DmsgError("INTEGRITY_FAILED");
  } finally {
    sharedSecret.fill(0);
    key?.fill(0);
    nonce?.fill(0);
  }
}

/** Encode an [`XWingEnvelope`] as canonical CBOR (`{ ciphertext: bstr, enc: bstr }`). */
export function encodeXWingEnvelope(envelope: XWingEnvelope): Uint8Array {
  return canonical({ enc: envelope.enc, ciphertext: envelope.ciphertext });
}

/** Generate a fresh random `PQ Recovery Kit` using `crypto.getRandomValues`. */
export function generatePqRecoveryKit(): PqRecoveryKit {
  const kitId = crypto.getRandomValues(new Uint8Array(PQ_RECOVERY_KIT_ID_LEN));
  const seed = crypto.getRandomValues(new Uint8Array(XWING_SEED_LEN));
  return { kitId, seed };
}

function recoveryKitCardChecksum(kitId: Uint8Array, seed: Uint8Array): Uint8Array {
  return digest("dmsg/pq-recovery-kit-card/1", [
    BigInt(PQ_RECOVERY_KIT_VERSION),
    kitId,
    seed,
  ]).subarray(0, PQ_RECOVERY_KIT_CHECKSUM_LEN);
}

/** Format a `PQ Recovery Kit` as canonical paper-card text (`DMSG-PQK1-XXXX-...`). */
export function formatPqRecoveryKitCard(kit: PqRecoveryKit): string {
  ensure(
    kit.kitId instanceof Uint8Array &&
      kit.kitId.length === PQ_RECOVERY_KIT_ID_LEN &&
      kit.seed instanceof Uint8Array &&
      kit.seed.length === XWING_SEED_LEN,
    "INVALID_INPUT",
  );
  const raw = new Uint8Array(PQ_RECOVERY_KIT_RAW_LEN);
  try {
    raw[0] = PQ_RECOVERY_KIT_VERSION;
    raw.set(kit.kitId, 1);
    raw.set(kit.seed, 1 + PQ_RECOVERY_KIT_ID_LEN);
    raw.set(
      recoveryKitCardChecksum(kit.kitId, kit.seed),
      1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN,
    );
    const chars = encodeCrockford55(raw);
    const groups: string[] = [];
    for (let i = 0; i < chars.length; i += 4) {
      groups.push(chars.slice(i, i + 4));
    }
    return PQ_RECOVERY_KIT_PREFIX + groups.join("-");
  } finally {
    raw.fill(0);
  }
}

/** Parse and verify a `DMSG-PQK1-...` paper card string. */
export function parsePqRecoveryKitCard(text: string): PqRecoveryKit {
  ensure(typeof text === "string", "INVALID_INPUT");
  const upper = text.trim().toUpperCase();
  let rest: string;
  if (upper.startsWith(PQ_RECOVERY_KIT_PREFIX)) {
    rest = upper.slice(PQ_RECOVERY_KIT_PREFIX.length);
  } else if (upper.startsWith("DMSG-PQK")) {
    throw new DmsgError("UNSUPPORTED_PROTOCOL");
  } else {
    throw new DmsgError("INVALID_INPUT");
  }

  const values = new Uint8Array(PQ_RECOVERY_KIT_CROCKFORD_LEN);
  const raw = new Uint8Array(PQ_RECOVERY_KIT_RAW_LEN);
  try {
    let count = 0;
    for (let i = 0; i < rest.length; i++) {
      const code = rest.charCodeAt(i);
      if (
        code === 0x2d ||
        code === 0x20 ||
        code === 0x09 ||
        code === 0x0a ||
        code === 0x0d ||
        code === 0x0b ||
        code === 0x0c
      ) {
        continue;
      }
      const val = decodeCrockfordCode(code);
      ensure(val >= 0 && count < PQ_RECOVERY_KIT_CROCKFORD_LEN, "INVALID_INPUT");
      values[count++] = val;
    }
    ensure(count === PQ_RECOVERY_KIT_CROCKFORD_LEN, "INVALID_INPUT");

    decodeCrockford88(values, raw);
    ensure(raw[0] === PQ_RECOVERY_KIT_VERSION, "UNSUPPORTED_PROTOCOL");

    const kitId = raw.slice(1, 1 + PQ_RECOVERY_KIT_ID_LEN);
    const seed = raw.slice(
      1 + PQ_RECOVERY_KIT_ID_LEN,
      1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN,
    );
    const expected = recoveryKitCardChecksum(kitId, seed);
    const actual = raw.subarray(1 + PQ_RECOVERY_KIT_ID_LEN + XWING_SEED_LEN);
    let diff = 0;
    for (let i = 0; i < PQ_RECOVERY_KIT_CHECKSUM_LEN; i++) {
      diff |= actual[i]! ^ expected[i]!;
    }
    if (diff !== 0) {
      seed.fill(0);
      throw new DmsgError("INTEGRITY_FAILED");
    }
    return { kitId, seed };
  } finally {
    values.fill(0);
    raw.fill(0);
  }
}

function encodeCrockford55(input: Uint8Array): string {
  let out = "";
  for (let i = 0; i < PQ_RECOVERY_KIT_RAW_LEN; i += 5) {
    const b0 = input[i]!;
    const b1 = input[i + 1]!;
    const b2 = input[i + 2]!;
    const b3 = input[i + 3]!;
    const b4 = input[i + 4]!;
    out +=
      CROCKFORD_ALPHABET[b0 >> 3]! +
      CROCKFORD_ALPHABET[((b0 & 0x07) << 2) | (b1 >> 6)]! +
      CROCKFORD_ALPHABET[(b1 >> 1) & 0x1f]! +
      CROCKFORD_ALPHABET[((b1 & 0x01) << 4) | (b2 >> 4)]! +
      CROCKFORD_ALPHABET[((b2 & 0x0f) << 1) | (b3 >> 7)]! +
      CROCKFORD_ALPHABET[(b3 >> 2) & 0x1f]! +
      CROCKFORD_ALPHABET[((b3 & 0x03) << 3) | (b4 >> 5)]! +
      CROCKFORD_ALPHABET[b4 & 0x1f]!;
  }
  return out;
}

function decodeCrockford88(values: Uint8Array, out: Uint8Array): void {
  for (let i = 0, j = 0; i < PQ_RECOVERY_KIT_CROCKFORD_LEN; i += 8, j += 5) {
    const v0 = values[i]!;
    const v1 = values[i + 1]!;
    const v2 = values[i + 2]!;
    const v3 = values[i + 3]!;
    const v4 = values[i + 4]!;
    const v5 = values[i + 5]!;
    const v6 = values[i + 6]!;
    const v7 = values[i + 7]!;
    out[j] = (v0 << 3) | (v1 >> 2);
    out[j + 1] = ((v1 << 6) | (v2 << 1) | (v3 >> 4)) & 0xff;
    out[j + 2] = ((v3 << 4) | (v4 >> 1)) & 0xff;
    out[j + 3] = ((v4 << 7) | (v5 << 2) | (v6 >> 3)) & 0xff;
    out[j + 4] = ((v6 << 5) | v7) & 0xff;
  }
}

function decodeCrockfordCode(code: number): number {
  if (code === 0x30 || code === 0x4f) return 0; // 0, O
  if (code === 0x31 || code === 0x49 || code === 0x4c) return 1; // 1, I, L
  if (code >= 0x32 && code <= 0x39) return code - 0x30; // 2-9
  if (code >= 0x41 && code <= 0x48) return 10 + (code - 0x41); // A-H
  if (code >= 0x4a && code <= 0x4b) return 18 + (code - 0x4a); // J-K
  if (code >= 0x4d && code <= 0x4e) return 20 + (code - 0x4d); // M-N
  if (code >= 0x50 && code <= 0x54) return 22 + (code - 0x50); // P-T
  if (code >= 0x56 && code <= 0x5a) return 27 + (code - 0x56); // V-Z
  return -1;
}
