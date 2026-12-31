import XCTest
@preconcurrency import DMsgCore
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
        XCTAssertFalse(detail.contactImagesAllowed)
        XCTAssertEqual(detail.emailKeyGen, 3)
    }

    func testEmailSummaryDecodesMailGuardVerdictAndRespectsNotSpamOverride() throws {
        let phishJson = """
        {
          "email_id": "2222222222222222222222222222222222222222222222222222222222222222",
          "folder": "inbox",
          "source": "smtp_inbound",
          "from": "CFO <cfo@nordicfreight-billing.io>",
          "subject": "Urgent IBAN change",
          "snippet": "Wire transfer",
          "date_ms": 1760000100000,
          "read": false,
          "starred": false,
          "has_attachments": false,
          "bytes": 1024,
          "security_tier": "external_tls",
          "signature_verified": false,
          "post_quantum_signed": false,
          "dmarc_pass": true,
          "legacy_body_unrecoverable": false,
          "mail_guard": {
            "v": 1,
            "engine_rev": 1,
            "body_evaluated": true,
            "phishing": {
              "level": "high",
              "score": 60,
              "reasons": [{"code": "lookalike_correspondent_domain", "params": ["nordicfreight-billing.io", "nordicfreight.io"]}]
            },
            "spam": {"level": "none", "flagged": false, "probability_bps": 3000}
          }
        }
        """
        let phish = try decoder.decode(EmailSummaryData.self, from: Data(phishJson.utf8))
        XCTAssertTrue(phish.hasPhishingWarning)
        XCTAssertTrue(phish.hasSecurityWarning)
        XCTAssertFalse(phish.isSuspectedSpam)
        XCTAssertTrue(phish.canGuardFeedback)
        XCTAssertEqual(phish.mailGuard?.phishing?.score, 60)
        XCTAssertEqual(phish.mailGuard?.spam?.probabilityBps, 3000)
        XCTAssertEqual(phish.mailGuard?.phishing?.reasons.first?.code, "lookalike_correspondent_domain")
        XCTAssertEqual(phish.mailGuard?.phishing?.reasons.first?.params, ["nordicfreight-billing.io", "nordicfreight.io"])

        let overriddenJson = """
        {
          "email_id": "3333333333333333333333333333333333333333333333333333333333333333",
          "folder": "screener",
          "source": "smtp_inbound",
          "from": "alerts@partner.org",
          "mail_guard": {
            "phishing": {"level": "high", "score": 55, "reasons": [{"code": "link_text_mismatch", "params": ["partner.org", "evil.example"]}]},
            "spam": {"level": "high", "flagged": true, "probability_bps": 9600},
            "user_verdict": "not_spam"
          }
        }
        """
        let overridden = try decoder.decode(EmailSummaryData.self, from: Data(overriddenJson.utf8))
        XCTAssertFalse(overridden.hasPhishingWarning)
        XCTAssertFalse(overridden.hasSecurityWarning)
        XCTAssertFalse(overridden.isSuspectedSpam)

        let countsJson = """
        {"automation":{"send":false,"replay":true,"evict":true,"fold_suspected_spam":false},"inbox":1,"inbox_unread":0,"screener":2,"sent":0,"archive":0,"trash":0}
        """
        let counts = try decoder.decode(EmailCountsData.self, from: Data(countsJson.utf8))
        XCTAssertEqual(counts.automation?.shouldFoldSuspectedSpam, false)
        XCTAssertFalse(counts.shouldShowCategoryBar)

        let categorizedJson = """
        {
          "email_id": "6666666666666666666666666666666666666666666666666666666666666666",
          "folder": "inbox",
          "source": "smtp_inbound",
          "from": "Shop <receipts@shop.example>",
          "mail_from": "receipts@shop.example",
          "subject": "Order #123 shipped",
          "effective_category": "purchases",
          "raw_category": "purchases",
          "category_source": "sender_rule",
          "mail_guard": {
            "v": 1,
            "engine_rev": 9,
            "body_evaluated": true,
            "category": {"category": "purchases", "confidence_bps": 9400}
          }
        }
        """
        let categorized = try decoder.decode(EmailSummaryData.self, from: Data(categorizedJson.utf8))
        XCTAssertEqual(categorized.effectiveCategory, .purchases)
        XCTAssertEqual(categorized.rawCategory, .purchases)
        XCTAssertEqual(categorized.categorySource, "sender_rule")
        XCTAssertEqual(categorized.resolvedCategory, .purchases)
        XCTAssertEqual(categorized.mailGuard?.category?.confidenceBps, 9400)
        XCTAssertTrue(categorized.canCategorize)
        XCTAssertEqual(categorized.categorySenderKey, "receipts@shop.example")

        let countsWithCatsJson = """
        {
          "inbox": 3,
          "inbox_unread": 2,
          "screener": 0,
          "sent": 0,
          "archive": 0,
          "trash": 0,
          "categories_enabled": true,
          "enabled_categories": ["primary", "updates", "purchases"],
          "category_rules_count": 1,
          "inbox_categories": {
            "primary": {"total": 2, "unread": 1},
            "purchases": {"total": 1, "unread": 1}
          }
        }
        """
        let countsWithCats = try decoder.decode(EmailCountsData.self, from: Data(countsWithCatsJson.utf8))
        XCTAssertTrue(countsWithCats.shouldShowCategoryBar)
        XCTAssertEqual(countsWithCats.activeCategories, [.primary, .updates, .purchases])
        XCTAssertEqual(countsWithCats.unreadCount(for: .purchases), 1)
        XCTAssertEqual(countsWithCats.unreadCount(for: .updates), 0)

        let catConfigJson = """
        {
          "enabled": true,
          "enabled_categories": ["primary", "updates", "forums"],
          "rules": [{"sender": "news@list.example", "category": "forums", "updated_at": 1760000000000}]
        }
        """
        let catConfig = try decoder.decode(EmailCategoryConfigData.self, from: Data(catConfigJson.utf8))
        XCTAssertTrue(catConfig.enabled)
        XCTAssertEqual(catConfig.enabledCategories, [.primary, .updates, .forums])
        XCTAssertEqual(catConfig.rules.first?.sender, "news@list.example")
        XCTAssertEqual(catConfig.rules.first?.category, .forums)

        let guardConfigJson = """
        {"fold_suspected_spam": false, "learned_spam": 5, "learned_ham": 9, "learned_features": 42, "reset_epoch": 2}
        """
        let guardConfig = try decoder.decode(EmailGuardConfigData.self, from: Data(guardConfigJson.utf8))
        XCTAssertFalse(guardConfig.foldSuspectedSpam)
        XCTAssertEqual(guardConfig.learnedSpam, 5)
        XCTAssertEqual(guardConfig.learnedHam, 9)
        XCTAssertEqual(guardConfig.resetEpoch, 2)

        let spamJson = """
        {
          "email_id": "4444444444444444444444444444444444444444444444444444444444444444",
          "folder": "screener",
          "source": "smtp_inbound",
          "from": "promo@spammer.biz",
          "mail_guard": {
            "phishing": {"level": "none", "score": 0, "reasons": []},
            "spam": {"level": "high", "flagged": true, "probability_bps": 9500}
          }
        }
        """
        let spam = try decoder.decode(EmailSummaryData.self, from: Data(spamJson.utf8))
        XCTAssertTrue(spam.isSuspectedSpam)
        let spam2 = try decoder.decode(
            EmailSummaryData.self,
            from: Data(spamJson.replacingOccurrences(of: spam.emailId, with: String(repeating: "5", count: 64)).utf8)
        )
        func shown(
            _ items: [EmailSummaryData], expanded: Bool, selected: String? = nil, chosen: Set<String> = []
        ) -> [String] {
            EmailSummaryData.partitionSuspectedSpam(
                items, foldActive: true, expanded: expanded, selectedRoute: selected.map { "email:\($0)" }, chosenIds: chosen
            ).displayed.map(\.emailId)
        }
        // Collapsed, only the open message and the chosen rows stay in view.
        let mixed = [phish, spam, overridden]
        XCTAssertEqual(shown(mixed, expanded: false), [phish.emailId, overridden.emailId])
        XCTAssertEqual(shown(mixed, expanded: false, selected: spam.emailId), mixed.map(\.emailId))
        XCTAssertEqual(shown(mixed, expanded: false, chosen: [spam.id]), mixed.map(\.emailId))
        // Once open, and in a folder of nothing but suspected spam, no row moves.
        let open = [phish.emailId, overridden.emailId, spam.emailId]
        XCTAssertEqual(shown(mixed, expanded: true), open)
        XCTAssertEqual(shown(mixed, expanded: true, selected: spam.emailId, chosen: [spam.id]), open)
        XCTAssertEqual(shown([spam, spam2], expanded: false, selected: spam2.emailId), [spam.emailId, spam2.emailId])
    }

    @MainActor func testReadAheadSharesOneReadAndKeepsOnlyTheNeighbors() async throws {
        func summary(_ id: String, bytes: UInt64 = 1) throws -> EmailSummaryData {
            try decoder.decode(EmailSummaryData.self, from: Data(#"{"email_id":"\#(id)","bytes":\#(bytes)}"#.utf8))
        }
        let decoder = decoder, ahead = MailReadAhead()
        var asked: [String] = [], offline = true
        func prepare(_ neighbors: [EmailSummaryData]) {
            ahead.prepare(neighbors) { id in
                asked.append(id)
                try await Task.sleep(for: .milliseconds(20))
                if id == "c", offline { throw MobileError.Failure(code: "UNAVAILABLE") }
                return try decoder.decode(EmailDetailData.self, from: Data(#"{"summary":{"email_id":"\#(id)"}}"#.utf8))
            }
        }
        let (a, c) = (try summary("a"), try summary("c")), large = try summary("large", bytes: MailReadAhead.limit + 1)
        prepare([c, a, large])
        prepare([c, a, large])
        XCTAssertNil(ahead.message("a"))
        let first = await ahead.arriving("a")
        XCTAssertEqual(first?.summary.id, "a")
        XCTAssertEqual(ahead.message("a"), first)
        let failed = await ahead.arriving("c")
        XCTAssertNil(failed)
        XCTAssertEqual(asked.sorted(), ["a", "c"])

        offline = false
        prepare([c])
        let retried = await ahead.arriving("c")
        XCTAssertEqual(retried?.summary.id, "c")
        XCTAssertNil(ahead.message("a"))
        prepare([])
        XCTAssertNil(ahead.message("c"))

        // Leaving before the queued task starts must not initiate another download.
        prepare([a])
        ahead.clear()
        await Task.yield()
        XCTAssertEqual(asked.sorted(), ["a", "c", "c"])
        XCTAssertNil(ahead.message("a"))
    }

    func testReaderKeepsPlainAlternativeWhenSanitizationLeavesOnlySpacers() throws {
        let empty = #"{"summary":{"email_id":"i"},"text":"Plain body","sanitized_html":"<div>&nbsp;<span></span></div>"}"#
        let detail = try decoder.decode(EmailDetailData.self, from: Data(empty.utf8))
        XCTAssertNil(detail.sanitizedHtml)
        XCTAssertEqual(detail.text, "Plain body")
        let image = #"{"summary":{"email_id":"i"},"contact_images_allowed":true,"sanitized_html":"<img src=\"https://images.example.test/invite\">"}"#
        let permitted = try decoder.decode(EmailDetailData.self, from: Data(image.utf8))
        XCTAssertTrue(permitted.contactImagesAllowed)
        XCTAssertNotNil(permitted.sanitizedHtml)
    }

    func testStandaloneLayoutLinksBecomeActionsWithoutAffectingProseOrLinkedImages() {
        let html = """
        <table role="presentation">
          <tr><td><table><tr><td><a href="https://meet.example.test/weekly">Join</a></td></tr></table></td></tr>
          <tr><td>Click <a href="https://docs.example.test">here</a> for details.</td></tr>
          <tr><td><a href="https://studio.example.test"><img src="https://studio.example.test/banner.png"></a></td></tr>
          <tr><td><a href="https://rsvp.example.test/yes">Yes</a></td><td><a href="https://rsvp.example.test/no">No</a></td></tr>
        </table>
        """
        let marked = markMailActions(html)
        XCTAssertTrue(marked.contains(#"<a class="dmsg-action" href="https://meet.example.test/weekly">Join</a>"#))
        XCTAssertTrue(marked.contains(#"<a class="dmsg-action" href="https://rsvp.example.test/yes">Yes</a>"#))
        XCTAssertTrue(marked.contains(#"<a class="dmsg-action" href="https://rsvp.example.test/no">No</a>"#))
        XCTAssertTrue(marked.contains(#"Click <a href="https://docs.example.test">here</a> for details."#))
        XCTAssertTrue(marked.contains(#"<a href="https://studio.example.test"><img src="https://studio.example.test/banner.png"></a>"#))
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
          "domain_member_limit": 5,
          "domain_prefix_limit": 20,
          "excess_aliases": 0,
          "excess_domains": 0,
          "aliases": [
            {"alias_norm": "moss-9k4x", "status": "active", "outbound_enabled": true, "created_at": 1, "updated_at": 2}
          ],
          "domains": [
            {"domain_norm": "example.org", "verify_token": "tok", "status": "active_full", "reputation_suspended": false, "catch_all": true, "senders": ["me"], "members": [{"local_part": "me", "member_account": "ac_owner", "status": "active"}, {"local_part": "alice", "member_account": "ac_alice", "status": "pending_accept"}], "manifest_version": 2, "outbound_enabled": true, "dkim_verified_at": 3, "checked_at": 4, "created_at": 1}
          ],
          "domain_bindings": [
            {"domain_norm": "acme.org", "owner_account": "ac_owner", "domain_status": "active_full", "reputation_suspended": false, "outbound_enabled": true, "prefixes": [{"local_part": "bob", "status": "active"}]}
          ]
        }
        """
        let settings = try decoder.decode(EmailSettingsData.self, from: Data(settingsJson.utf8))
        XCTAssertEqual(settings.aliases.first?.aliasNorm, "moss-9k4x")
        XCTAssertEqual(settings.domains.first?.domainNorm, "example.org")
        XCTAssertEqual(settings.domainMemberLimit, 5)
        XCTAssertEqual(settings.domainPrefixLimit, 20)
        XCTAssertEqual(settings.domains.first?.members?.count, 2)
        XCTAssertEqual(settings.domainBindings?.first?.domainNorm, "acme.org")
        XCTAssertEqual(settings.domainBindings?.first?.prefixes.first?.localPart, "bob")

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
        XCTAssertEqual(entry.record.dmsg?.mailRecipient, "@alice")
        XCTAssertEqual(EmailComposition(initialTo: "@Alice", contactAccountId: "ac_alice").id,
                       EmailComposition(initialTo: "ac_alice").id)
        XCTAssertEqual(entry.record.mailTargets(projection: nil), [
            ContactMailTarget(address: "@alice", accountId: "ac_alice"),
            ContactMailTarget(address: "alice@example.com", accountId: nil)
        ])
        XCTAssertEqual(ContactDmsgLink(accountId: "ac_alice", pinnedHandle: " @alice ", inboxAllow: true).mailRecipient, "@alice")
        XCTAssertEqual(ContactDmsgLink(accountId: "ac_alice", pinnedHandle: "icpandadao", displayHandle: "ICPandaDAO", inboxAllow: true).mailRecipient, "@ICPandaDAO")
        XCTAssertEqual(ContactDmsgLink(accountId: "ac_alice", pinnedHandle: "icpandadao", displayHandle: "OtherDAO", inboxAllow: true).mailRecipient, "@icpandadao")
        XCTAssertEqual(ContactDmsgLink(accountId: "ac_alice", pinnedHandle: " @ ", inboxAllow: true).mailRecipient, "ac_alice")
        XCTAssertEqual(ContactDmsgLink(accountId: "ac_alice", pinnedHandle: nil, inboxAllow: true).mailRecipient, "ac_alice")
        let blockedProjection = ContactProjectionData(
            appliedContactUpdatedAt: 1,
            lastOpId: nil,
            allowAccounts: [],
            blockedAccounts: [:],
            effectiveBlockedAccounts: ["ac_alice"],
            blockedExternal: [],
            allowedExternal: [],
            standaloneBlockedExternal: [],
            standaloneBlockedAccounts: []
        )
        XCTAssertEqual(entry.record.mailTargets(projection: blockedProjection), [
            ContactMailTarget(address: "alice@example.com", accountId: nil)
        ])
        XCTAssertEqual(EmailDraft.appendRecipient("", picked: "@alice", replacing: "ac_alice"), "@alice")
        XCTAssertEqual(EmailDraft.appendRecipient("ac_alice, bob@example.com", picked: "@alice", replacing: "ac_alice"), "@alice, bob@example.com")
        XCTAssertEqual(EmailDraft.appendRecipient("@ALICE, ac_alice", picked: "@alice", replacing: "ac_alice"), "@alice")
        XCTAssertEqual(EmailDraft.appendRecipient("ac_alice", picked: "ac_alice", replacing: "ac_alice"), "ac_alice")
        XCTAssertEqual(
            EmailDraft.preferredRecipients("AC_ALICE, bob@example.com", handles: ["ac_alice": "@alice"]),
            "@alice, bob@example.com"
        )
        XCTAssertEqual(entry.record.externalEmails.first?.address, "alice@example.com")
    }

    @MainActor
    func testEmailSendFailureUsesLocalizedMessagesWithoutRawCodes() {
        for code in [
            "FORBIDDEN",
            "REKEY_REQUIRED",
            "POLICY_STALE",
            "EMAIL_RECIPIENT_KEY_MISSING",
            "EMAIL_OUTBOUND_PLAN_REQUIRED",
            "EMAIL_SENDER_REQUIRED",
            "EMAIL_RECIPIENT_INVALID",
            "EMAIL_RECIPIENT_NOT_FOUND",
            "INVALID_INPUT",
            "EMAIL_TOO_LARGE",
            "EMAIL_OUTBOUND_REFUSED",
        ] {
            let text = emailSendFailure(MobileError.Failure(code: code))
            XCTAssertFalse(text.contains(code), text)
        }
    }

    func testValidEmailRecipientMatchesCoreAddressRules() {
        for valid in [
            "@ada",
            "@studio_1",
            "040g2081040g2081040g",
            "040G2081040G2081040G",
            "ada@dmsg.net",
            "ada+work@dmsg.net",
            "040g2081040g2081040g@dmsg.net",
            "studio-7c+work@dmsg.net",
            "ada+studio@design.example",
        ] {
            XCTAssertTrue(validEmailRecipient(valid), valid)
        }
        for invalid in [
            "",
            "alice",
            "hello world",
            "@",
            "@_bad",
            "@bad-handle",
            "@12345678901234567890",
            "bad!@dmsg.net",
            "not@@example.test",
            "ada@localhost",
        ] {
            XCTAssertFalse(validEmailRecipient(invalid), invalid)
        }
    }

    @MainActor
    func testTheEarliestDueTimeWinsAndRunsOnce() async throws {
        let timer = DueTimer()
        var runs: [String] = []
        timer.wait(until: nil) { runs.append("nothing is due") }
        timer.wait(until: NotificationTime.now + 60_000) { runs.append("replaced by an earlier time") }
        // A time already past waits a moment, so it cannot turn into a busy loop.
        timer.wait(until: 0) { runs.append("due") }
        timer.wait(until: 1) { runs.append("an earlier time already waits") }
        XCTAssertEqual(runs, [])
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(runs, ["due"])
        timer.wait(until: 0) { runs.append("again") }
        try await Task.sleep(for: .milliseconds(700))
        XCTAssertEqual(runs, ["due", "again"])
        timer.wait(until: 0) { runs.append("canceled") }
        timer.cancel()
        try await Task.sleep(for: .milliseconds(400))
        XCTAssertEqual(runs, ["due", "again"])
    }

    func testPendingWorkCarriesOnlyTheActionsTheEngineOffers() throws {
        let rows = try decoder.decode([PendingItem].self, from: Data("""
        [{"kind":"mail","id":"job","subject":"Notes","state":"outcome_unknown","error":"EXECUTION_UNKNOWN","attention":true,
          "can_settle":true,"can_dismiss":true,"can_cancel":false},
         {"kind":"contacts","id":"contacts","subject":"","count":2,"state":"retry_wait","error":"NETWORK_UNAVAILABLE","attention":false}]
        """.utf8))
        XCTAssertEqual(rows.map(\.kind), [.mail, .contacts])
        XCTAssertEqual(rows[0].canSettle, true)
        XCTAssertEqual(rows[0].canCancel, false)
        XCTAssertNil(rows[0].canEdit)
        XCTAssertFalse(rows[1].attention)
    }

    @MainActor
    func testReturnedMailPreservesTheReplyAndPinnedFileWithoutConsent() throws {
        let json = """
        {"to":"040g2081040g2001040g","subject":"","text":"**Review**","body_format":"markdown",
         "in_reply_to":"original","thread_id":"thread","confirm_safety_warnings":true,
         "attachments":[{"file":"photo","version":"v1","name":"image.jpg","size":42}]}
        """
        let row = try decoder.decode(MailEditorStore.QueuedDraft.self, from: Data(json.utf8))
        let entry = MailEditorStore.ReturnedDraft(row)
        XCTAssertEqual(entry.key, "reply:original")
        XCTAssertEqual(entry.active.threadId, "thread")
        XCTAssertEqual(entry.value.toText, row.to)
        XCTAssertEqual(entry.value.bodyText, "**Review**")
        XCTAssertEqual(entry.value.bodyFormat, "markdown")
        XCTAssertEqual(entry.value.attachments.first?.version, "v1")
        XCTAssertFalse(entry.value.uncertain)
        let stored = String(decoding: try JSONEncoder().encode(entry), as: UTF8.self)
        XCTAssertFalse(stored.contains("confirm_safety_warnings"))
    }

    func testReplyAndTransportKeepTheOriginalIdentityAcrossFolders() throws {
        let sent = try decoder.decode(EmailSummaryData.self, from: Data(#"{"email_id":"m","source":"sent","folder":"archive","from":"studio-7c@dmsg.net","to":["a@studio.example","b@studio.example"]}"#.utf8))
        XCTAssertTrue(sent.outgoing)
        XCTAssertEqual(sent.replyFrom, "studio-7c@dmsg.net")
        let incoming = try decoder.decode(EmailSummaryData.self, from: Data(#"{"email_id":"m","from":"Display name","mail_from":"mail@studio.example","rcpt_to":"studio-7c+review@dmsg.net"}"#.utf8))
        let author = try decoder.decode(EmailSummaryData.self, from: Data(#"{"email_id":"m","from":"Ada <ada@studio.example>","mail_from":"bounce@delivery.example"}"#.utf8))
        XCTAssertEqual(author.authorDisplayName, "Ada")
        let detail = try decoder.decode(EmailDetailData.self, from: Data(#"{"summary":{"email_id":"m","from":"Ada <ada@studio.example>"},"reply_to":["desk@studio.example"]}"#.utf8))
        XCTAssertEqual(detail.replyTo, ["desk@studio.example"])
        let returned = try decoder.decode(EmailSummaryData.self, from: Data(#"{"email_id":"m","source":"sent","bounced":["b@studio.example"]}"#.utf8))
        XCTAssertEqual(returned.bounced, ["b@studio.example"])
        XCTAssertEqual(EmailDraft.replyIdentity(incoming.replyFrom), "studio-7c@dmsg.net")
        var draft = EmailDraft()
        XCTAssertFalse(draft.external("@ada"))
        XCTAssertFalse(draft.external("ada+work@dmsg.net"))
        XCTAssertTrue(draft.external("studio-7c+work@dmsg.net"))
        XCTAssertTrue(draft.external("ada@studio.example"))
        draft.fromAddress = "studio-7c@dmsg.net"
        XCTAssertTrue(draft.external("ada@dmsg.net"))
        XCTAssertFalse(draft.external("@ada"))
        XCTAssertEqual(EmailDraft.addresses("@ada； alice@example.com，bob@example.com"), ["@ada", "alice@example.com", "bob@example.com"])
    }

    func testOnlyCompleteAddressesAndVerifiedAttachmentsCanBeUsed() throws {
        XCTAssertTrue(validContactEmail("ada+studio@design.example"))
        for value in ["@ada", "ada@", "ada@localhost", "bad space@example.com", "a@-invalid.example"] {
            XCTAssertFalse(validContactEmail(value), value)
        }
        let hex = "185f8db32271fe25f561a6fc938b2e264306ec304eda518007d1764826381969"
        let bytes = Data("Hello".utf8)
        func attachment(_ size: UInt64, _ digest: String) -> EmailAttachmentData {
            EmailAttachmentData(filename: "notes.txt", contentType: "text/plain", size: size, sha256: digest)
        }
        XCTAssertEqual(try attachment(5, hex).verifiedDocument(bytes: bytes).data, bytes)
        XCTAssertThrowsError(try attachment(4, hex).verifiedDocument(bytes: bytes))
        XCTAssertThrowsError(try attachment(5, "wrong").verifiedDocument(bytes: bytes))
        XCTAssertNil(emailWebURL("file:///private/example"))
        XCTAssertNil(emailWebURL("https://visible.example@other.example/"))
        XCTAssertNotNil(emailWebURL("https://studio.example/s/fixture#key"))
    }

    func testOnlyAttachmentsHeldOnThisDeviceCanBeSaved() throws {
        func detail(_ availability: String) throws -> EmailDetailData {
            try decoder.decode(EmailDetailData.self, from: Data(#"""
            {"summary":{"email_id":"m","from":"Ada <ada@studio.example>"},"attachments":[
              {"filename":"notes.txt","content_type":"text/plain","size":5,"sha256":"aa"},
              {"filename":"scan.bin","content_type":"application/octet-stream","size":9,"sha256":""}]\#(availability)}
            """#.utf8))
        }
        let mixed = try detail(#","attachment_available":[true,false]"#)
        XCTAssertTrue(mixed.canSaveAttachment(at: 0))
        XCTAssertFalse(mixed.canSaveAttachment(at: 1))
        XCTAssertFalse(mixed.canSaveAttachment(at: -1))
        XCTAssertFalse(try detail(#","attachment_available":[true,true,true]"#).canSaveAttachment(at: 2))
        XCTAssertFalse(try detail("").canSaveAttachment(at: 0))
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

        let scanned = EmailComposeLibraryAttachment(file: "f5", version: "v1", name: "scan.pdf", size: 96 * 1024)
        XCTAssertEqual(classifyEmailComposeAttachments([scanned], basePayloadBytes: 512, hasExternal: true).modes, [.cloud])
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
                confirmSafetyWarnings: false,
                deliveryPlanId: "preview-token"
            )
        )
        XCTAssertTrue(encoded.contains("\"delivery_plan_id\":\"preview-token\""))
        XCTAssertTrue(encoded.contains("\"library_attachments\""))
        XCTAssertTrue(encoded.contains("\"cloud_attachment_expires_in_ms\":604800000"))
    }

    func testPqmailTiersSpoofWarningsBccAndAiStructuredPartsDecodeCleanly() throws {
        let json = """
        {
          "summary": {
            "email_id": "1111222233334444555566667777888811112222333344445555666677778888",
            "folder": "inbox",
            "source": "smtp_inbound",
            "from": "alice@example.org",
            "to": ["bob@dmsg.net"],
            "subject": "PQMail/1 Invoice",
            "snippet": "Verified",
            "date_ms": 1760000200000,
            "stored_at": 1760000200500,
            "read": false,
            "starred": false,
            "has_attachments": false,
            "bytes": 1024,
            "security_tier": "pqmail_e2ee_verified",
            "pq_effective": true,
            "signature_verified": true,
            "post_quantum_signed": true,
            "wire_format": "pqmail/1",
            "is_bcc_copy": true,
            "spoof_warnings": [
              {"kind": "outer_from_mismatch", "outer_from": "spoof@evil.example", "signed_from": "alice@example.org"},
              {"kind": "resealed_forward_detected", "recipient": "bob@dmsg.net"}
            ]
          },
          "cc": ["carol@dmsg.net"],
          "bcc": [],
          "text": "Human message body",
          "blocked_remote_images": 0,
          "attachments": [],
          "cloud_attachments": [],
          "ai_attribution": {
            "subject_kind": "delegated_agent",
            "delegation_ref_hex": "0123456789abcdef0123456789abcdef"
          },
          "structured_parts": [
            {
              "schema_uri": "https://schema.example/invoice/v1",
              "content_type": "application/json",
              "origin_class": "delegated_agent",
              "intent_hint": "invoice.summary",
              "data_b64": "eyJ0b3RhbCI6NDJ9",
              "size": 12
            }
          ],
          "pqmail_sender_pinned": true
        }
        """
        let detail = try decoder.decode(EmailDetailData.self, from: Data(json.utf8))
        XCTAssertEqual(detail.summary.securityTier, "pqmail_e2ee_verified")
        XCTAssertEqual(detail.summary.wireFormat, "pqmail/1")
        XCTAssertTrue(detail.summary.isBccCopy)
        XCTAssertTrue(detail.pqmailSenderPinned)
        XCTAssertEqual(detail.summary.spoofWarnings.count, 2)
        XCTAssertEqual(detail.summary.spoofWarnings[0].outerFrom, "spoof@evil.example")
        XCTAssertEqual(detail.summary.spoofWarnings[0].signedFrom, "alice@example.org")
        XCTAssertEqual(detail.summary.spoofWarnings[1].recipient, "bob@dmsg.net")
        XCTAssertEqual(detail.aiAttribution?.subjectKind, "delegated_agent")
        XCTAssertEqual(detail.structuredParts.count, 1)
        XCTAssertEqual(detail.structuredParts[0].previewText, "{\"total\":42}")
        XCTAssertEqual(EmailSecurityDescriptor.forTier("pqmail_e2ee_verified").systemImage, "checkmark.shield.fill")
        XCTAssertEqual(EmailSecurityDescriptor.forTier("pqmail_e2ee_tofu").systemImage, "key.shield")
    }

    func testEmailCapabilitiesAndBatchReportDecodeCleanly() throws {
        let regularJSON = """
        {"email_id":"1111111111111111111111111111111111111111111111111111111111111111","folder":"inbox","source":"dmsg_internal","read":false}
        """
        let legacyReceivedJSON = """
        {"email_id":"legacy:aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","folder":"inbox","source":"legacy_letter","security_tier":"legacy_letter","read":false}
        """
        let legacySentJSON = """
        {"email_id":"legacy-sent:bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb","folder":"sent","source":"legacy_letter","security_tier":"legacy_letter","read":true}
        """
        let screenerJSON = """
        {"email_id":"2222222222222222222222222222222222222222222222222222222222222222","folder":"screener","source":"smtp_inbound","read":false}
        """
        let regular = try decoder.decode(EmailSummaryData.self, from: Data(regularJSON.utf8))
        let legacyReceived = try decoder.decode(EmailSummaryData.self, from: Data(legacyReceivedJSON.utf8))
        let legacySent = try decoder.decode(EmailSummaryData.self, from: Data(legacySentJSON.utf8))
        let screener = try decoder.decode(EmailSummaryData.self, from: Data(screenerJSON.utf8))

        XCTAssertTrue(regular.canMarkRead && regular.canArchive && regular.canTrash && regular.canStar && regular.selectable)
        XCTAssertTrue(legacyReceived.canMarkRead && legacyReceived.canArchive && legacyReceived.selectable)
        XCTAssertFalse(legacyReceived.canTrash)
        XCTAssertFalse(legacyReceived.canStar)
        XCTAssertFalse(legacySent.canMarkRead || legacySent.canArchive || legacySent.canTrash || legacySent.canStar || legacySent.selectable)
        XCTAssertFalse(screener.canMarkRead || screener.canArchive || screener.canTrash || screener.canStar)
        XCTAssertTrue(screener.selectable)

        let reportJSON = """
        {
          "requested": 3,
          "succeeded": ["e1"],
          "skipped": [{"email_id": "legacy:aa", "reason": "unsupported_action"}],
          "failed": [{"email_id": "e2", "code": "UNAVAILABLE", "message": "temporary"}]
        }
        """
        let report = try decoder.decode(EmailBatchReportData.self, from: Data(reportJSON.utf8))
        XCTAssertEqual(report.requested, 3)
        XCTAssertEqual(report.succeeded, ["e1"])
        XCTAssertEqual(report.skipped, [EmailBatchSkipData(emailId: "legacy:aa", reason: "unsupported_action")])
        XCTAssertEqual(report.failed, [EmailBatchFailureData(emailId: "e2", code: "UNAVAILABLE", message: "temporary")])
    }

    func testMarkdownFormattingDraftCompatibilityAndPayloadEncoding() throws {
        let bold = applyEmailMarkdown("hello world", startUTF16: 6, endUTF16: 11, action: .bold)
        XCTAssertEqual(bold.text, "hello **world**")
        XCTAssertEqual(bold.startUTF16, 8)
        XCTAssertEqual(bold.endUTF16, 13)

        let both = applyEmailMarkdown(bold.text, startUTF16: bold.startUTF16, endUTF16: bold.endUTF16, action: .italic)
        XCTAssertEqual(both.text, "hello ***world***")
        XCTAssertEqual(applyEmailMarkdown(both.text, startUTF16: both.startUTF16, endUTF16: both.endUTF16, action: .italic).text, "hello **world**")
        XCTAssertEqual(applyEmailMarkdown("***word**", startUTF16: 3, endUTF16: 7, action: .italic).text, "****word***")
        XCTAssertEqual(applyEmailMarkdown("****word****", startUTF16: 4, endUTF16: 8, action: .italic).text, "*****word*****")
        let unbold = applyEmailMarkdown(bold.text, startUTF16: bold.startUTF16, endUTF16: bold.endUTF16, action: .bold)
        XCTAssertEqual(unbold.text, "hello world")

        let unicode = applyEmailMarkdown("🙂hi!", startUTF16: 2, endUTF16: 4, action: .italic)
        XCTAssertEqual(unicode.text, "🙂*hi*!")
        XCTAssertEqual(applyEmailMarkdown("one\ntwo", startUTF16: 0, endUTF16: 4, action: .quote).text, "> one\ntwo")
        let caret = applyEmailMarkdown("one", startUTF16: 1, endUTF16: 1, action: .quote)
        XCTAssertEqual(caret.startUTF16, 3)
        XCTAssertEqual(caret.endUTF16, 3)

        let list = applyEmailMarkdown("one\ntwo", startUTF16: 0, endUTF16: 7, action: .numberedList)
        XCTAssertEqual(list.text, "1. one\n2. two")
        XCTAssertEqual(applyEmailMarkdown(list.text, startUTF16: 0, endUTF16: list.text.utf16.count, action: .numberedList).text, "one\ntwo")

        let link = applyEmailMarkdown("docs", startUTF16: 0, endUTF16: 4, action: .link)
        XCTAssertEqual(link.text, "[docs](https://)")

        // Older checkpoints without bodyFormat still decode cleanly as plain text.
        let legacyDraftJSON = """
        {"fromAddress":"","toText":"@alice","ccText":"","bccText":"","subject":"Hi","bodyText":"Hello","attachments":[],"cloudExpiryDays":7,"uncertain":false}
        """
        let decodedDraft = try JSONDecoder().decode(EmailDraft.self, from: Data(legacyDraftJSON.utf8))
        XCTAssertEqual(decodedDraft.bodyFormat, "plain")
        let incomplete = legacyDraftJSON.replacingOccurrences(of: ",\"uncertain\":false", with: "")
        XCTAssertThrowsError(try JSONDecoder().decode(EmailDraft.self, from: Data(incomplete.utf8)))

        let encoded = try encodeEmailCompose(
            EmailComposePayload(
                fromAddress: nil,
                to: ["@alice"],
                cc: [],
                bcc: [],
                subject: "Update",
                text: "**Ready**",
                bodyFormat: "markdown",
                libraryAttachments: [],
                cloudAttachmentExpiresInMs: nil,
                inReplyTo: nil,
                threadId: nil,
                confirmSafetyWarnings: false
            )
        )
        XCTAssertTrue(encoded.contains("\"body_format\":\"markdown\""))

        let html = try renderEmailMarkdown(markdown: "## Summary\n\nShip **v2.2**.\n\n<script>alert(1)</script>")
        XCTAssertTrue(html.contains("<h2>Summary</h2>"))
        XCTAssertTrue(html.contains("<strong>v2.2</strong>"))
        XCTAssertFalse(html.contains("<script>"))
    }

    @MainActor
    func testReturnedDraftPreservesCcBccAndFromAddress() throws {
        let row = try decoder.decode(
            MailEditorStore.QueuedDraft.self,
            from: Data(#"{"to":"a@example.test","cc":"b@example.test","bcc":"c@example.test","from_address":"studio-7c+tag@dmsg.net","subject":"Hi","text":"Body","body_format":"markdown","attachments":[]}"#.utf8)
        )
        let returned = MailEditorStore.ReturnedDraft(row)
        XCTAssertEqual(returned.active.initialTo, "a@example.test")
        XCTAssertEqual(returned.active.initialCc, "b@example.test")
        XCTAssertEqual(returned.active.initialFrom, "studio-7c+tag@dmsg.net")
        XCTAssertEqual(returned.value.fromAddress, "studio-7c@dmsg.net")
        XCTAssertEqual(returned.value.ccText, "b@example.test")
        XCTAssertEqual(returned.value.bccText, "c@example.test")
        XCTAssertEqual(returned.value.bodyFormat, "markdown")
    }
}
