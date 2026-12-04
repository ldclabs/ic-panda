# PQMail-AI/1: Structured Payloads and Delegated Agent Identity Extension (Draft v0.5)

> **Status**: Optional Extension Working Draft, extension identifier `urn:pqmail:ext:ai-v1`.
> **Core Specification**: [PQMail/1](pqmail-v1.md).
> **Schema**: [pqmail-ai-v1.cddl](pqmail-ai-v1.cddl) (loaded together with [pqmail-v1.cddl](pqmail-v1.cddl)).
> **Conventions**: Key words **MUST**, **MUST NOT**, **SHOULD**, and **MAY** are interpreted per BCP 14 (RFC 2119, RFC 8174).

---

## 1. Scope

This extension defines two capabilities for AI agents operating over PQMail/1: machine-readable structured payloads strictly isolated from human-readable message bodies, and cryptographic separation between human-authored mail and mail signed by a delegated agent or automated process.

Clients implementing only the core PQMail/1 specification remain safe by default:

- They ignore `structured_parts` (manifest extension key `65536`) and render the human message body normally;
- They reject messages signed by restricted agent keys (via the core `restricted_to_extension` and `crit` rules), ensuring an agent-signed message is never displayed as signed by the human account holder.

## 2. Structured Payloads (`structured_parts`)

- Machine-readable artifacts such as invoices, tickets, approvals, and receipts are carried in manifest extension key `65536` (`[+ structured-part]`). Each entry declares `schema_uri`, `content_type`, and `origin_class` (`1` = `author_signed`, `2` = `delegated_agent`, `3` = `tool_output`). The `data` field uses the same union as core `part` entries: an inline byte string or an `encrypted-blob-ref`.
- Agent hosts **MUST** treat `text_plain` and `text_html` as untrusted natural-language data and **MUST NOT** parse natural-language body text as executable tool directives. The optional `intent_hint` field is advisory for routing and UI presentation only and **MUST NOT** by itself grant any side-effecting capability.
- `origin_class` is a claim asserted by the message signer. Executing actions remains strictly governed by the receiving host's authorization policy; proving that an external tool or third party independently signed a payload requires verifying that party's own credential.
- Large structured parts and attachments each carry an independent `blob_key`. After user approval, a host can disclose a single part's `blob_key` or decrypted plaintext to an agent without exposing mailbox decryption keys, the message `MEK`, or any other attachment.

## 3. Delegated Identity

1. **Key Bundle**: Any signing key provisioned for an agent or automated sender **MUST** set both core key-entry field `4` (`restricted_to_extension`) = `"urn:pqmail:ext:ai-v1"` and extension field `65536` (`allowed_subject_kind`) = `2` (`delegated_agent`) or `3` (`automated`). Restricted keys **MUST NOT** self-sign a `PQMailKeyBundle` or act as a `rollover_chain` endorser. Verifiers **MUST** reject any signing key whose `restricted_to_extension` equals `"urn:pqmail:ext:ai-v1"` but omits field `65536`.
2. **Manifest Signature**: When signing with a restricted agent/automated key, the `COSE_Sign1` `protected` header **MUST** contain `-65538` (`subject_kind`), **MAY** contain `-65539` (`delegation_ref`, a 32-byte SHA-256 digest referencing an external delegation credential), and **MUST** list `-65538` in `crit` (e.g., `2: [15, 16, -65538]`).
3. **Verification**: Verifiers implementing this extension treat an absent `-65538` header as `1` (`human`) and treat an unrestricted signing key's `allowed_subject_kind` as `1` (`human`), and **MUST** require `subject_kind == allowed_subject_kind` (rejecting any mismatch). Consequently, a delegated agent key can neither claim `1` (`human`) nor omit `-65538`.

## 4. IANA Considerations

| Registry | Provisional Value(s) | Purpose |
| --- | --- | --- |
| COSE Header Parameters | `-65538` (`subject_kind`), `-65539` (`delegation_ref`) | Protected agent attribution and optional external delegation digest |
| PQMail Extension URIs | `urn:pqmail:ext:ai-v1` | Extension identifier for `PQMail-AI/1` |
