import { ed25519 } from "@noble/curves/ed25519.js";
import { ml_dsa65 } from "@noble/post-quantum/ml-dsa.js";
import {
  APP_ACTION_PROFILE,
  MEDIA_TYPE_PATTERN,
  validateAppAction,
} from "./action.ts";
import type { AppAction } from "./contracts.ts";
import { canonical, decodeBounded, decodeCanonical } from "./cose-codec.ts";
import { ensure } from "./cose-errors.ts";
import {
  canonical as actionBytes,
  decodeCanonical as decodeActionWire,
  equalBytes,
  isWellFormed,
  sha256,
  unutf8,
  utf8,
} from "./encoding.ts";

export const TEXT_PROFILE = "application/vnd.dmsg.text-statement+cose;v=1";
export const DIGEST_PROFILE = "application/vnd.dmsg.digest-statement+cose;v=1";
export const FILE_STATEMENT_PROFILE =
  "application/vnd.dmsg.file-statement+cose;v=1";
export const FILE_STATEMENT_CONTENT_TYPE = "application/cbor";
export const MAX_FILE_STATEMENT_BYTES = 16384;
export const TEXT_CONTENT_TYPE = "text/plain;charset=utf-8";
export interface DocumentStatement {
  issuer: string;
  subject?: string | undefined;
  issuedAt?: bigint | undefined;
  content:
    | { kind: "app_action"; action: AppAction }
    | { kind: "text"; text: string }
    | {
        kind: "digest";
        sha256: Uint8Array;
        contentType?: string | undefined;
        location?: string | undefined;
      }
    | {
        kind: "file_statement";
        text: string;
        sha256: Uint8Array;
        contentType?: string | undefined;
        location?: string | undefined;
      };
}
export function statementPurpose(content: DocumentStatement["content"]) {
  switch (content.kind) {
    case "app_action":
      return "AppAction";
    case "text":
    case "file_statement":
      return "Statement";
    case "digest":
      return "FileAttestation";
  }
}
export function assertStatement(statement: DocumentStatement) {
  assertUri(statement.issuer);
  if (statement.subject !== undefined) {
    ensure(
      statement.subject.length > 0 &&
        utf8(statement.subject).length <= 8192 &&
        !/[\p{Cc}\uD800-\uDFFF]/u.test(statement.subject),
      "INVALID_INPUT",
    );
    if (statement.subject.includes(":")) assertUri(statement.subject);
  }
  if (statement.issuedAt !== undefined)
    ensure(
      typeof statement.issuedAt === "bigint" &&
        statement.issuedAt >= -0x8000000000000000n &&
        statement.issuedAt <= 0x7fffffffffffffffn,
      "INVALID_INPUT",
    );
  if (statement.content.kind === "app_action") {
    ensure(
      statement.subject === undefined && statement.issuedAt === undefined,
      "UNSUPPORTED_PROTOCOL",
    );
    validateAppAction(statement.content.action);
    return;
  }
  if (
    statement.content.kind === "text" ||
    statement.content.kind === "file_statement"
  )
    ensure(
      statement.content.text.length > 0 &&
        isWellFormed(statement.content.text) &&
        utf8(statement.content.text).length <= 4096,
      "QUOTA_EXCEEDED",
    );
  if (statement.content.kind !== "text") {
    ensure(
      (statement.content.kind === "digest" ||
        statement.content.kind === "file_statement") &&
        statement.content.sha256 instanceof Uint8Array &&
        statement.content.sha256.length === 32,
      "INVALID_INPUT",
    );
    if (statement.content.contentType !== undefined)
      ensure(
        MEDIA_TYPE_PATTERN.test(statement.content.contentType) &&
          utf8(statement.content.contentType).length <= 256,
        "INVALID_INPUT",
      );
    if (statement.content.location !== undefined)
      assertUri(statement.content.location);
  }
}
export function statementBytes(
  statement: DocumentStatement,
  kid: Uint8Array,
) {
  assertStatement(statement);
  ensure(
    kid instanceof Uint8Array && kid.length > 0 && kid.length <= 256,
    "UNSUPPORTED_PROTOCOL",
  );
  const claims = new Map<number, unknown>([[1, statement.issuer]]);
  if (statement.subject !== undefined) claims.set(2, statement.subject);
  if (statement.issuedAt !== undefined) claims.set(6, statement.issuedAt);
  const headers = new Map<number, unknown>([
    [1, -19],
    [4, kid],
    [15, claims],
  ]);
  let payload: Uint8Array;
  if (statement.content.kind === "app_action") {
    headers.set(2, [15, 16]);
    headers.set(16, APP_ACTION_PROFILE);
    headers.set(3, "application/cbor");
    payload = actionBytes(statement.content.action);
  } else if (statement.content.kind === "text") {
    headers.set(2, [15, 16]);
    headers.set(16, TEXT_PROFILE);
    headers.set(3, TEXT_CONTENT_TYPE);
    payload = utf8(statement.content.text);
  } else if (statement.content.kind === "file_statement") {
    headers.set(2, [15, 16]);
    headers.set(16, FILE_STATEMENT_PROFILE);
    headers.set(3, FILE_STATEMENT_CONTENT_TYPE);
    const fields = new Map<number, unknown>([
      [1, statement.content.text],
      [2, statement.content.sha256],
    ]);
    if (statement.content.contentType !== undefined)
      fields.set(3, statement.content.contentType);
    if (statement.content.location !== undefined)
      fields.set(4, statement.content.location);
    payload = canonical(fields);
  } else {
    headers.set(2, [15, 16, 258]);
    headers.set(16, DIGEST_PROFILE);
    headers.set(258, -16);
    if (statement.content.contentType !== undefined)
      headers.set(259, statement.content.contentType);
    if (statement.content.location !== undefined)
      headers.set(260, statement.content.location);
    payload = statement.content.sha256;
  }
  const protectedBytes = canonical(headers);
  const toBeSigned = canonical([
    "Signature1",
    protectedBytes,
    new Uint8Array(),
    payload,
  ]);
  ensure(toBeSigned.length <= 65536, "QUOTA_EXCEEDED");
  return { protectedBytes, payload: Uint8Array.from(payload), toBeSigned };
}
export interface Artifact {
  cose_sign1: Uint8Array | number[];
  cose_key: Uint8Array | number[];
  pq_cose_key?: Uint8Array | number[] | undefined;
}
const MAX_COSE_KEY_BYTES = 4096;
const MLDSA65_PUBLIC_LEN = 1952;
const MLDSA65_SIGNATURE_LEN = 3309;
const isBytes = (value: unknown): value is Uint8Array =>
  value instanceof Uint8Array;
function map(value: unknown): Map<number, unknown> {
  ensure(value instanceof Map, "INTEGRITY_FAILED");
  return value;
}
function optionalText(value: unknown): string | undefined {
  ensure(value === undefined || typeof value === "string", "INTEGRITY_FAILED");
  return value as string | undefined;
}
function parseFileStatement(payload: Uint8Array): DocumentStatement["content"] {
  const fields = map(decodeCanonical(payload, MAX_FILE_STATEMENT_BYTES));
  ensure(
    [...fields.keys()].every((k) => [1, 2, 3, 4].includes(k)) &&
      typeof fields.get(1) === "string" &&
      isBytes(fields.get(2)),
    "UNSUPPORTED_PROTOCOL",
  );
  return {
    kind: "file_statement",
    text: fields.get(1) as string,
    sha256: fields.get(2) as Uint8Array,
    contentType: optionalText(fields.get(3)),
    location: optionalText(fields.get(4)),
  };
}
function parseBody(
  headers: Map<number, unknown>,
  unprotected: Map<number, unknown>,
  payload: Uint8Array,
  includeAlgKid: boolean,
): DocumentStatement {
  const profile = headers.get(16);
  const hash = profile === DIGEST_PROFILE,
    fileStatement = profile === FILE_STATEMENT_PROFILE,
    appAction = profile === APP_ACTION_PROFILE;
  ensure(
    hash || fileStatement || appAction || profile === TEXT_PROFILE,
    "UNSUPPORTED_PROTOCOL",
  );
  const allowed = hash
    ? includeAlgKid
      ? [1, 2, 4, 15, 16, 258, 259, 260]
      : [2, 15, 16, 258, 259, 260]
    : includeAlgKid
      ? [1, 2, 3, 4, 15, 16]
      : [2, 3, 15, 16];
  ensure(
    [...headers.keys()].every((k) => allowed.includes(k)),
    "UNSUPPORTED_PROTOCOL",
  );
  const critical = headers.get(2),
    expected = hash ? [15, 16, 258] : [15, 16];
  ensure(
    Array.isArray(critical) &&
      critical.length === expected.length &&
      expected.every((k) => critical.includes(k)),
    "UNSUPPORTED_PROTOCOL",
  );
  ensure(
    [...unprotected].every(
      ([k, v]) => k === 270 && isBytes(v) && v.length > 0 && v.length <= 131072,
    ),
    "UNSUPPORTED_PROTOCOL",
  );
  const claims = map(headers.get(15));
  ensure(
    [...claims.keys()].every((k) => [1, 2, 6].includes(k)) &&
      typeof claims.get(1) === "string",
    "UNSUPPORTED_PROTOCOL",
  );
  const at = claims.get(6);
  ensure(
    at === undefined ||
      typeof at === "bigint" ||
      (typeof at === "number" && Number.isSafeInteger(at)),
    "INTEGRITY_FAILED",
  );
  const statement: DocumentStatement = {
    issuer: claims.get(1) as string,
    subject: optionalText(claims.get(2)),
    issuedAt: at === undefined ? undefined : BigInt(at as bigint | number),
    content: appAction
      ? {
          kind: "app_action",
          action: decodeActionWire(payload) as unknown as AppAction,
        }
      : hash
        ? {
            kind: "digest",
            sha256: payload,
            contentType: optionalText(headers.get(259)),
            location: optionalText(headers.get(260)),
          }
        : fileStatement
          ? parseFileStatement(payload)
          : { kind: "text", text: unutf8(payload) },
  };
  ensure(
    hash
      ? headers.get(258) === -16 && payload.length === 32
      : headers.get(3) ===
          (fileStatement || appAction
            ? FILE_STATEMENT_CONTENT_TYPE
            : TEXT_CONTENT_TYPE),
    "UNSUPPORTED_PROTOCOL",
  );
  assertStatement(statement);
  return statement;
}
function checkEd25519Key(
  keyBytes: Uint8Array,
  kid: Uint8Array,
): { x: Uint8Array; fingerprint: Uint8Array } {
  ensure(keyBytes.length <= MAX_COSE_KEY_BYTES, "INTEGRITY_FAILED");
  const key = map(decodeBounded(keyBytes));
  ensure(
    !key.has(-4) &&
      key.get(3) === -19 &&
      (!key.has(2) ||
        (isBytes(key.get(2)) && equalBytes(key.get(2) as Uint8Array, kid))),
    "INTEGRITY_FAILED",
  );
  const ops = key.get(4);
  ensure(
    ops === undefined || (Array.isArray(ops) && ops.includes(2)),
    "FORBIDDEN",
  );
  const x = key.get(-2);
  ensure(
    key.get(1) === 1 && key.get(-1) === 6 && isBytes(x) && x.length === 32,
    "INTEGRITY_FAILED",
  );
  const required = new Map<number, unknown>([
    [1, 1],
    [-1, 6],
    [-2, x],
  ]);
  return { x, fingerprint: sha256(canonical(required)) };
}
function checkMlDsa65Key(
  keyBytes: Uint8Array,
  kid: Uint8Array,
): { pub: Uint8Array; fingerprint: Uint8Array } {
  ensure(keyBytes.length <= MAX_COSE_KEY_BYTES, "INTEGRITY_FAILED");
  const key = map(decodeBounded(keyBytes));
  ensure(
    !key.has(-2) &&
      key.get(1) === 7 &&
      key.get(3) === -49 &&
      (!key.has(2) ||
        (isBytes(key.get(2)) && equalBytes(key.get(2) as Uint8Array, kid))),
    "INTEGRITY_FAILED",
  );
  const ops = key.get(4);
  ensure(
    ops === undefined || (Array.isArray(ops) && ops.includes(2)),
    "FORBIDDEN",
  );
  const pub = key.get(-1);
  ensure(isBytes(pub) && pub.length === MLDSA65_PUBLIC_LEN, "INTEGRITY_FAILED");
  // RFC 9964 §6 AKP thumbprint: canonical CBOR { 1: 7, 3: -49, -1: pub }.
  const required = new Map<number, unknown>([
    [1, 7],
    [3, -49],
    [-1, pub],
  ]);
  return { pub, fingerprint: sha256(canonical(required)) };
}
function parseSignerSlot(
  slot: unknown,
  expectedAlg: number,
  expectedSigLen: number,
): { protectedBytes: Uint8Array; kid: Uint8Array; signature: Uint8Array } {
  ensure(Array.isArray(slot) && slot.length === 3, "INTEGRITY_FAILED");
  const [protectedBytes, unsigned, signature] = slot;
  ensure(
    isBytes(protectedBytes) && isBytes(signature),
    "INTEGRITY_FAILED",
  );
  const unprotected = map(unsigned);
  ensure(unprotected.size === 0, "UNSUPPORTED_PROTOCOL");
  const headers = map(decodeBounded(protectedBytes));
  ensure(
    [...headers.keys()].every((k) => k === 1 || k === 4),
    "UNSUPPORTED_PROTOCOL",
  );
  const alg = headers.get(1);
  const kid = headers.get(4);
  ensure(alg === expectedAlg, "UNSUPPORTED_PROTOCOL");
  ensure(
    isBytes(kid) &&
      kid.length > 0 &&
      kid.length <= 256 &&
      signature.length === expectedSigLen,
    "INTEGRITY_FAILED",
  );
  return { protectedBytes, kid, signature };
}
/** Crypto/profile validation only. URI, key and timestamp presence are not identity or TSA trust. */
export function verifyDocumentArtifact(
  artifact: Artifact,
  content?: Uint8Array,
) {
  const encoded = Uint8Array.from(artifact.cose_sign1),
    keyBytes = Uint8Array.from(artifact.cose_key);
  ensure(
    encoded.length <= 196608 && keyBytes.length <= MAX_COSE_KEY_BYTES,
    "INTEGRITY_FAILED",
  );
  if (encoded[0] === 0xd2) {
    ensure(artifact.pq_cose_key === undefined, "INTEGRITY_FAILED");
    const fields = decodeBounded(encoded.subarray(1));
    ensure(Array.isArray(fields) && fields.length === 4, "INTEGRITY_FAILED");
    const [protectedBytes, unsigned, payload, signature] = fields;
    ensure(
      isBytes(protectedBytes) && isBytes(payload) && isBytes(signature),
      "INTEGRITY_FAILED",
    );
    const headers = map(decodeBounded(protectedBytes)),
      unprotected = map(unsigned);
    const alg = headers.get(1),
      kid = headers.get(4);
    ensure(
      alg === -19 && isBytes(kid) && kid.length > 0 && kid.length <= 256,
      "UNSUPPORTED_PROTOCOL",
    );
    const statement = parseBody(headers, unprotected, payload, true);
    const { x, fingerprint } = checkEd25519Key(keyBytes, kid);
    ensure(signature.length === 64, "INTEGRITY_FAILED");
    const toBeSigned = canonical([
      "Signature1",
      protectedBytes,
      new Uint8Array(),
      payload,
    ]);
    ensure(
      ed25519.verify(signature, toBeSigned, x, { zip215: false }),
      "INTEGRITY_FAILED",
    );
    if (content !== undefined && statement.content.kind !== "app_action")
      ensure(
        statement.content.kind === "text"
          ? equalBytes(content, payload)
          : equalBytes(sha256(content), statement.content.sha256),
        "INTEGRITY_FAILED",
      );
    return {
      statement,
      toBeSigned,
      signature,
      keyFingerprint: fingerprint,
      pqToBeSigned: undefined as Uint8Array | undefined,
      pqSignature: undefined as Uint8Array | undefined,
      pqKeyFingerprint: undefined as Uint8Array | undefined,
      postQuantum: false,
      checks: {
        signature: "verified",
        content:
          statement.content.kind === "app_action"
            ? "not_checked"
            : statement.content.kind === "text" || content !== undefined
              ? "verified"
              : "not_provided",
        issuerBinding: "not_checked",
        authorization: "not_checked",
        timestamp: unprotected.has(270) ? "not_checked" : "not_provided",
        currentStatus: "not_checked",
      } as const,
    };
  }
  if (encoded[0] === 0xd8 && encoded[1] === 0x62) {
    ensure(artifact.pq_cose_key !== undefined, "INTEGRITY_FAILED");
    const pqKeyBytes = Uint8Array.from(artifact.pq_cose_key);
    const fields = decodeBounded(encoded.subarray(2));
    ensure(Array.isArray(fields) && fields.length === 4, "INTEGRITY_FAILED");
    const [protectedBytes, unsigned, payload, signatures] = fields;
    ensure(
      isBytes(protectedBytes) &&
        isBytes(payload) &&
        Array.isArray(signatures) &&
        signatures.length === 2,
      "INTEGRITY_FAILED",
    );
    const headers = map(decodeBounded(protectedBytes)),
      unprotected = map(unsigned);
    const statement = parseBody(headers, unprotected, payload, false);
    const classical = parseSignerSlot(signatures[0], -19, 64);
    const pq = parseSignerSlot(signatures[1], -49, MLDSA65_SIGNATURE_LEN);
    const edKey = checkEd25519Key(keyBytes, classical.kid);
    const pqKey = checkMlDsa65Key(pqKeyBytes, pq.kid);
    const toBeSigned = canonical([
      "Signature",
      protectedBytes,
      classical.protectedBytes,
      new Uint8Array(),
      payload,
    ]);
    const pqToBeSigned = canonical([
      "Signature",
      protectedBytes,
      pq.protectedBytes,
      new Uint8Array(),
      payload,
    ]);
    ensure(
      ed25519.verify(classical.signature, toBeSigned, edKey.x, {
        zip215: false,
      }) && ml_dsa65.verify(pq.signature, pqToBeSigned, pqKey.pub),
      "INTEGRITY_FAILED",
    );
    if (content !== undefined && statement.content.kind !== "app_action")
      ensure(
        statement.content.kind === "text"
          ? equalBytes(content, payload)
          : equalBytes(sha256(content), statement.content.sha256),
        "INTEGRITY_FAILED",
      );
    return {
      statement,
      toBeSigned,
      signature: classical.signature,
      keyFingerprint: edKey.fingerprint,
      pqToBeSigned: pqToBeSigned as Uint8Array | undefined,
      pqSignature: pq.signature as Uint8Array | undefined,
      pqKeyFingerprint: pqKey.fingerprint as Uint8Array | undefined,
      postQuantum: true,
      checks: {
        signature: "verified",
        content:
          statement.content.kind === "app_action"
            ? "not_checked"
            : statement.content.kind === "text" || content !== undefined
              ? "verified"
              : "not_provided",
        issuerBinding: "not_checked",
        authorization: "not_checked",
        timestamp: unprotected.has(270) ? "not_checked" : "not_provided",
        currentStatus: "not_checked",
      } as const,
    };
  }
  ensure(false, "INTEGRITY_FAILED");
  throw new Error("unreachable");
}

function assertUri(value: string) {
  ensure(
    typeof value === "string" &&
      value.length > 0 &&
      value.length <= 8192 &&
      /^[\x21-\x7e]+$/.test(value) &&
      !/%(?![0-9a-fA-F]{2})/.test(value) &&
      URL.canParse(value),
    "INVALID_INPUT",
  );
  // The signed URI must already be in the exact form a parser would print.
  const parsed = new URL(value);
  ensure(
    parsed.href === value && !parsed.username && !parsed.password,
    "INVALID_INPUT",
  );
}
