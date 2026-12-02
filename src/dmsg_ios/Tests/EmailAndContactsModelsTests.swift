import XCTest
@testable import dMsg

final class EmailAndContactsModelsTests: XCTestCase {
    private var decoder: JSONDecoder {
        let d = JSONDecoder()
        d.keyDecodingStrategy = .convertFromSnakeCase
        return d
    }

    func testEmailSummaryDecodesRealRustWireFormatWithOmittedSpoofWarnings() throws {
        let json = """
        {
          "email_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
          "folder": "inbox",
          "source": "dmsg_internal",
          "from": "@alice",
          "sender_account": "ac_alice_test",
          "to": ["ac_bob_test"],
          "subject": "Quarterly report",
          "snippet": "Post-quantum encrypted summary",
          "date_ms": 1760000000000,
          "stored_at": 1760000000500,
          "read": false,
          "starred": true,
          "has_attachments": true,
          "bytes": 4096,
          "security_tier": "dmsg_e2ee_pq",
          "pq_effective": true,
          "signature_verified": true,
          "post_quantum_signed": true,
          "legacy_body_unrecoverable": false
        }
        """
        let summary = try decoder.decode(EmailSummaryData.self, from: Data(json.utf8))
        XCTAssertEqual(summary.emailId, "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
        XCTAssertEqual(summary.bytes, 4096)
        XCTAssertTrue(summary.spoofWarnings.isEmpty)
        XCTAssertTrue(summary.postQuantumSigned)
        XCTAssertFalse(summary.read)
    }

    func testEmailDetailDecodesStructuredSpoofWarningsAndCcBcc() throws {
        let json = """
        {
          "summary": {
            "email_id": "fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210",
            "folder": "screener",
            "source": "smtp_inbound",
            "from": "PayPal Support <notice@xn--pple-43d.com>",
            "mail_from": "bounce@xn--pple-43d.com",
            "rcpt_to": "moss-9k4x@dmsg.net",
            "to": ["moss-9k4x@dmsg.net"],
            "subject": "Action required",
            "snippet": "Click here",
            "date_ms": 1760000100000,
            "stored_at": 1760000100200,
            "read": false,
            "starred": false,
            "has_attachments": false,
            "bytes": 2048,
            "security_tier": "external_tls",
            "pq_effective": false,
            "signature_verified": false,
            "post_quantum_signed": false,
            "dmarc_pass": false,
            "legacy_body_unrecoverable": false,
            "spoof_warnings": [
              {"kind": "punycode_domain", "domain": "xn--pple-43d.com"},
              {"kind": "dmarc_failed", "sender": "notice@xn--pple-43d.com"}
            ]
          },
          "cc": ["cc@example.com"],
          "bcc": [],
          "text": "Hello",
          "sanitized_html": null,
          "blocked_remote_images": 2,
          "attachments": [],
          "cloud_attachments": [],
          "message_id": "<msg-1@example.com>",
          "email_key_gen": 3
        }
        """
        let detail = try decoder.decode(EmailDetailData.self, from: Data(json.utf8))
        XCTAssertEqual(detail.summary.spoofWarnings.count, 2)
        XCTAssertEqual(detail.summary.spoofWarnings[0].kind, "punycode_domain")
        XCTAssertEqual(detail.summary.spoofWarnings[0].domain, "xn--pple-43d.com")
        XCTAssertEqual(detail.summary.spoofWarnings[1].kind, "dmarc_failed")
        XCTAssertEqual(detail.cc, ["cc@example.com"])
        XCTAssertEqual(detail.blockedRemoteImages, 2)
        XCTAssertEqual(detail.emailKeyGen, 3)
    }

    func testScreenerStatusDecodesTtlMsFromCoreWireFormat() throws {
        let json = """
        {
          "used_bytes": 1048576,
          "max_bytes": 26214400,
          "used_count": 3,
          "max_count": 50,
          "ttl_ms": 1209600000
        }
        """
        let status = try decoder.decode(ScreenerStatusData.self, from: Data(json.utf8))
        XCTAssertEqual(status.usedBytes, 1_048_576)
        XCTAssertEqual(status.maxCount, 50)
        XCTAssertEqual(status.ttlMs, 1_209_600_000)
        XCTAssertEqual(status.ttlDays, 14)
    }

    func testEmailSettingsAndContactsDecodeCleanly() throws {
        let settingsJson = """
        {
          "tier": "plus",
          "external_policy": "external_screener",
          "outbound_allowed": true,
          "alias_limit": 5,
          "alias_annual_cap": 15,
          "alias_annual_used": 2,
          "domain_limit": 2,
          "excess_aliases": 0,
          "excess_domains": 0,
          "aliases": [
            {"alias_norm": "moss-9k4x", "status": "active", "outbound_enabled": true, "created_at": 1, "updated_at": 2}
          ],
          "domains": [
            {"domain_norm": "example.org", "verify_token": "tok", "status": "active_full", "catch_all": true, "senders": ["me"], "outbound_enabled": true, "dkim_verified_at": 3, "checked_at": 4, "created_at": 1}
          ]
        }
        """
        let settings = try decoder.decode(EmailSettingsData.self, from: Data(settingsJson.utf8))
        XCTAssertEqual(settings.aliases.first?.aliasNorm, "moss-9k4x")
        XCTAssertEqual(settings.domains.first?.domainNorm, "example.org")

        let contactJson = """
        {
          "id": "00112233445566778899aabbccddeeff",
          "revision": "rev1",
          "state": "synced",
          "conflict": false,
          "deleted": false,
          "record": {
            "format": "dmsg-contact/1",
            "contact_id": "00112233445566778899aabbccddeeff",
            "nickname": "Alice",
            "display_name": "Alice Doe",
            "groups": ["Team"],
            "notes": null,
            "dmsg": {"account_id": "ac_alice", "pinned_handle": "alice", "known_reset_generation": 1, "inbox_allow": true, "verified_at": 100},
            "external_emails": [{"address": "alice@example.com", "trust_screener": true, "auto_load_images": false}],
            "fields": [],
            "blocked": false,
            "updated_at": 1760000000000
          }
        }
        """
        let entry = try decoder.decode(ContactEntryData.self, from: Data(contactJson.utf8))
        XCTAssertEqual(entry.record.effectiveName, "Alice")
        XCTAssertEqual(entry.record.dmsg?.pinnedHandle, "alice")
        XCTAssertEqual(entry.record.externalEmails.first?.address, "alice@example.com")
    }

    func testComposeAttachmentClassificationAndCloudPayloadEncoding() throws {
        let mib: UInt64 = 1024 * 1024
        let small = EmailComposeLibraryAttachment(file: "f1", version: "v1", name: "note.pdf", size: 5 * mib)
        let big = EmailComposeLibraryAttachment(file: "f2", version: "v1", name: "deck.bin", size: 26 * mib)
        let max = EmailComposeLibraryAttachment(file: "f3", version: "v1", name: "archive.zip", size: 100 * mib)
        let over = EmailComposeLibraryAttachment(file: "f4", version: "v1", name: "huge.iso", size: 100 * mib + 1)

        let plan = classifyEmailComposeAttachments([small, big, max], basePayloadBytes: 512, hasExternal: false)
        XCTAssertEqual(plan.modes, [.native, .cloud, .cloud])
        XCTAssertEqual(plan.cloudCount, 2)
        XCTAssertTrue(plan.oversized.isEmpty)

        let rejected = classifyEmailComposeAttachments([over], basePayloadBytes: 512, hasExternal: false)
        XCTAssertEqual(rejected.oversized.count, 1)

        let encoded = try encodeEmailCompose(
            EmailComposePayload(
                fromAddress: nil,
                to: ["@alice"],
                cc: [],
                bcc: [],
                subject: "Deck",
                text: "Attached",
                libraryAttachments: [EmailComposeLibraryAttachmentPayload(file: "f2", version: "v1")],
                cloudAttachmentExpiresInMs: 7 * 86_400_000,
                inReplyTo: nil,
                threadId: nil,
                confirmSafetyWarnings: false
            )
        )
        XCTAssertTrue(encoded.contains("\"library_attachments\""))
        XCTAssertTrue(encoded.contains("\"cloud_attachment_expires_in_ms\":604800000"))
    }
}
