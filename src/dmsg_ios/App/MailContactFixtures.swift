import Foundation
@preconcurrency import DMsgCore

extension SessionModel {
    var mailContactsEngine: MobileEngine? {
        #if DEBUG
        if uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-mail-contacts") {
            return MailContactFixtures.shared
        }
        #endif
        return engine
    }
}

#if DEBUG
/// Only the mail and contacts screens use this offline UI-test engine.
private final class MailContactFixtures: MobileEngine, @unchecked Sendable {
    static let shared = MailContactFixtures(noHandle: .init())
    private let mailbox = Mailbox()
    private let recipient = "040g2081040g2081040g"

    private actor Mailbox {
        var checkpoint: EmailEditorCheckpoint?
        func save(_ value: EmailEditorCheckpoint) -> DraftState {
            guard value.revision >= (checkpoint?.revision ?? 0) else { return .stale }
            checkpoint = value
            return .saved
        }
        var dismissed: Set<String> = []
        func decide(_ id: String) { dismissed.insert(id) }
        var automation = ["send": false, "replay": true, "evict": false]
        func setAutomation(_ feature: String, _ enabled: Bool) { automation[feature] = enabled }
        var categoriesEnabled = true
        var enabledCategories = ["primary", "updates", "purchases", "promotions", "social", "forums"]
        var categoryOverrides: [String: String] = [:]
        var categoryRules: [String: String] = [:]
        var foldSuspectedSpam = true
        var learnedSpam = 3
        var learnedHam = 12
        var resetEpoch = 0
        func setCategoryConfig(enabled: Bool?, categories: [String]?) {
            if let enabled { categoriesEnabled = enabled }
            if let categories {
                let order = ["primary", "updates", "purchases", "promotions", "social", "forums"]
                enabledCategories = order.filter { $0 == "primary" || categories.contains($0) }
            }
        }
        func setCategoryOverride(_ id: String, _ cat: String?) {
            if let cat { categoryOverrides[id] = cat } else { categoryOverrides.removeValue(forKey: id) }
        }
        func setCategoryRule(_ sender: String, _ cat: String) {
            categoryRules[sender.lowercased()] = cat
        }
        func removeCategoryRule(_ sender: String) {
            categoryRules.removeValue(forKey: sender.lowercased())
        }
        func updateGuard(fold: Bool?, reset: Bool) {
            if let fold { foldSuspectedSpam = fold; automation["fold_suspected_spam"] = fold }
            if reset { learnedSpam = 0; learnedHam = 0; resetEpoch += 1 }
        }
        var emailKeyGeneration: UInt64 = ProcessInfo.processInfo.arguments.contains("--ui-mail-key-missing") ? 0 : 1
        func publish(rotate: Bool) { emailKeyGeneration = rotate ? emailKeyGeneration + 1 : max(1, emailKeyGeneration) }
        var read = false
        private var syncAttempts = 0
        func syncPartialMailbox() {
            syncAttempts += 1
            if syncAttempts == 2 { screened = "inbox" }
        }

        private var firstDetailRead = true
        func beginDetailRead() -> Bool {
            defer { firstDetailRead = false }
            return firstDetailRead
        }

        private var downloaded: Set<String> = []
        /// Whether this body still has to come from the relay.
        func download(_ id: String) -> Bool { downloaded.insert(id).inserted }

        var inbox = "inbox"
        var inbox2 = "inbox"
        var legacyFolder = "inbox"
        var legacyRead = false
        var screened = "screener"
        var savedContact: String?
        func saveContact(_ json: String) { savedContact = json }
        func mark(_ id: String, _ folder: String?, _ value: Bool?) {
            if id == "mail-in" { if let value { read = value }; if let folder { inbox = folder } }
            if id == "mail-in-2", let folder { inbox2 = folder }
            if id == "legacy:1111" { if let value { legacyRead = value }; if let folder { legacyFolder = folder } }
            if id == "mail-screen", let folder { screened = folder }
        }
    }

    private func snapshot(_ value: Any) throws -> ObjectSnapshot {
        let data = try JSONSerialization.data(withJSONObject: value)
        return ObjectSnapshot(generation: 0, json: String(decoding: data, as: UTF8.self))
    }

    private var record: [String: Any] {
        ["format": "dmsg-contact/1", "contact_id": "ada", "nickname": "Ada Chen", "groups": ["Studio"],
         "dmsg": ["account_id": recipient, "pinned_handle": "ada", "inbox_allow": true],
         "external_emails": ["ada@studio.example", "design@studio.example"].map {
             ["address": $0, "trust_screener": false, "auto_load_images": false] as [String: Any]
         }, "fields": [], "blocked": false, "updated_at": 1]
    }

    private var entry: [String: Any] {
        ["id": "ada", "revision": "v1", "state": "synced", "conflict": false, "deleted": false, "record": record]
    }

    private func summaries() async -> [[String: Any]] {
        let (inbox, screened, read) = await (mailbox.inbox, mailbox.screened, mailbox.read)
        var rows: [[String: Any]] = [("mail-in", inbox, "Friday design review"), ("mail-screen", screened, "First introduction"),
                ("mail-out", "sent", "Latest notes"), ("legacy-out:1", "sent", "")]
            .map { id, folder, subject in
                ["email_id": id, "folder": folder, "source": id == "mail-out" ? "external_outbound" : "smtp_inbound",
                 "from": folder == "sent" ? "studio-7c@dmsg.net" : "Ada <ada@studio.example>",
                 "mail_from": "ada@studio.example", "rcpt_to": "studio-7c@dmsg.net",
                 "to": [folder == "sent" ? "ada@studio.example" : "studio-7c@dmsg.net"],
                 "subject": subject, "snippet": "The revised notes are ready for review.", "date_ms": 1796256000000,
                 "read": id != "mail-in" || read, "has_attachments": id == "mail-in",
                 "security_tier": id.hasPrefix("legacy") ? "legacy_letter" : "external_tls",
                 "legacy_body_unrecoverable": id.hasPrefix("legacy")]
            }
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-batch") {
            let (inbox2, legacyFolder, legacyRead) = await (mailbox.inbox2, mailbox.legacyFolder, mailbox.legacyRead)
            rows.append([
                "email_id": "mail-in-2", "folder": inbox2, "source": "dmsg_internal",
                "from": "Robin Patel", "sender_account": recipient,
                "to": ["studio-7c@dmsg.net"], "subject": "Release checklist",
                "snippet": "All three clients are ready for QA.", "date_ms": 1796255000000,
                "read": false, "has_attachments": false, "security_tier": "dmsg_e2ee_pq",
                "signature_verified": true, "post_quantum_signed": true, "legacy_body_unrecoverable": false
            ])
            rows.append([
                "email_id": "legacy:1111", "folder": legacyFolder, "source": "legacy_letter",
                "from": "JK", "sender_account": recipient,
                "to": [], "subject": "",
                "snippet": "Legacy private letter from JK", "date_ms": 1796254000000,
                "read": legacyRead, "has_attachments": false, "security_tier": "legacy_letter",
                "signature_verified": false, "post_quantum_signed": false, "legacy_body_unrecoverable": false
            ])
        }
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-thread"), let sent = rows.first(where: { $0["email_id"] as? String == "mail-out" }) {
            for (index, text) in ["Can we review on Friday?", "Friday works for me.", "I attached the first draft.",
                                  "Thanks, I have the notes.", "The agenda is ready.", "See you at the review."].enumerated() {
                var history = sent
                history["email_id"] = "mail-history-" + String(index)
                history["date_ms"] = 1_796_000_000_000 + index * 60_000
                history["subject"] = "Friday design review"
                history["snippet"] = text
                rows.append(history)
            }
        }
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-categories") {
            rows.append([
                "email_id": "mail-updates", "folder": "inbox", "source": "smtp_inbound",
                "from": "Cloud Monitor <alerts@infra.example>", "mail_from": "alerts@infra.example",
                "rcpt_to": "studio-7c@dmsg.net", "to": ["studio-7c@dmsg.net"],
                "subject": "Certificate renewed for studio.example",
                "snippet": "Your TLS certificate was renewed automatically.",
                "date_ms": 1796255500000, "read": false, "has_attachments": false,
                "security_tier": "external_tls", "legacy_body_unrecoverable": false,
                "raw_category": "updates", "effective_category": "updates", "category_source": "model",
                "mail_guard": ["v": 1, "engine_rev": 9, "body_evaluated": true,
                               "category": ["category": "updates", "confidence_bps": 8900]]
            ])
            rows.append([
                "email_id": "mail-purchases", "folder": "inbox", "source": "smtp_inbound",
                "from": "Paper Mill <receipts@shop.example>", "mail_from": "receipts@shop.example",
                "rcpt_to": "studio-7c@dmsg.net", "to": ["studio-7c@dmsg.net"],
                "subject": "Order #4821 shipped",
                "snippet": "Archival cotton rag paper is on the way.",
                "date_ms": 1796255200000, "read": false, "has_attachments": false,
                "security_tier": "external_tls", "legacy_body_unrecoverable": false,
                "raw_category": "purchases", "effective_category": "purchases", "category_source": "model",
                "mail_guard": ["v": 1, "engine_rev": 9, "body_evaluated": true,
                               "category": ["category": "purchases", "confidence_bps": 9300]]
            ])
            rows.append([
                "email_id": "mail-promo", "folder": "inbox", "source": "smtp_inbound",
                "from": "Frame Co <offers@frames.example>", "mail_from": "offers@frames.example",
                "rcpt_to": "studio-7c@dmsg.net", "to": ["studio-7c@dmsg.net"],
                "subject": "Autumn framing sale — 20% off",
                "snippet": "Limited seasonal pricing on oak gallery frames.",
                "date_ms": 1796254900000, "read": true, "has_attachments": false,
                "security_tier": "external_tls", "legacy_body_unrecoverable": false,
                "raw_category": "promotions", "effective_category": "promotions", "category_source": "model",
                "mail_guard": ["v": 1, "engine_rev": 9, "body_evaluated": true,
                               "category": ["category": "promotions", "confidence_bps": 8500]]
            ])
        }
        let (catsEnabled, enabledCats, overrides) = await (
            mailbox.categoriesEnabled, mailbox.enabledCategories, mailbox.categoryOverrides
        )
        rows = rows.map { row in
            var copy = row
            guard let id = copy["email_id"] as? String else { return copy }
            if id == "mail-updates", ProcessInfo.processInfo.arguments.contains("--ui-mail-folded") {
                copy["mail_guard"] = ["spam": ["flagged": true]]
            }
            let raw = overrides[id] ?? (copy["raw_category"] as? String) ?? "primary"
            let eff = (!catsEnabled || !enabledCats.contains(raw)) ? "primary" : raw
            copy["raw_category"] = raw
            copy["effective_category"] = eff
            if overrides[id] != nil { copy["category_source"] = "manual" }
            return copy
        }
        return rows
    }

    override func emailEditorCheckpoint() async throws -> EmailEditorCheckpoint? { await mailbox.checkpoint }

    override func saveEmailEditorCheckpoint(checkpoint: EmailEditorCheckpoint) async throws -> DraftState { await mailbox.save(checkpoint) }

    override func emailThread(emailId: String) async throws -> ObjectSnapshot {
        let rows = await summaries()
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-thread"),
           emailId == "mail-in" || emailId == "mail-out" || emailId.hasPrefix("mail-history-") {
            let history = rows.filter { ($0["email_id"] as? String)?.hasPrefix("mail-history-") == true }
            return try snapshot(history + ["mail-out", "mail-in"].compactMap { id in rows.first { $0["email_id"] as? String == id } })
        }
        return try snapshot(rows.filter { $0["email_id"] as? String == emailId })
    }

    override func emailsList(folder: String?, limit: UInt32) async throws -> ObjectSnapshot {
        try await emailsListFiltered(folder: folder, category: nil, limit: limit)
    }
    override func emailsListFiltered(folder: String?, category: String?, limit: UInt32) async throws -> ObjectSnapshot {
        let filtered = await summaries().filter { row in
            guard row["folder"] as? String == folder else { return false }
            if folder == "inbox", let category, !category.isEmpty {
                return (row["effective_category"] as? String ?? "primary") == category
            }
            return true
        }
        return try snapshot(Array(filtered.prefix(Int(limit))))
    }
    override func pendingWork() async throws -> ObjectSnapshot {
        guard ProcessInfo.processInfo.arguments.contains("--ui-mail-pending") else { return try snapshot([Any]()) }
        let rows: [[String: Any]] = [
            ["kind": "mail", "id": "job-1", "subject": "Quarterly notes", "state": "outcome_unknown", "error": "EXECUTION_UNKNOWN", "attention": true,
             "can_settle": true, "can_dismiss": true],
            ["kind": "mail", "id": "job-2", "subject": "Friday design review", "state": "action_required", "error": "EMAIL_RECIPIENT_HANDLE_CHANGED",
             "attention": true, "can_edit": true, "can_resume": true],
            ["kind": "mark", "id": "mark-1", "subject": "Studio visit", "state": "conflict", "error": "VERSION_CONFLICT", "attention": true,
             "email_id": "mail-in", "folder": "archive", "remote_folder": "trash"],
            ["kind": "channel", "id": "message-1", "channel": "design", "subject": "Design review", "state": "unsent", "error": "DEVICE_NOT_APPROVED", "attention": true],
            ["kind": "contacts", "id": "contacts", "subject": "", "state": "retry_wait", "error": "NETWORK_UNAVAILABLE", "attention": false]
        ]
        let gone = await mailbox.dismissed
        return try snapshot(rows.filter { !gone.contains($0["id"] as? String ?? "") })
    }
    override func emailJobAction(id: String, action: String) async throws { await mailbox.decide(id) }
    override func setMailAutomation(feature: String, enabled: Bool) async throws -> ObjectSnapshot {
        await mailbox.setAutomation(feature, enabled)
        return try snapshot(await mailbox.automation)
    }
    override func emailsSearch(query: String, folder: String?, limit: UInt32) async throws -> ObjectSnapshot {
        try snapshot(await summaries().filter {
            (folder == nil || $0["folder"] as? String == folder) && ($0["subject"] as? String)?.localizedCaseInsensitiveContains(query) == true
        }.map { ["summary": $0, "score": 1] })
    }
    override func emailsSync() async throws -> ObjectSnapshot {
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-partial-sync") {
            await mailbox.syncPartialMailbox()
            throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
        }
        return try snapshot([:])
    }
    override func emailCounts() async throws -> ObjectSnapshot {
        let rows = await summaries()
        let inboxRows = rows.filter { $0["folder"] as? String == "inbox" }
        let inboxUnread = inboxRows.filter { ($0["read"] as? Bool) == false }.count
        let (catsEnabled, enabledCats, rules) = await (
            mailbox.categoriesEnabled, mailbox.enabledCategories, mailbox.categoryRules
        )
        var byCat: [String: [String: Int]] = [:]
        for cat in enabledCats {
            let matching = inboxRows.filter { ($0["effective_category"] as? String ?? "primary") == cat }
            byCat[cat] = ["total": matching.count, "unread": matching.filter { ($0["read"] as? Bool) == false }.count]
        }
        return try snapshot([
            "inbox": inboxRows.count,
            "inbox_unread": inboxUnread,
            "archive": rows.filter { $0["folder"] as? String == "archive" }.count,
            "screener": rows.filter { $0["folder"] as? String == "screener" }.count,
            "sent": rows.filter { $0["folder"] as? String == "sent" }.count,
            "trash": rows.filter { $0["folder"] as? String == "trash" }.count,
            "automation": await mailbox.automation,
            "categories_enabled": catsEnabled,
            "enabled_categories": enabledCats,
            "category_rules_count": rules.count,
            "inbox_categories": byCat,
        ] as [String: Any])
    }
    override func emailScreenerStatus() async throws -> ObjectSnapshot { try snapshot(["used_count": 1, "max_count": 50, "max_bytes": 26214400]) }
    override func emailReaderView(emailId: String, allowRemoteImages: Bool) async throws -> ObjectSnapshot {
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-slow-first-read"), await mailbox.beginDetailRead() {
            try await Task.sleep(for: .seconds(30))
        }
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-downloads"), await mailbox.download(emailId) {
            try await Task.sleep(for: .seconds(3))
        }
        guard var summary = await summaries().first(where: { $0["email_id"] as? String == emailId }) else { throw MobileError.Failure(code: "NOT_FOUND") }
        let hiddenCopy = ProcessInfo.processInfo.arguments.contains("--ui-mail-hidden-copy")
        summary["is_bcc_copy"] = hiddenCopy
        let replyTo = summary["source"] as? String == "sent" ? summary["to"] as? [String] ?? [] : ["ada@studio.example"]
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-invitation") {
            let html = """
            <table role="presentation"><tr><td><table><tr><td>
            <table role="presentation"><tr><td><a href="https://meet.example.test/weekly" rel="noopener noreferrer" target="_blank">Join with Google Meet</a></td></tr>
            <tr><td><strong>When</strong><br>Friday, 14:00 – 15:00</td></tr>
            <tr><td><strong>Agenda</strong><ul><li>Review designs</li><li>Confirm next steps</li></ul></td></tr>
            <tr><td><a href="https://calendar.example.test/yes" target="_blank">Yes</a></td>
            <td><a href="https://calendar.example.test/no" target="_blank">No</a></td>
            <td><a href="https://calendar.example.test/maybe" target="_blank">Maybe</a></td></tr></table>
            <table><tr><th>Time</th><th>Topic</th></tr><tr><td>14:00</td><td>Design review</td></tr></table>
            </td></tr></table></td></tr></table>
            """
            return try snapshot(["summary": summary, "reply_to": replyTo, "sanitized_html": html, "text": "Plain invitation fallback"])
        }
        return try snapshot(["summary": summary, "reply_to": replyTo, "sanitized_html": "<p>The revised notes are ready for <b>review</b>.</p>", "message_id": "<review@studio.example>",
                             "cc": ["team@studio.example"], "text": "The revised notes are ready for review.", "pqmail_sender_pinned": hiddenCopy,
                             "attachments": [["filename": "notes.txt", "content_type": "text/plain", "size": 5,
                                              "sha256": "185f8db32271fe25f561a6fc938b2e264306ec304eda518007d1764826381969"]],
                             "attachment_available": [true]])
    }
    override func emailAttachmentBytes(emailId: String, index: UInt32) async throws -> Data {
        guard index == 0, await summaries().contains(where: { $0["email_id"] as? String == emailId }) else {
            throw MobileError.Failure(code: "NOT_FOUND")
        }
        return Data("Hello".utf8)
    }
    override func emailExists(emailId: String) async throws -> Bool {
        await summaries().contains { $0["email_id"] as? String == emailId }
    }
    override func emailMark(emailId: String, folder: String?, read: Bool?, starred: Bool?) async throws -> ObjectSnapshot {
        await mailbox.mark(emailId, folder, read)
        return try snapshot([:])
    }
    override func emailMarkBatch(emailIds: [String], folder: String?, read: Bool?, starred: Bool?) async throws -> ObjectSnapshot {
        var succeeded: [String] = []
        var skipped: [[String: String]] = []
        for id in emailIds {
            if id.hasPrefix("legacy-sent:") || (id.hasPrefix("legacy:") && (folder == "trash" || starred != nil)) {
                skipped.append(["email_id": id, "reason": "unsupported_action"])
                continue
            }
            await mailbox.mark(id, folder, read)
            succeeded.append(id)
        }
        return try snapshot(["requested": emailIds.count, "succeeded": succeeded, "skipped": skipped, "failed": []])
    }
    override func emailScreenerDecide(emailId: String, decision: String, allowSender: Bool?) async throws -> ObjectSnapshot {
        await mailbox.mark(emailId, decision == "allow" ? "inbox" : "removed", nil)
        return try snapshot([:])
    }
    override func emailScreenerDecideBatch(emailIds: [String], decision: String, allowSender: Bool?) async throws -> ObjectSnapshot {
        for id in emailIds {
            await mailbox.mark(id, decision == "allow" ? "inbox" : "removed", nil)
        }
        return try snapshot(["requested": emailIds.count, "succeeded": emailIds, "skipped": [], "failed": []])
    }
    override func emailEmptyTrash(beforeMs: UInt64?) async throws -> ObjectSnapshot { try snapshot([:]) }
    override func emailPlanSendJson(inputJson: String) async throws -> ObjectSnapshot {
        try snapshot(["delivery_plan_id": "fixture", "requires_plaintext_confirmation": false, "plaintext_smtp": [], "expired_pqmail": [], "conflicted_pqmail": []])
    }
    override func emailPqmailForgetPin(address: String) async throws -> ObjectSnapshot {
        try snapshot(["cleared": true])
    }
    override func emailGuardFeedback(emailId: String, verdict: String) async throws -> ObjectSnapshot {
        try snapshot(["v": 1, "engine_rev": 1, "body_evaluated": true, "phishing": ["level": "none", "score": 0, "reasons": []], "spam": ["level": verdict == "spam" ? "high" : "none", "flagged": verdict == "spam", "probability_bps": verdict == "spam" ? 10000 : 0], "user_verdict": verdict == "clear" ? NSNull() : verdict] as [String: Any])
    }
    override func emailGuardConfig() async throws -> ObjectSnapshot {
        try snapshot([
            "fold_suspected_spam": await mailbox.foldSuspectedSpam,
            "learned_spam": await mailbox.learnedSpam,
            "learned_ham": await mailbox.learnedHam,
            "learned_features": (await mailbox.learnedSpam + mailbox.learnedHam) * 4,
            "reset_epoch": await mailbox.resetEpoch,
        ] as [String: Any])
    }
    override func updateEmailGuardConfig(foldSuspectedSpam: Bool?, resetLearned: Bool) async throws -> ObjectSnapshot {
        await mailbox.updateGuard(fold: foldSuspectedSpam, reset: resetLearned)
        return try await emailGuardConfig()
    }
    override func emailCategorySet(emailId: String, category: String?) async throws -> ObjectSnapshot {
        await mailbox.setCategoryOverride(emailId, category)
        guard let row = await summaries().first(where: { $0["email_id"] as? String == emailId }) else {
            throw MobileError.Failure(code: "NOT_FOUND")
        }
        return try snapshot(row)
    }
    override func emailCategorySetBatch(emailIds: [String], category: String?) async throws -> ObjectSnapshot {
        for id in emailIds { await mailbox.setCategoryOverride(id, category) }
        return try snapshot(["requested": emailIds.count, "succeeded": emailIds, "skipped": [], "failed": []] as [String: Any])
    }
    override func emailCategoryConfig() async throws -> ObjectSnapshot {
        let rules = await mailbox.categoryRules.sorted(by: { $0.key < $1.key }).map { sender, category in
            ["sender": sender, "category": category, "updated_at": 1796256000000] as [String: Any]
        }
        return try snapshot([
            "enabled": await mailbox.categoriesEnabled,
            "enabled_categories": await mailbox.enabledCategories,
            "rules": rules,
        ] as [String: Any])
    }
    override func updateEmailCategoryConfig(enabled: Bool?, enabledCategories: [String]?) async throws -> ObjectSnapshot {
        await mailbox.setCategoryConfig(enabled: enabled, categories: enabledCategories)
        return try await emailCategoryConfig()
    }
    override func emailCategoryRuleSet(sender: String, category: String) async throws -> ObjectSnapshot {
        await mailbox.setCategoryRule(sender, category)
        return try await emailCategoryConfig()
    }
    override func emailCategoryRuleRemove(sender: String) async throws -> ObjectSnapshot {
        await mailbox.removeCategoryRule(sender)
        return try await emailCategoryConfig()
    }
    override func emailSendJson(inputJson: String) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "OFFLINE") }
    override func emailSettingsGet() async throws -> ObjectSnapshot {
        try snapshot(["inbound_tls": "tls", "external_policy": "external_screener", "outbound_allowed": true, "alias_limit": 3, "alias_annual_cap": 6,
                      "alias_annual_used": ProcessInfo.processInfo.arguments.contains("--ui-alias-cap") ? 6 : 1, "domain_limit": 1, "excess_aliases": 0, "excess_domains": 0,
                      "aliases": [["alias_norm": "studio-7c", "status": "active", "outbound_enabled": true]],
                      "domains": [["domain_norm": "studio.example", "status": "pending_verify", "catch_all": false,
                                   "senders": ["me"], "outbound_enabled": false, "verify_token": "fixture-token",
                                   "dns_records": ["verify_txt": ["host": "_dmsg-verify.studio.example", "value": "fixture-verification"],
                                                   "mx": [["priority": 10, "host": "mx1.example"]]] as [String: Any]]]])
    }
    override func contactsSearch(query: String, filterKind: String, group: String?, limit: UInt32) async throws -> ObjectSnapshot {
        let matches = filterKind != "blocked" && (query.isEmpty || String(describing: record).localizedCaseInsensitiveContains(query))
        return try snapshot(matches ? [["entry": entry, "score": 1]] : [])
    }
    override func contactMailHandles(accounts: [String]) async throws -> [String: String] {
        accounts.contains { $0.caseInsensitiveCompare(recipient) == .orderedSame } ? [recipient.lowercased(): "@ada"] : [:]
    }
    override func contactGroups() async throws -> [String] { ["Studio"] }
    override func contactGet(id: String) async throws -> ObjectSnapshot {
        if id == "new", let json = await mailbox.savedContact { return ObjectSnapshot(generation: 0, json: json) }
        return try snapshot(entry)
    }
    override func contactUpsertJson(id: String?, parent: String?, inputJson: String) async throws -> ObjectSnapshot {
        guard var record = try JSONSerialization.jsonObject(with: Data(inputJson.utf8)) as? [String: Any] else { throw CocoaError(.fileReadCorruptFile) }
        record["format"] = "dmsg-contact/1"
        record["contact_id"] = id ?? "new"
        record["updated_at"] = 2
        let result = try snapshot(["id": id ?? "new", "revision": "v2", "state": "synced", "conflict": false, "deleted": false, "record": record] as [String: Any])
        await mailbox.saveContact(result.json)
        return result
    }
    override func contactReviewIdentity(id: String, revision: String) async throws -> ObjectSnapshot {
        try snapshot(["contact_id": id, "blocked": false, "warnings": []])
    }
    override func contactAcceptReview(id: String, revision: String, warningsJson: String) async throws -> ObjectSnapshot { try snapshot(entry) }
    override func contactSetBlocked(id: String, blocked: Bool) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func contactBlockAccount(accountId: String, blocked: Bool) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func contactBlockExternal(rule: String, blocked: Bool) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func contactDelete(id: String, parent: String?) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailAliasManage(action: String, alias: String) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailKeyPublication() async throws -> ObjectSnapshot {
        if ProcessInfo.processInfo.arguments.contains("--ui-mail-key-offline") { throw MobileError.Failure(code: "UNAVAILABLE") }
        let generation = await mailbox.emailKeyGeneration
        if generation == 0 { return try snapshot(["status": "missing", "can_publish": true] as [String: Any]) }
        return try snapshot(["status": "published", "generation": generation, "can_publish": !ProcessInfo.processInfo.arguments.contains("--ui-mail-key-readonly")] as [String: Any])
    }
    override func emailPublishKey(rotate: Bool) async throws -> ObjectSnapshot {
        await mailbox.publish(rotate: rotate)
        return try snapshot([:])
    }
    override func emailSettingsUpdate(externalPolicy: String?, outboundAliases: [String]?, outboundDomains: [String]?) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailInboundTlsUpdate(inboundTls: String) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailDomainManage(action: String, domain: String, catchAll: Bool?, senders: [String]?) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailDomainUnbind(domain: String, force: Bool) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func emailDomainMemberManage(action: String, domain: String, memberAccount: String?, prefixes: [String]?, catchAll: Bool?, catchAllTarget: String?) async throws -> ObjectSnapshot { throw MobileError.Failure(code: "UNAVAILABLE") }
    override func contactProjectionStatus() async throws -> ObjectSnapshot {
        try snapshot(["pending_jobs": 0, "projection": ["applied_contact_updated_at": 1, "allow_accounts": [],
                      "blocked_accounts": [:], "effective_blocked_accounts": [], "blocked_external": [],
                      "allowed_external": [], "standalone_blocked_accounts": [], "standalone_blocked_external": []] as [String: Any]])
    }
    override func syncContactProjections() async throws -> ObjectSnapshot { try await contactProjectionStatus() }
    override func contactsExportVcard() async throws -> String { "BEGIN:VCARD\r\nVERSION:4.0\r\nFN:Ada\r\nEND:VCARD\r\n" }
    override func contactsImportVcard(vcard: String) async throws -> ObjectSnapshot {
        try snapshot(["total_cards": 1, "imported": 1, "updated": 0, "skipped": 0])
    }
}
#endif
