import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { hex, unhex } from "../src/encoding.ts";
import {
  XWING_SUITE,
  encodeXWingEnvelope,
  formatPqRecoveryKitCard,
  generatePqRecoveryKit,
  parsePqRecoveryKitCard,
  pqKemKeyDigest,
  pqRecoveryKitDigest,
  xwingOpen,
  xwingPublic,
  xwingSeal,
  xwingValidatePublic,
} from "../src/pqc.ts";

const readVector = (name: string) =>
  JSON.parse(
    readFileSync(
      new URL(`../../../tests/vectors/client/${name}`, import.meta.url),
      "utf8",
    ),
  );

const bytes = (s: string) => (s.length === 0 ? new Uint8Array(0) : unhex(s));

test("X-Wing HPKE vectors match Rust byte-for-byte", async () => {
  const vectors = readVector("pqc-xwing-v1.json");
  assert.equal(vectors.suite, XWING_SUITE);

  for (const kp of vectors.keypairs) {
    const seed = bytes(kp.seed_hex);
    const pk = xwingPublic(seed);
    assert.equal(hex(pk), kp.public_hex, kp.name);
    xwingValidatePublic(pk);
    assert.equal(
      hex(pqKemKeyDigest(XWING_SUITE, pk)),
      kp.public_digest_hex,
      kp.name,
    );
  }

  for (const entry of vectors.seal) {
    const seed = bytes(entry.seed_hex);
    const pk = bytes(entry.public_hex);
    const rand = bytes(entry.randomness_hex);
    const info = bytes(entry.info_hex);
    const aad = bytes(entry.aad_hex);
    const plaintext = bytes(entry.plaintext_hex);

    const sealed = await xwingSeal(pk, plaintext, info, aad, rand);
    assert.equal(hex(sealed.enc), entry.enc_hex, entry.name);
    assert.equal(hex(sealed.ciphertext), entry.ciphertext_hex, entry.name);
    assert.equal(
      hex(encodeXWingEnvelope(sealed)),
      entry.envelope_cbor_hex,
      entry.name,
    );

    const opened = await xwingOpen(seed, sealed, info, aad);
    assert.equal(hex(opened), entry.plaintext_hex, entry.name);

    const fresh = await xwingSeal(pk, plaintext, info, aad);
    assert.notEqual(hex(fresh.enc), entry.enc_hex, entry.name);
    assert.equal(
      hex(await xwingOpen(seed, fresh, info, aad)),
      entry.plaintext_hex,
      entry.name,
    );
  }

  for (const bad of vectors.reject_open) {
    await assert.rejects(
      xwingOpen(
        bytes(bad.seed_hex),
        { enc: bytes(bad.enc_hex), ciphertext: bytes(bad.ciphertext_hex) },
        bytes(bad.info_hex),
        bytes(bad.aad_hex),
      ),
      { code: "INTEGRITY_FAILED" },
      bad.name,
    );
  }

  for (const bad of vectors.reject_public) {
    const pk = bytes(bad.public_hex);
    assert.throws(
      () => xwingValidatePublic(pk),
      { code: "INTEGRITY_FAILED" },
      bad.name,
    );
    await assert.rejects(
      xwingSeal(pk, new Uint8Array([1, 2, 3]), new Uint8Array([4])),
      { code: "INTEGRITY_FAILED" },
      bad.name,
    );
  }
});

test("PQ Recovery Kit v1 vectors match Rust byte-for-byte", async () => {
  const vectors = readVector("pqc-recovery-kit-v1.json");

  for (const entry of vectors.kits) {
    const kit = {
      kitId: bytes(entry.kit_id_hex),
      seed: bytes(entry.seed_hex),
    };
    const card = formatPqRecoveryKitCard(kit);
    assert.equal(card, entry.card_text, entry.name);

    const pk = xwingPublic(kit.seed);
    assert.equal(hex(pk), entry.public_hex, entry.name);
    assert.equal(
      hex(pqRecoveryKitDigest(kit.kitId, XWING_SUITE, pk)),
      entry.public_digest_hex,
      entry.name,
    );

    const parsed = parsePqRecoveryKitCard(card);
    assert.equal(hex(parsed.kitId), entry.kit_id_hex);
    assert.equal(hex(parsed.seed), entry.seed_hex);

    for (const variant of entry.accepted_variants) {
      const parsedVariant = parsePqRecoveryKitCard(variant);
      assert.equal(hex(parsedVariant.kitId), entry.kit_id_hex);
      assert.equal(hex(parsedVariant.seed), entry.seed_hex);
    }

    const env = entry.recovery_envelope;
    const sealed = await xwingSeal(
      pk,
      bytes(env.plaintext_hex),
      bytes(env.info_hex),
      bytes(env.info_hex),
      bytes(env.randomness_hex),
    );
    assert.equal(hex(sealed.enc), env.enc_hex);
    assert.equal(hex(sealed.ciphertext), env.ciphertext_hex);
    const opened = await xwingOpen(parsed.seed, sealed, bytes(env.info_hex));
    assert.equal(hex(opened), env.plaintext_hex);
  }

  for (const bad of vectors.reject_cards) {
    assert.throws(
      () => parsePqRecoveryKitCard(bad.card_text),
      { code: bad.error },
      bad.name,
    );
  }
});

test("random PQ Recovery Kit round-trip", async () => {
  const kit = generatePqRecoveryKit();
  const card = formatPqRecoveryKitCard(kit);
  const parsed = parsePqRecoveryKitCard(card);
  assert.equal(hex(parsed.kitId), hex(kit.kitId));
  assert.equal(hex(parsed.seed), hex(kit.seed));

  const pk = xwingPublic(kit.seed);
  const info = new TextEncoder().encode("dmsg/pqc/random-roundtrip");
  const msg = new TextEncoder().encode("vault-root-key-32-bytes-01234567");
  const sealed = await xwingSeal(pk, msg, info);
  const opened = await xwingOpen(parsed.seed, sealed, info);
  assert.deepEqual(opened, msg);

  // Reject an all-zero X25519 public key tail [1184..1216].
  const badTail = pk.slice();
  badTail.fill(0, 1184);
  assert.throws(() => xwingValidatePublic(badTail), {
    code: "INTEGRITY_FAILED",
  });
});
