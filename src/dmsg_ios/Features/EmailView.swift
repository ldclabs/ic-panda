import SwiftUI
import UniformTypeIdentifiers
@preconcurrency import DMsgCore

enum EmailFolderKind: String, CaseIterable, Identifiable, Hashable {
    case inbox, screener, sent, archive, trash
    var id: String { rawValue }
    var title: LocalizedStringKey {
        switch self {
        case .inbox: "Inbox"
        case .screener: "Screener"
        case .sent: "Sent"
        case .archive: "Archive"
        case .trash: "Trash"
        }
    }
    var systemImage: String {
        switch self {
        case .inbox: "tray"
        case .screener: "line.3.horizontal.decrease.circle"
        case .sent: "paperplane"
        case .archive: "archivebox"
        case .trash: "trash"
        }
    }
}

struct EmailSpoofWarningData: Decodable, Equatable, Sendable {
    let kind: String
    let domain: String?
    let displayName: String?
    let actualAddress: String?
    let sender: String?
    let outerFrom: String?
    let signedFrom: String?
    let recipient: String?
}

struct EmailMailGuardReasonData: Decodable, Equatable, Sendable {
    let code: String
    let params: [String]

    private enum CodingKeys: String, CodingKey {
        case code, params
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        code = try c.decode(String.self, forKey: .code)
        params = try c.decodeIfPresent([String].self, forKey: .params) ?? []
    }
}

struct EmailMailGuardPhishingData: Decodable, Equatable, Sendable {
    let level: String
    let score: UInt8?
    let reasons: [EmailMailGuardReasonData]

    private enum CodingKeys: String, CodingKey {
        case level, score, reasons
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        level = try c.decodeIfPresent(String.self, forKey: .level) ?? "none"
        score = try c.decodeIfPresent(UInt8.self, forKey: .score)
        reasons = try c.decodeIfPresent([EmailMailGuardReasonData].self, forKey: .reasons) ?? []
    }
}

struct EmailMailGuardSpamData: Decodable, Equatable, Sendable {
    let level: String
    let flagged: Bool
    let probabilityBps: UInt16?
    let protectedKnownOrTransactional: Bool

    private enum CodingKeys: String, CodingKey {
        case level, flagged, probabilityBps, protectedKnownOrTransactional
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        level = try c.decodeIfPresent(String.self, forKey: .level) ?? "none"
        flagged = try c.decodeIfPresent(Bool.self, forKey: .flagged) ?? false
        probabilityBps = try c.decodeIfPresent(UInt16.self, forKey: .probabilityBps)
        protectedKnownOrTransactional = try c.decodeIfPresent(Bool.self, forKey: .protectedKnownOrTransactional) ?? false
    }
}

enum EmailCategoryKind: String, CaseIterable, Identifiable, Hashable, Sendable {
    case primary, updates, purchases, promotions, social, forums
    static let optionalCases: [EmailCategoryKind] = [.updates, .purchases, .promotions, .social, .forums]
    var id: String { rawValue }
    var title: LocalizedStringKey {
        switch self {
        case .primary: "Primary"
        case .updates: "Updates"
        case .purchases: "Purchases"
        case .promotions: "Promotions"
        case .social: "Social"
        case .forums: "Forums"
        }
    }
    var localizedTitle: String {
        switch self {
        case .primary: String(localized: "Primary")
        case .updates: String(localized: "Updates")
        case .purchases: String(localized: "Purchases")
        case .promotions: String(localized: "Promotions")
        case .social: String(localized: "Social")
        case .forums: String(localized: "Forums")
        }
    }
    var hint: LocalizedStringKey {
        switch self {
        case .primary: "Direct personal and work correspondence."
        case .updates: "Verification codes, security alerts, bills and automated notices."
        case .purchases: "Orders, shipping tracking and purchase receipts."
        case .promotions: "Deals, newsletters, coupons and product announcements."
        case .social: "Social networks, mentions and community notifications."
        case .forums: "Mailing lists, groups and discussion threads."
        }
    }
    var systemImage: String {
        switch self {
        case .primary: "person"
        case .updates: "bell"
        case .purchases: "bag"
        case .promotions: "tag"
        case .social: "person.2"
        case .forums: "bubble.left.and.bubble.right"
        }
    }
}

struct EmailMailGuardCategoryData: Decodable, Equatable, Sendable {
    let category: String
    let confidenceBps: UInt16?
}

struct EmailMailGuardData: Decodable, Equatable, Sendable {
    let phishing: EmailMailGuardPhishingData?
    let spam: EmailMailGuardSpamData?
    let category: EmailMailGuardCategoryData?
    let userVerdict: String?

    var hasPhishingWarning: Bool {
        guard userVerdict != "not_spam" else { return false }
        let level = phishing?.level ?? "none"
        return level == "high" || level == "medium"
    }

    var isSuspectedSpam: Bool {
        guard userVerdict != "not_spam" else { return false }
        return userVerdict == "spam" || (spam?.flagged == true)
    }
}

struct EmailCategoryCountData: Decodable, Equatable, Sendable {
    let total: Int
    let unread: Int
}

struct EmailCategoryRuleData: Decodable, Equatable, Identifiable, Sendable {
    let sender: String
    let category: EmailCategoryKind
    let updatedAt: UInt64
    var id: String { sender }

    private enum CodingKeys: String, CodingKey {
        case sender, category, updatedAt
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        sender = try c.decode(String.self, forKey: .sender)
        let raw = try c.decodeIfPresent(String.self, forKey: .category) ?? "primary"
        category = EmailCategoryKind(rawValue: raw) ?? .primary
        updatedAt = try c.decodeIfPresent(UInt64.self, forKey: .updatedAt) ?? 0
    }
}

struct EmailCategoryConfigData: Decodable, Equatable, Sendable {
    let enabled: Bool
    let enabledCategories: [EmailCategoryKind]
    let rules: [EmailCategoryRuleData]

    private enum CodingKeys: String, CodingKey {
        case enabled, enabledCategories, rules
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        enabled = try c.decodeIfPresent(Bool.self, forKey: .enabled) ?? true
        let rawList = try c.decodeIfPresent([String].self, forKey: .enabledCategories)
        if let rawList, !rawList.isEmpty {
            let parsed = Set(rawList.compactMap(EmailCategoryKind.init(rawValue:)))
            enabledCategories = EmailCategoryKind.allCases.filter { $0 == .primary || parsed.contains($0) }
        } else {
            enabledCategories = EmailCategoryKind.allCases
        }
        rules = try c.decodeIfPresent([EmailCategoryRuleData].self, forKey: .rules) ?? []
    }
}

struct EmailGuardConfigData: Decodable, Equatable, Sendable {
    let foldSuspectedSpam: Bool
    let learnedSpam: Int
    let learnedHam: Int
    let learnedFeatures: Int
    let resetEpoch: Int

    private enum CodingKeys: String, CodingKey {
        case foldSuspectedSpam, learnedSpam, learnedHam, learnedFeatures, resetEpoch
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        foldSuspectedSpam = try c.decodeIfPresent(Bool.self, forKey: .foldSuspectedSpam) ?? true
        learnedSpam = try c.decodeIfPresent(Int.self, forKey: .learnedSpam) ?? 0
        learnedHam = try c.decodeIfPresent(Int.self, forKey: .learnedHam) ?? 0
        learnedFeatures = try c.decodeIfPresent(Int.self, forKey: .learnedFeatures) ?? 0
        resetEpoch = try c.decodeIfPresent(Int.self, forKey: .resetEpoch) ?? 0
    }
}

struct EmailAiAttributionData: Decodable, Equatable, Sendable {
    let subjectKind: String
    let delegationRefHex: String?
}

struct EmailStructuredPartData: Decodable, Equatable, Identifiable, Sendable {
    let schemaUri: String
    let contentType: String
    let originClass: String
    let intentHint: String?
    let dataB64: String?
    let size: UInt64
    var id: String { "\(schemaUri):\(contentType):\(size)" }

    var previewText: String? {
        guard let raw = dataB64, !raw.isEmpty else { return nil }
        var normalized = raw.replacingOccurrences(of: "-", with: "+")
            .replacingOccurrences(of: "_", with: "/")
        let rem = normalized.count % 4
        if rem > 0 { normalized += String(repeating: "=", count: 4 - rem) }
        guard let data = Data(base64Encoded: normalized),
              let text = String(data: data, encoding: .utf8), !text.isEmpty else { return nil }
        return text.count > 4096 ? String(text.prefix(4096)) + "…" : text
    }
}

struct EmailSummaryData: Decodable, Equatable, Identifiable, Sendable {
    let emailId: String
    let threadId: String?
    let folder: String
    let source: String
    let from: String
    let mailFrom: String?
    let senderAccount: String?
    let to: [String]
    let rcptTo: String?
    let subject: String
    let snippet: String
    let dateMs: UInt64
    var read: Bool
    let starred: Bool
    let hasAttachments: Bool
    let securityTier: String
    let signatureVerified: Bool
    let postQuantumSigned: Bool
    let dmarcPass: Bool?
    let spoofWarnings: [EmailSpoofWarningData]
    let legacyBodyUnrecoverable: Bool
    let bytes: UInt64
    let wireFormat: String?
    let isBccCopy: Bool
    /// External recipients whose mail service returned this sent message.
    let bounced: [String]
    let mailGuard: EmailMailGuardData?
    let effectiveCategory: EmailCategoryKind?
    let rawCategory: EmailCategoryKind?
    let categorySource: String?
    var id: String { emailId }

    private enum CodingKeys: String, CodingKey {
        case emailId, threadId, folder, source, from, mailFrom, senderAccount, to, rcptTo
        case subject, snippet, dateMs, read, starred, hasAttachments
        case securityTier, signatureVerified, postQuantumSigned, dmarcPass
        case spoofWarnings, legacyBodyUnrecoverable, bytes, wireFormat, isBccCopy, bounced, mailGuard
        case effectiveCategory, rawCategory, categorySource
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        emailId = try c.decode(String.self, forKey: .emailId)
        threadId = try c.decodeIfPresent(String.self, forKey: .threadId)
        source = try c.decodeIfPresent(String.self, forKey: .source) ?? ""
        folder = try c.decodeIfPresent(String.self, forKey: .folder) ?? "inbox"
        from = try c.decodeIfPresent(String.self, forKey: .from) ?? ""
        mailFrom = try c.decodeIfPresent(String.self, forKey: .mailFrom)
        senderAccount = try c.decodeIfPresent(String.self, forKey: .senderAccount)
        to = try c.decodeIfPresent([String].self, forKey: .to) ?? []
        rcptTo = try c.decodeIfPresent(String.self, forKey: .rcptTo)
        subject = try c.decodeIfPresent(String.self, forKey: .subject) ?? ""
        snippet = try c.decodeIfPresent(String.self, forKey: .snippet) ?? ""
        dateMs = try c.decodeIfPresent(UInt64.self, forKey: .dateMs) ?? 0
        read = try c.decodeIfPresent(Bool.self, forKey: .read) ?? true
        starred = try c.decodeIfPresent(Bool.self, forKey: .starred) ?? false
        hasAttachments = try c.decodeIfPresent(Bool.self, forKey: .hasAttachments) ?? false
        securityTier = try c.decodeIfPresent(String.self, forKey: .securityTier) ?? "external_tls"
        signatureVerified = try c.decodeIfPresent(Bool.self, forKey: .signatureVerified) ?? false
        postQuantumSigned = try c.decodeIfPresent(Bool.self, forKey: .postQuantumSigned) ?? false
        dmarcPass = try c.decodeIfPresent(Bool.self, forKey: .dmarcPass)
        spoofWarnings = try c.decodeIfPresent([EmailSpoofWarningData].self, forKey: .spoofWarnings) ?? []
        legacyBodyUnrecoverable = try c.decodeIfPresent(Bool.self, forKey: .legacyBodyUnrecoverable) ?? false
        bytes = try c.decodeIfPresent(UInt64.self, forKey: .bytes) ?? 0
        wireFormat = try c.decodeIfPresent(String.self, forKey: .wireFormat)
        isBccCopy = try c.decodeIfPresent(Bool.self, forKey: .isBccCopy) ?? false
        bounced = try c.decodeIfPresent([String].self, forKey: .bounced) ?? []
        mailGuard = try c.decodeIfPresent(EmailMailGuardData.self, forKey: .mailGuard)
        effectiveCategory = try c.decodeIfPresent(String.self, forKey: .effectiveCategory).flatMap(EmailCategoryKind.init(rawValue:))
        rawCategory = try c.decodeIfPresent(String.self, forKey: .rawCategory).flatMap(EmailCategoryKind.init(rawValue:))
        categorySource = try c.decodeIfPresent(String.self, forKey: .categorySource)
    }

    var outgoing: Bool { source == "sent" || folder == "sent" }
    var hasPhishingWarning: Bool { mailGuard?.hasPhishingWarning == true }
    var isSuspectedSpam: Bool { mailGuard?.isSuspectedSpam == true }
    var hasSecurityWarning: Bool { !spoofWarnings.isEmpty || hasPhishingWarning }
    var correspondentAccount: String? {
        if !outgoing { return senderAccount }
        guard let recipient = to.first, validMessageAccount(recipient) else { return nil }
        return recipient
    }
    var legacyReceived: Bool { emailId.hasPrefix("legacy:") }
    var legacySent: Bool { emailId.hasPrefix("legacy-sent:") || (securityTier == "legacy_letter" && !legacyReceived) }
    var legacy: Bool { securityTier == "legacy_letter" || legacyReceived || legacySent }
    var canGuardFeedback: Bool { !outgoing && !legacy }
    var canCategorize: Bool { !outgoing && !legacy && folder != "screener" }
    var resolvedCategory: EmailCategoryKind {
        effectiveCategory
            ?? rawCategory
            ?? mailGuard?.category.flatMap { EmailCategoryKind(rawValue: $0.category) }
            ?? .primary
    }
    var categorySenderKey: String? {
        guard canCategorize, !hasSecurityWarning else { return nil }
        if source == "dmsg_internal" {
            let acct = (senderAccount ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
            return acct.isEmpty ? nil : acct
        }
        let addr = (authorMailbox ?? mailFrom ?? "").trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return addr.isEmpty ? nil : addr
    }
    var canMarkRead: Bool { folder != "screener" && !legacySent }
    var canArchive: Bool { folder != "screener" && !legacySent }
    var canTrash: Bool { folder != "screener" && !legacyReceived && !legacySent && folder != "trash" }
    var canStar: Bool { folder != "screener" && !legacyReceived && !legacySent }
    var selectable: Bool { folder == "screener" || canMarkRead || canArchive || canTrash }
    var authorMailbox: String? {
        let raw = from.trimmingCharacters(in: .whitespacesAndNewlines)
        if validContactEmail(raw) { return raw }
        guard raw.hasSuffix(">"), let start = raw.lastIndex(of: "<") else { return nil }
        let address = String(raw[raw.index(after: start)..<raw.index(before: raw.endIndex)])
        return validContactEmail(address) ? address : nil
    }
    var authorDisplayName: String? {
        guard authorMailbox != nil, let start = from.lastIndex(of: "<") else { return nil }
        let name = from[..<start].trimmingCharacters(in: CharacterSet.whitespacesAndNewlines.union(CharacterSet(charactersIn: "\"")))
        return name.isEmpty ? nil : name
    }
    var replyFrom: String { outgoing ? from : rcptTo ?? "" }

    /// Rows in the order shown: ordinary mail first, then suspected spam in a group of its own. While
    /// that group is collapsed, its open and chosen rows stay in view among the others. Once it is open
    /// every row keeps its place, so choosing one does not move it away from the finger.
    static func partitionSuspectedSpam(
        _ items: [EmailSummaryData],
        foldActive: Bool,
        expanded: Bool,
        selectedRoute: String?,
        chosenIds: Set<String>
    ) -> (primary: [EmailSummaryData], folded: [EmailSummaryData], displayed: [EmailSummaryData]) {
        guard foldActive else { return (items, [], items) }
        let open = expanded || items.allSatisfy(\.isSuspectedSpam)
        func folds(_ item: EmailSummaryData) -> Bool {
            item.isSuspectedSpam
                && (open || (selectedRoute != "email:\(item.emailId)" && !chosenIds.contains(item.id)))
        }
        let primary = items.filter { !folds($0) }
        let folded = items.filter(folds)
        return (primary, folded, open ? primary + folded : primary)
    }

    var displaySender: String {
        if outgoing {
            let first = to.first ?? ""
            return first.isEmpty ? String(localized: "No recipient") : first
        }
        if !from.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return from }
        if let mailFrom, !mailFrom.isEmpty { return mailFrom }
        if let senderAccount, !senderAccount.isEmpty { return senderAccount }
        return String(localized: "Unknown sender")
    }

    var displaySubject: String {
        let trimmed = subject.trimmingCharacters(in: .whitespacesAndNewlines)
        if !trimmed.isEmpty { return trimmed }
        return securityTier == "legacy_letter" ? String(localized: "Legacy letter") : String(localized: "No subject")
    }
}

struct MailAutomation: Decodable, Equatable, Sendable {
    let send: Bool
    let replay: Bool
    let evict: Bool
    var foldSuspectedSpam: Bool? = nil
    var shouldFoldSuspectedSpam: Bool { foldSuspectedSpam ?? true }
}

struct EmailCountsData: Decodable, Equatable, Sendable {
    var automation: MailAutomation? = nil
    var pendingMarks: Int? = nil
    var conflictingMarks: Int? = nil
    let inbox: Int
    let inboxUnread: Int
    let screener: Int
    let sent: Int
    let archive: Int
    let trash: Int
    var categoriesEnabled: Bool? = nil
    var enabledCategories: [EmailCategoryKind]? = nil
    var categoryRulesCount: Int? = nil
    var inboxCategories: [String: EmailCategoryCountData]? = nil

    private enum CodingKeys: String, CodingKey {
        case automation, pendingMarks, conflictingMarks, inbox, inboxUnread, screener, sent, archive, trash
        case categoriesEnabled, enabledCategories, categoryRulesCount, inboxCategories
    }

    init(
        automation: MailAutomation? = nil,
        pendingMarks: Int? = nil,
        conflictingMarks: Int? = nil,
        inbox: Int,
        inboxUnread: Int,
        screener: Int,
        sent: Int,
        archive: Int,
        trash: Int,
        categoriesEnabled: Bool? = nil,
        enabledCategories: [EmailCategoryKind]? = nil,
        categoryRulesCount: Int? = nil,
        inboxCategories: [String: EmailCategoryCountData]? = nil
    ) {
        self.automation = automation
        self.pendingMarks = pendingMarks
        self.conflictingMarks = conflictingMarks
        self.inbox = inbox
        self.inboxUnread = inboxUnread
        self.screener = screener
        self.sent = sent
        self.archive = archive
        self.trash = trash
        self.categoriesEnabled = categoriesEnabled
        self.enabledCategories = enabledCategories
        self.categoryRulesCount = categoryRulesCount
        self.inboxCategories = inboxCategories
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        automation = try c.decodeIfPresent(MailAutomation.self, forKey: .automation)
        pendingMarks = try c.decodeIfPresent(Int.self, forKey: .pendingMarks)
        conflictingMarks = try c.decodeIfPresent(Int.self, forKey: .conflictingMarks)
        inbox = try c.decodeIfPresent(Int.self, forKey: .inbox) ?? 0
        inboxUnread = try c.decodeIfPresent(Int.self, forKey: .inboxUnread) ?? 0
        screener = try c.decodeIfPresent(Int.self, forKey: .screener) ?? 0
        sent = try c.decodeIfPresent(Int.self, forKey: .sent) ?? 0
        archive = try c.decodeIfPresent(Int.self, forKey: .archive) ?? 0
        trash = try c.decodeIfPresent(Int.self, forKey: .trash) ?? 0
        categoriesEnabled = try c.decodeIfPresent(Bool.self, forKey: .categoriesEnabled)
        enabledCategories = try c.decodeIfPresent([String].self, forKey: .enabledCategories).map { raw in
            let parsed = Set(raw.compactMap(EmailCategoryKind.init(rawValue:)))
            return EmailCategoryKind.allCases.filter { $0 == .primary || parsed.contains($0) }
        }
        categoryRulesCount = try c.decodeIfPresent(Int.self, forKey: .categoryRulesCount)
        inboxCategories = try c.decodeIfPresent([String: EmailCategoryCountData].self, forKey: .inboxCategories)
    }

    var isCategoriesEnabled: Bool { categoriesEnabled ?? true }

    var activeCategories: [EmailCategoryKind] {
        guard let list = enabledCategories, !list.isEmpty else { return EmailCategoryKind.allCases }
        return EmailCategoryKind.allCases.filter { $0 == .primary || list.contains($0) }
    }

    var shouldShowCategoryBar: Bool {
        guard isCategoriesEnabled else { return false }
        if (categoryRulesCount ?? 0) > 0 { return true }
        return EmailCategoryKind.optionalCases.contains { (inboxCategories?[$0.rawValue]?.total ?? 0) > 0 }
    }

    func unreadCount(for category: EmailCategoryKind) -> Int {
        inboxCategories?[category.rawValue]?.unread ?? 0
    }
}

struct EmailBatchSkipData: Decodable, Equatable, Sendable {
    let emailId: String
    let reason: String
}

struct EmailBatchFailureData: Decodable, Equatable, Sendable {
    let emailId: String
    let code: String
    let message: String
}

struct EmailBatchReportData: Decodable, Equatable, Sendable {
    let requested: Int
    let succeeded: [String]
    let skipped: [EmailBatchSkipData]
    let failed: [EmailBatchFailureData]
}

struct EmailAttachmentData: Decodable, Equatable, Identifiable, Sendable {
    let filename: String
    let contentType: String
    let size: UInt64
    let sha256: String
    var id: String { "\(sha256):\(filename)" }
}

struct EmailCloudAttachmentData: Decodable, Equatable, Identifiable, Sendable {
    let filename: String
    let size: UInt64
    let shareUrl: String
    var id: String { shareUrl }
}

struct EmailAuthResults: Decodable, Equatable, Sendable {
    let spf: String?
    let dkim: String?
    let dmarc: String?
}

struct EmailDetailData: Decodable, Equatable, Sendable {
    var summary: EmailSummaryData
    let cc: [String]
    let bcc: [String]
    let messageId: String?
    let inReplyTo: String?
    let text: String
    let sanitizedHtml: String?
    let blockedRemoteImages: Int
    let contactImagesAllowed: Bool
    let attachments: [EmailAttachmentData]
    /// Whether this device holds each attachment. The reader view leaves the bytes out; saving reads them.
    let attachmentAvailable: [Bool]
    let cloudAttachments: [EmailCloudAttachmentData]
    let authResults: EmailAuthResults?
    let emailKeyGen: UInt64?
    let aiAttribution: EmailAiAttributionData?
    let structuredParts: [EmailStructuredPartData]
    let pqmailSenderPinned: Bool
    /// Whom the core names for a reply: a Reply-To header, else the author.
    let replyTo: [String]

    private enum CodingKeys: String, CodingKey {
        case summary, cc, bcc, messageId, inReplyTo, text, sanitizedHtml
        case blockedRemoteImages, contactImagesAllowed, attachments, attachmentAvailable, cloudAttachments, emailKeyGen, authResults
        case aiAttribution, structuredParts, pqmailSenderPinned, replyTo
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        summary = try c.decode(EmailSummaryData.self, forKey: .summary)
        cc = try c.decodeIfPresent([String].self, forKey: .cc) ?? []
        bcc = try c.decodeIfPresent([String].self, forKey: .bcc) ?? []
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId)
        inReplyTo = try c.decodeIfPresent(String.self, forKey: .inReplyTo)
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        let html = try c.decodeIfPresent(String.self, forKey: .sanitizedHtml)
        sanitizedHtml = html.flatMap { hasMailContent($0) ? $0 : nil }
        contactImagesAllowed = try c.decodeIfPresent(Bool.self, forKey: .contactImagesAllowed) ?? false
        blockedRemoteImages = try c.decodeIfPresent(Int.self, forKey: .blockedRemoteImages) ?? 0
        attachments = try c.decodeIfPresent([EmailAttachmentData].self, forKey: .attachments) ?? []
        attachmentAvailable = try c.decodeIfPresent([Bool].self, forKey: .attachmentAvailable) ?? []
        cloudAttachments = try c.decodeIfPresent([EmailCloudAttachmentData].self, forKey: .cloudAttachments) ?? []
        authResults = try c.decodeIfPresent(EmailAuthResults.self, forKey: .authResults)
        emailKeyGen = try c.decodeIfPresent(UInt64.self, forKey: .emailKeyGen)
        aiAttribution = try c.decodeIfPresent(EmailAiAttributionData.self, forKey: .aiAttribution)
        structuredParts = try c.decodeIfPresent([EmailStructuredPartData].self, forKey: .structuredParts) ?? []
        pqmailSenderPinned = try c.decodeIfPresent(Bool.self, forKey: .pqmailSenderPinned) ?? false
        replyTo = try c.decodeIfPresent([String].self, forKey: .replyTo) ?? []
    }

    func canSaveAttachment(at index: Int) -> Bool {
        attachments.indices.contains(index) && attachmentAvailable.indices.contains(index)
            && attachmentAvailable[index] && attachments[index].size <= emailNativeAttachmentLimit
    }
}

struct EmailSearchHitData: Decodable, Equatable, Identifiable, Sendable {
    let summary: EmailSummaryData
    let score: UInt32
    var id: String { summary.emailId }
}

struct ScreenerStatusData: Decodable, Equatable, Sendable {
    let usedBytes: UInt64
    let maxBytes: UInt64
    let usedCount: Int
    let maxCount: Int
    let ttlMs: UInt64

    var ttlDays: Int { max(1, Int(ttlMs / 86_400_000)) }

    private enum CodingKeys: String, CodingKey {
        case usedBytes, maxBytes, usedCount, maxCount, ttlMs
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        usedBytes = try c.decodeIfPresent(UInt64.self, forKey: .usedBytes) ?? 0
        maxBytes = try c.decodeIfPresent(UInt64.self, forKey: .maxBytes) ?? 0
        usedCount = try c.decodeIfPresent(Int.self, forKey: .usedCount) ?? 0
        maxCount = try c.decodeIfPresent(Int.self, forKey: .maxCount) ?? 0
        ttlMs = try c.decodeIfPresent(UInt64.self, forKey: .ttlMs) ?? (14 * 86_400_000)
    }
}

struct EmailComposeLibraryAttachment: Codable, Equatable, Identifiable, Sendable {
    let file: String
    let version: String
    let name: String
    let size: UInt64
    var id: String { "\(file):\(version)" }
}

enum EmailAttachmentDeliveryMode: Equatable, Sendable {
    case native
    case cloud
}

struct EmailAttachmentPlan: Equatable, Sendable {
    let modes: [EmailAttachmentDeliveryMode]
    let oversized: [EmailComposeLibraryAttachment]
    let cloudCount: Int
}

let emailNativeAttachmentLimit: UInt64 = 25 * 1024 * 1024
let emailCloudAttachmentMaxBytes: UInt64 = 100 * 1024 * 1024
let emailExternalMimeLimit: UInt64 = 128 * 1024

func classifyEmailComposeAttachments(
    _ items: [EmailComposeLibraryAttachment],
    basePayloadBytes: Int,
    hasExternal: Bool
) -> EmailAttachmentPlan {
    let payloadBudget = emailNativeAttachmentLimit - 16 * 1024
    var modes: [EmailAttachmentDeliveryMode] = []
    var oversized: [EmailComposeLibraryAttachment] = []
    var nativeRaw: UInt64 = 0
    var estimatedPayload = UInt64(max(0, basePayloadBytes))
    func mimeBytes(_ n: UInt64) -> UInt64 {
        let encoded = ((n + 2) / 3) * 4
        return encoded + 2 * ((encoded + 75) / 76)
    }
    var externalBytes = 4096 + mimeBytes(estimatedPayload)
    var cloudCount = 0

    for item in items {
        if item.size > emailCloudAttachmentMaxBytes {
            oversized.append(item)
            modes.append(.cloud)
            continue
        }
        if item.size > emailNativeAttachmentLimit {
            modes.append(.cloud)
            cloudCount += 1
            continue
        }
        let encodedCost = ((item.size * 4) + 2) / 3 + 512
        let fitsNative =
            nativeRaw + item.size <= emailNativeAttachmentLimit
            && estimatedPayload + encodedCost <= payloadBudget
            && (!hasExternal || externalBytes + mimeBytes(item.size) + 512 <= emailExternalMimeLimit)
        if fitsNative {
            externalBytes += mimeBytes(item.size) + 512
            nativeRaw += item.size
            estimatedPayload += encodedCost
            modes.append(.native)
        } else {
            modes.append(.cloud)
            cloudCount += 1
        }
    }
    return EmailAttachmentPlan(modes: modes, oversized: oversized, cloudCount: cloudCount)
}

struct EmailComposeLibraryAttachmentPayload: Encodable, Equatable, Sendable {
    let file: String
    let version: String?
}

private struct EmailDeliveryPlan: Decodable {
    let deliveryPlanId: String
    let plaintextSmtp: [String]
    let expiredPqmail: [String]
    let conflictedPqmail: [String]
    let requiresPlaintextConfirmation: Bool

    private enum CodingKeys: String, CodingKey {
        case deliveryPlanId, plaintextSmtp, expiredPqmail, conflictedPqmail, requiresPlaintextConfirmation
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        deliveryPlanId = try c.decode(String.self, forKey: .deliveryPlanId)
        plaintextSmtp = try c.decodeIfPresent([String].self, forKey: .plaintextSmtp) ?? []
        expiredPqmail = try c.decodeIfPresent([String].self, forKey: .expiredPqmail) ?? []
        conflictedPqmail = try c.decodeIfPresent([String].self, forKey: .conflictedPqmail) ?? []
        requiresPlaintextConfirmation = try c.decodeIfPresent(Bool.self, forKey: .requiresPlaintextConfirmation) ?? false
    }
}

struct EmailComposePayload: Encodable, Sendable {
    let fromAddress: String?
    let to: [String]
    let cc: [String]
    let bcc: [String]
    let subject: String
    let text: String
    var bodyFormat: String? = nil
    let libraryAttachments: [EmailComposeLibraryAttachmentPayload]
    let cloudAttachmentExpiresInMs: UInt64?
    let inReplyTo: String?
    let threadId: String?
    let confirmSafetyWarnings: Bool
    var confirmPlaintextRecipients: Bool = false
    var resetExpiredPqmailPins: Bool = false
    var deliveryPlanId: String?
}

func encodeEmailCompose(_ payload: EmailComposePayload) throws -> String {
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    let data = try encoder.encode(payload)
    return String(decoding: data, as: UTF8.self)
}

/// The dMsg recipients who refused a sent email, named as the sender knows them.
private struct EmailSendResult: Decodable, Sendable {
    struct Undelivered: Decodable, Sendable {
        let recipient: String
        let name: String?
    }
    let undelivered: [Undelivered]?
    /// No answer yet; the outbox settles it.
    let pending: Bool?

    var missed: [String] { (undelivered ?? []).map { $0.name ?? $0.recipient } }
}

// The core emits balanced tags with escaped attributes. Ignore empty layout
// wrappers so they cannot displace a useful plain-text alternative.
private func hasMailContent(_ html: String) -> Bool {
    var rest = html[...]
    while let first = rest.first {
        if rest.hasPrefix("<img ") { return true }
        if first == "<", let end = rest.firstIndex(of: ">") {
            rest = rest[rest.index(after: end)...]
        } else if rest.hasPrefix("&nbsp;") {
            rest = rest.dropFirst(6)
        } else if first.isWhitespace || first == "\u{200b}" || first == "\u{feff}" {
            rest = rest.dropFirst()
        } else { return true }
    }
    return false
}

private func formatEmailBytes(_ bytes: UInt64) -> String {
    ByteCountFormatter.string(fromByteCount: Int64(min(bytes, UInt64(Int64.max))), countStyle: .binary)
}

struct EmailSecurityDescriptor {
    let label: LocalizedStringKey
    let systemImage: String
    let tint: Color

    static func forTier(_ tier: String) -> EmailSecurityDescriptor {
        switch tier {
        case "pqmail_e2ee_verified":
            return .init(label: "Verified post-quantum E2EE · PQMail/1", systemImage: "checkmark.shield.fill", tint: Theme.forest)
        case "pqmail_e2ee_tofu":
            return .init(label: "Post-quantum E2EE (TOFU) · PQMail/1", systemImage: "key.shield", tint: .orange)
        case "dmsg_e2ee_pq":
            return .init(label: "End-to-end encrypted · Post-Quantum", systemImage: "lock.shield.fill", tint: Theme.forest)
        case "dmsg_e2ee_classic":
            return .init(label: "End-to-end encrypted · Classic fallback", systemImage: "exclamationmark.shield", tint: .orange)
        case "pgp_e2ee":
            return .init(label: "End-to-end encrypted · OpenPGP", systemImage: "key.fill", tint: Theme.forest)
        case "external_plain":
            return .init(label: "SMTP · Unencrypted connection", systemImage: "exclamationmark.triangle", tint: .orange)
        case "external_tls_pq":
            return .init(label: "SMTP · PQ TLS", systemImage: "globe", tint: .secondary)
        case "legacy_letter":
            return .init(label: "Legacy dMsg encrypted letter", systemImage: "tray.full", tint: .secondary)
        default:
            return .init(label: "External SMTP · Transport TLS only", systemImage: "globe", tint: .secondary)
        }
    }
}

struct EmailRowView: View {
    let item: EmailSummaryData
    var showCategoryBadge: Bool = false
    @Environment(SessionModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let sender = (!item.hasSecurityWarning ? item.correspondentAccount.flatMap { model.people.people[$0]?.name } : nil)
            ?? (!item.outgoing && !item.hasSecurityWarning ? item.authorDisplayName : nil)
            ?? (item.hasSecurityWarning ? (item.authorMailbox ?? item.displaySender) : item.displaySender)
        let header = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
        HStack(alignment: .top, spacing: 10) {
            Avatar(sender, seed: item.correspondentAccount ?? item.displaySender, kind: .person)
            VStack(alignment: .leading, spacing: 2) {
                header {
                    HStack(spacing: 5) {
                        if !item.read {
                            Circle().fill(Theme.forest).frame(width: 6, height: 6).accessibilityHidden(true)
                        }
                        Text(verbatim: sender)
                            .font(item.read ? .body : .body.weight(.semibold))
                            .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                    }
                    if !dynamicTypeSize.isAccessibilitySize { Spacer(minLength: 4) }
                    if item.dateMs > 0 {
                        Text(listDateText(Date(timeIntervalSince1970: Double(item.dateMs) / 1000)))
                            .rowSubtitle()
                            .fixedSize(horizontal: true, vertical: false)
                    }
                }
                HStack(spacing: 6) {
                    Text(verbatim: item.displaySubject)
                        .font(item.read ? .subheadline : .subheadline.weight(.medium))
                        .foregroundStyle(.primary)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                    if item.securityTier == "legacy_letter" {
                        Text("Legacy")
                            .font(.caption2.weight(.medium))
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(Theme.fill, in: Capsule())
                            .foregroundStyle(Theme.forest)
                    } else if showCategoryBadge && item.canCategorize && item.resolvedCategory != .primary {
                        Text(item.resolvedCategory.title)
                            .font(.caption2.weight(.medium))
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(Theme.fill, in: Capsule())
                            .foregroundStyle(.secondary)
                    }
                }
                HStack(spacing: 6) {
                    if item.legacyBodyUnrecoverable || !item.snippet.isEmpty {
                        Text(verbatim: item.legacyBodyUnrecoverable
                             ? String(localized: "Legacy outgoing body unavailable")
                             : item.snippet)
                            .rowSubtitle()
                            .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 2)
                    }
                    Spacer(minLength: 4)
                    if item.hasPhishingWarning {
                        Image(systemName: "exclamationmark.shield.fill")
                            .accessibilityLabel(String(localized: "Suspicious links, forms, or attachments detected. Do not enter passwords or open untrusted files."))
                            .font(.caption2)
                            .foregroundStyle(Theme.badgeRed)
                    }
                    if !item.bounced.isEmpty {
                        Image(systemName: "exclamationmark.triangle").accessibilityLabel(partlyDelivered(item.bounced))
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    }
                    if item.hasAttachments {
                        Image(systemName: "paperclip").accessibilityLabel("Attachments")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    if item.starred {
                        Image(systemName: "star.fill").accessibilityLabel("Starred")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    }
                    if item.securityTier == "dmsg_e2ee_classic" {
                        Image(systemName: "exclamationmark.triangle")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    } else if item.securityTier == "pqmail_e2ee_tofu" {
                        Image(systemName: "key.fill")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    } else if item.securityTier == "external_tls" || item.securityTier == "external_tls_pq" {
                        Image(systemName: "globe")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                }
                if item.securityTier == "external_plain" {
                    Label("SMTP · Unencrypted connection", systemImage: "exclamationmark.triangle")
                        .font(.footnote)
                        .foregroundStyle(.orange)
                        .lineLimit(nil)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
        }
        .accessibilityElement(children: .combine)
        .accessibilityValue(item.read ? "" : String(localized: "Unread"))
    }
}

struct EmailThreadView: View {
    let anchor: String
    let mailbox: [EmailSummaryData]
    let onChanged: () async -> Void
    @Environment(SessionModel.self) private var model
    @State private var selection: String?
    @State private var messages: [EmailSummaryData] = []
    @State private var showAll = false
    @State private var failed = false

    var body: some View {
        let current = selection ?? anchor
        let index = mailbox.firstIndex { $0.id == anchor }
        let previous = index.flatMap { $0 > 0 ? mailbox[$0 - 1] : nil }
        let next = index.flatMap { $0 + 1 < mailbox.count ? mailbox[$0 + 1] : nil }
        EmailDetailView(emailId: current, anchor: anchor, previous: previous, next: next, thread: messages, showAll: $showAll,
                        threadFailed: failed, select: { showAll = false; selection = $0 }, loadThread: {
            guard let engine = model.mailContactsEngine, !model.concealed else { return }
            let epoch = model.epoch
            do {
                let rows: [EmailSummaryData] = try await model.decodeInBackground(try await engine.emailThread(emailId: current))
                guard model.epoch == epoch, !model.concealed, !Task.isCancelled, current == (selection ?? anchor) else { return }
                messages = rows
                failed = false
            } catch {
                if model.epoch == epoch, !model.concealed, !Task.isCancelled { failed = true }
            }
        }, onChanged: onChanged)
        .id(current)
    }
}

private struct EmailDetailView: View {
    let emailId: String
    let anchor: String
    let previous: EmailSummaryData?
    let next: EmailSummaryData?
    let thread: [EmailSummaryData]
    @Binding var showAll: Bool
    let threadFailed: Bool
    let select: (String) -> Void
    let loadThread: () async -> Void
    let onChanged: () async -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.horizontalSizeClass) private var sizeClass
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var detail: EmailDetailData?
    @State private var failed = false
    @State private var busy = false
    @State private var allowRemoteImages = false
    @State private var showSecurityDetails = false

    @State private var automaticallyMarked = false
    @State private var confirmingBlock = false
    @State private var confirmingDelete = false
    @State private var confirmingBccReplyAll = false
    @State private var confirmingForgetPin = false
    @State private var showingHTML = false
    @State private var document: MailDocument?
    @State private var exportName = ""
    @State private var exporting = false
    @State private var showRecipients = false
    @State private var contactRecipients: [String: String] = [:]

    private func displayRecipient(_ address: String) -> String {
        contactRecipients[address.lowercased()] ?? address
    }

    var body: some View {
        List {
            let position = thread.firstIndex { $0.id == emailId }
            if threadFailed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await loadThread() } }
            }
            if thread.count > 1, let position {
                Text(verbatim: detail?.summary.displaySubject ?? thread[position].displaySubject)
                    .font(.title2.bold()).accessibilityAddTraits(.isHeader)
                collapsedMessages(thread[..<position])
            }

            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
            } else if detail == nil {
                if thread.count > 1 { LoadingRow().accessibilityIdentifier("email.reader.loading") }
            } else if let detail {
                let summary = detail.summary
                let sec = EmailSecurityDescriptor.forTier(summary.securityTier)
                let name = (!summary.hasSecurityWarning ? summary.senderAccount.flatMap { model.people.people[$0]?.name } : nil)
                    ?? (!summary.hasSecurityWarning ? summary.authorDisplayName : nil)
                    ?? (summary.hasSecurityWarning ? summary.authorMailbox : nil)
                    ?? [summary.from, summary.mailFrom, summary.senderAccount].compactMap { $0 }.first { !$0.isEmpty }
                    ?? String(localized: "Unknown sender")
                let rawRecipients = summary.to.isEmpty ? [summary.rcptTo ?? ""] : summary.to
                let recipients = rawRecipients.map(displayRecipient)

                Section {
                    DisclosureGroup(isExpanded: $showRecipients) {
                        addressRow("Sender", [summary.from])
                        addressRow("To", recipients)
                        if let rcpt = summary.rcptTo, !rawRecipients.contains(rcpt) { addressRow("Recipient address", [rcpt]) }
                        addressRow("Cc", detail.cc.map(displayRecipient))
                        addressRow("Bcc", detail.bcc.map(displayRecipient))
                    } label: {
                        HStack(alignment: .top, spacing: 10) {
                            Avatar(name, seed: summary.senderAccount ?? summary.from, kind: .person)
                            VStack(alignment: .leading, spacing: 3) {
                                let header = typeSize.isAccessibilitySize
                                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                                    : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
                                header {
                                    Text(verbatim: name).font(.body.weight(.semibold)).foregroundStyle(.primary)
                                    if !typeSize.isAccessibilitySize { Spacer(minLength: 0) }
                                    if summary.dateMs > 0 {
                                        let date = Date(timeIntervalSince1970: Double(summary.dateMs) / 1000)
                                        Text(listDateText(date)).rowSubtitle()
                                            .accessibilityLabel(Text(date, format: .dateTime))
                                    }
                                }
                                if let address = summary.authorMailbox, name != address {
                                    Text(verbatim: address).rowSubtitle()
                                }
                                if let first = recipients.first, !first.isEmpty {
                                    (Text("To") + Text(verbatim: " · " + first)).rowSubtitle()
                                }
                            }
                        }
                    }
                    .accessibilityHint("Recipients")

                    DisclosureGroup(isExpanded: $showSecurityDetails) {
                        LabeledContent("Signature") {
                            Text(summary.signatureVerified
                                 ? (summary.postQuantumSigned ? "Ed25519 + ML-DSA-65" : "Ed25519")
                                 : String(localized: "Not verified"))
                                .font(.footnote.monospaced())
                        }
                        if let fmt = summary.wireFormat {
                            LabeledContent("Format") {
                                Text(verbatim: fmt).font(.footnote.monospaced())
                            }
                        }
                        if let ai = detail.aiAttribution {
                            LabeledContent {
                                Text(ai.subjectKind == "delegated_agent"
                                     ? String(localized: "Delegated agent")
                                     : ai.subjectKind == "automated"
                                     ? String(localized: "Automated sender")
                                     : ai.subjectKind)
                                    .font(.footnote)
                            } label: {
                                Text(verbatim: "PQMail-AI/1")
                            }
                            if let ref = ai.delegationRefHex {
                                LabeledContent("Delegation") {
                                    Text(verbatim: String(ref.prefix(16)) + "…").font(.footnote.monospaced())
                                }
                            }
                        }
                        if let gen = detail.emailKeyGen {
                            LabeledContent("EmailKey") {
                                Text(verbatim: "#\(gen)").font(.footnote.monospaced())
                            }
                        }
                        if let auth = detail.authResults {
                            if let spf = auth.spf { LabeledContent("SPF", value: spf) }
                            if let dkim = auth.dkim { LabeledContent("DKIM", value: dkim) }
                            if let dmarc = auth.dmarc { LabeledContent("DMARC", value: dmarc) }
                        } else if let dmarc = summary.dmarcPass {
                            LabeledContent("DMARC", value: dmarc ? "pass" : "fail")
                                .font(.footnote)
                        }
                        if summary.canCategorize && (model.emailCounts?.isCategoriesEnabled ?? true) {
                            let sourceText: String = switch summary.categorySource {
                            case "manual": String(localized: "Manual")
                            case "sender_rule": String(localized: "Sender rule")
                            default:
                                if let bps = summary.mailGuard?.category?.confidenceBps {
                                    "\(String(localized: "Automatic")) · \(Int((Double(bps) / 100.0).rounded()))%"
                                } else {
                                    String(localized: "Automatic")
                                }
                            }
                            LabeledContent("Category") {
                                Text(verbatim: "\(summary.resolvedCategory.localizedTitle) · \(sourceText)")
                                    .font(.footnote)
                            }
                            if summary.categorySource == "manual" {
                                Button("Reset to automatic") { Task { await setCategory(nil) } }
                                    .disabled(busy)
                                    .accessibilityIdentifier("email.category.reset")
                            }
                        }
                        if detail.pqmailSenderPinned,
                           let pinnedAddr = summary.authorMailbox ?? summary.mailFrom,
                           !pinnedAddr.isEmpty {
                            Button("Forget encryption key", role: .destructive) { confirmingForgetPin = true }
                                .disabled(busy)
                                .accessibilityIdentifier("email.pqmail.forgetKey")
                                .confirmationDialog("Forget encryption key?", isPresented: $confirmingForgetPin, titleVisibility: .visible) {
                                    Button("Forget encryption key", role: .destructive) { Task { await forgetPqmailPin(pinnedAddr) } }
                                } message: {
                                    Text(verbatim: String(
                                        format: NSLocalizedString("Removes the saved PQMail encryption key for %@. Future messages will be sent as standard email until you receive a newly signed key.", comment: ""),
                                        pinnedAddr
                                    ))
                                }
                        }
                    } label: {
                        Label(sec.label, systemImage: sec.systemImage)
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(sec.tint)
                    }
                }

                if !summary.spoofWarnings.isEmpty {
                    Section {
                        ForEach(Array(summary.spoofWarnings.enumerated()), id: \.offset) { _, warning in
                            NoticeBar(text: spoofWarningMessage(warning, authentication: detail.authResults))
                        }
                    }
                }

                if summary.hasPhishingWarning {
                    let reasons = summary.mailGuard?.phishing?.reasons ?? []
                    let banner = String(localized: "Suspicious links, forms, or attachments detected. Do not enter passwords or open untrusted files.")
                    let detailLines = reasons.map(guardReasonMessage).reduce(into: [String]()) { acc, line in
                        if line != banner && !acc.contains(line) {
                            acc.append(line)
                        }
                    }
                    if !reasons.isEmpty || summary.spoofWarnings.isEmpty {
                        Section {
                            NoticeBar(text: ([banner] + detailLines).joined(separator: "\n"))
                                .accessibilityIdentifier("email.guard.warning")
                            if summary.canGuardFeedback {
                                Button("Not spam") { Task { await guardFeedback("not_spam") } }
                                    .disabled(busy)
                                    .accessibilityIdentifier("email.guard.notSpam")
                            }
                        }
                    }
                } else if summary.isSuspectedSpam {
                    Section {
                        NoticeBar(text: String(localized: "Suspected spam"))
                            .accessibilityIdentifier("email.guard.spam")
                        if summary.canGuardFeedback {
                            Button("Not spam") { Task { await guardFeedback("not_spam") } }
                                .disabled(busy)
                                .accessibilityIdentifier("email.guard.notSpam")
                        }
                    }
                }

                if !summary.bounced.isEmpty {
                    Section { NoticeBar(text: partlyDelivered(summary.bounced)).accessibilityIdentifier("email.bounced") }
                }

                if summary.folder == "screener" {
                    Section {
                        SettingsAction("Allow once", systemImage: "tray.and.arrow.down", prominent: true) {
                            Task { await decideScreener("allow", allowSender: false) }
                        }
                        SettingsAction("Allow future emails from this sender", systemImage: "person.badge.checkmark") {
                            Task { await decideScreener("allow", allowSender: true) }
                        }
                        SettingsAction("Block globally", systemImage: "hand.raised", role: .destructive) { confirmingBlock = true }
                            .confirmationDialog("Block globally", isPresented: $confirmingBlock, titleVisibility: .visible) {
                                Button("Block globally", role: .destructive) { Task { await decideScreener("block", allowSender: false) } }
                            } message: { Text(verbatim: summary.displaySender) }
                        SettingsAction("Delete", systemImage: "trash", role: .destructive) { confirmingDelete = true }
                            .confirmationDialog("Delete this email?", isPresented: $confirmingDelete, titleVisibility: .visible) {
                                Button("Delete", role: .destructive) { Task { await decideScreener("delete", allowSender: false) } }
                            } message: { Text(verbatim: summary.displaySubject) }
                    } header: { Text("Screener") }
                    .disabled(busy)
                }

                if detail.blockedRemoteImages > 0 && !allowRemoteImages {
                    Section {
                        NoticeBar(text: String(localized: "Remote images are blocked to protect your IP and privacy."))
                        Button("Load remote images once") {
                            Task {
                                allowRemoteImages = true
                                await load()
                            }
                        }
                    }
                }

                Section {
                    if thread.count < 2 || position == nil {
                        Text(verbatim: summary.displaySubject)
                            .font(.title2.bold()).accessibilityAddTraits(.isHeader)
                            .listRowSeparator(.hidden)
                    }
                    if summary.legacyBodyUnrecoverable {
                        ContentUnavailableView(
                            "Original outgoing body unavailable",
                            systemImage: "tray",
                            description: Text("Legacy outgoing letters only preserved recipient and delivery metadata.")
                        )
                    } else if let html = detail.sanitizedHtml {
                        MailHTMLView(html: html, allowRemoteImages: allowRemoteImages || detail.contactImagesAllowed, inline: true)
                            .accessibilityHidden(showingHTML)
                            .listRowSeparator(.hidden)
                        Button("View formatted message", systemImage: "doc.richtext") { showingHTML = true }
                            .accessibilityIdentifier("email.formatted")
                    } else if !detail.text.isEmpty {
                        Text(verbatim: detail.text).textSelection(.enabled)
                    }
                }

                if !detail.structuredParts.isEmpty {
                    Section {
                        ForEach(detail.structuredParts) { part in
                            if let preview = part.previewText {
                                DisclosureGroup {
                                    Text(verbatim: preview)
                                        .font(.footnote.monospaced())
                                        .textSelection(.enabled)
                                } label: {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(verbatim: part.schemaUri).font(.footnote.monospaced())
                                        Text(verbatim: "\(part.contentType) · \(part.originClass) · \(formatEmailBytes(part.size))")
                                            .rowSubtitle()
                                    }
                                }
                            } else {
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(verbatim: part.schemaUri).font(.footnote.monospaced())
                                    Text(verbatim: "\(part.contentType) · \(part.originClass) · \(formatEmailBytes(part.size))")
                                        .rowSubtitle()
                                }
                            }
                        }
                    } header: {
                        Text("Structured machine data (PQMail-AI/1)")
                    } footer: {
                        Text("Untrusted machine-readable payload kept separate from the human message body. Never grants authority.")
                    }
                }

                if !detail.attachments.isEmpty || !detail.cloudAttachments.isEmpty {
                    Section("Attachments") {
                        ForEach(Array(detail.attachments.enumerated()), id: \.offset) { index, attachment in
                            Button { Task { await export(attachment, index: index) } } label: {
                                attachmentLabel(attachment.filename, attachment.size, "square.and.arrow.down")
                            }
                            .disabled(!detail.canSaveAttachment(at: index) || busy)
                        }
                        ForEach(detail.cloudAttachments) { cloud in
                            if let url = emailWebURL(cloud.shareUrl) {
                                Link(destination: url) { attachmentLabel(cloud.filename, cloud.size, "link") }
                            } else {
                                attachmentLabel(cloud.filename, cloud.size, "link.badge.plus").foregroundStyle(.secondary)
                            }
                        }
                    }
                }
            }
            if thread.count > 1, let position {
                collapsedMessages(thread[(position + 1)...])
            }
        }
        .listStyle(.plain)
        .privateScreen(.plain)
        .toolbar(sizeClass == .compact ? .hidden : .automatic, for: .tabBar)
        .navigationTitle(Text(EmailFolderKind(rawValue: detail?.summary.folder ?? "")?.title ?? "Email"))
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("email.detail")
        .overlay {
            // Beside the rest of its conversation the message loads in its own row.
            if detail == nil, !failed, thread.count <= 1 {
                ProgressView("Loading…").accessibilityIdentifier("email.reader.loading")
            }
        }
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                Button("Previous email", systemImage: "chevron.up") { openAdjacent(previous) }
                    .disabled(previous == nil || busy).accessibilityIdentifier("email.previous")
                Button("Next email", systemImage: "chevron.down") { openAdjacent(next) }
                    .disabled(next == nil || busy).accessibilityIdentifier("email.next")
            }
            if let summary = detail?.summary, summary.folder != "screener" {
                let canReply = detail?.replyTo.isEmpty == false
                let canReplyAll = canReply && ((detail?.cc.isEmpty == false) || summary.to.count > 1 || summary.isBccCopy)
                let canCategorize = summary.canCategorize && (model.emailCounts?.isCategoriesEnabled ?? true)
                let hasMoreActions = canReplyAll || summary.canStar || summary.canMarkRead || summary.canGuardFeedback || canCategorize
                ToolbarItemGroup(placement: .bottomBar) {
                    if summary.canTrash {
                        Button("Delete", systemImage: "trash") { Task { await mark(folder: "trash", read: nil, starred: nil) } }
                            .disabled(busy)
                    }
                    if summary.canArchive {
                        let restore = ["trash", "archive"].contains(summary.folder)
                        let filingLabel: LocalizedStringKey = restore ? (summary.outgoing ? "Restore" : "Move to Inbox") : "Archive"
                        Button(filingLabel, systemImage: restore ? "tray" : "archivebox") {
                            Task { await mark(folder: restore ? "inbox" : "archive", read: nil, starred: nil) }
                        }.disabled(busy)
                    }
                    if canReply {
                        Button("Reply", systemImage: "arrowshape.turn.up.left") {
                            let subject = summary.subject.lowercased().hasPrefix("re:") ? summary.subject : "Re: \(summary.subject)"
                            let initialTo = EmailDraft.preferredRecipients(detail?.replyTo.joined(separator: ", ") ?? "", handles: contactRecipients)
                            model.mailEditor.open(EmailComposition(initialTo: initialTo, initialFrom: summary.replyFrom,
                                initialSubject: subject, replyDraftID: emailId, inReplyTo: detail?.messageId ?? summary.emailId,
                                threadId: summary.threadId ?? summary.emailId), model: model)
                        }
                            .disabled(busy).accessibilityIdentifier("email.reply")
                    }
                    if hasMoreActions {
                        Menu("Actions", systemImage: "ellipsis.circle") {
                            if canReplyAll {
                                Button("Reply all", systemImage: "arrowshape.turn.up.left.2") {
                                    if summary.isBccCopy {
                                        confirmingBccReplyAll = true
                                    } else {
                                        openReplyAll(detail)
                                    }
                                }
                            }
                            if summary.canStar {
                                Button(LocalizedStringKey(summary.starred ? "Remove star" : "Star"), systemImage: summary.starred ? "star.slash" : "star") {
                                    Task { await mark(folder: nil, read: nil, starred: !summary.starred) }
                                }
                            }
                            if summary.canMarkRead {
                                Button(LocalizedStringKey(summary.read ? "Mark as unread" : "Mark as read"), systemImage: "envelope.open") {
                                    Task { await mark(folder: nil, read: !summary.read, starred: nil) }
                                }
                            }
                            if canCategorize {
                                Menu("Category", systemImage: "tag") {
                                    ForEach(model.emailCounts?.activeCategories ?? EmailCategoryKind.allCases) { cat in
                                        Button {
                                            Task { await setCategory(cat) }
                                        } label: {
                                            if summary.resolvedCategory == cat {
                                                Label(cat.title, systemImage: "checkmark")
                                            } else {
                                                Label(cat.title, systemImage: cat.systemImage)
                                            }
                                        }
                                    }
                                    if summary.categorySource == "manual" {
                                        Divider()
                                        Button("Reset to automatic", systemImage: "arrow.counterclockwise") {
                                            Task { await setCategory(nil) }
                                        }
                                    }
                                }
                            }
                            if summary.canGuardFeedback {
                                let clearWarn = summary.hasPhishingWarning || summary.isSuspectedSpam
                                Button(LocalizedStringKey(clearWarn ? "Not spam" : "Mark as spam"),
                                       systemImage: clearWarn ? "checkmark.shield" : "exclamationmark.octagon") {
                                    Task { await guardFeedback(clearWarn ? "not_spam" : "spam") }
                                }
                            }
                        }
                        .disabled(busy)
                        .confirmationDialog("Reply all to a Bcc message?", isPresented: $confirmingBccReplyAll, titleVisibility: .visible) {
                            Button("Reply all", role: .destructive) { openReplyAll(detail) }
                        } message: { Text("You received this message as a hidden Bcc copy. Replying to all recipients will reveal your address to everyone on the thread.") }
                    }
                    Spacer()
                    Button("Compose", systemImage: "square.and.pencil") {
                        model.mailEditor.open(EmailComposition(), model: model)
                    }
                    .accessibilityIdentifier("email.reader.compose")
                }
            }
        }
        .onAppear { if detail == nil { detail = model.mailAhead.message(emailId) } }
        .task(id: "\(emailId):\(model.epoch):\(model.concealed)") {
            await load()
        }
        .task(id: "\(detail == nil):\(next?.id ?? ""):\(previous?.id ?? ""):\(model.epoch):\(model.concealed)") {
            let neighbors = [next, previous].compactMap { $0 }
            guard detail != nil, !model.concealed, !Task.isCancelled else { return }
            model.mailAhead.prepare(neighbors) { [weak model] id in
                guard let model else { throw CancellationError() }
                return try await model.readEmail(id)
            }
        }
        .fileExporter(isPresented: $exporting, document: document, contentType: .data, defaultFilename: exportName) { result in
            document = nil
            if case .failure(let error) = result { model.report(error) }
        }
        .sheet(isPresented: $showingHTML) {
            NavigationStack {
                if let detail, let html = detail.sanitizedHtml {
                    MailHTMLView(html: html, allowRemoteImages: allowRemoteImages || detail.contactImagesAllowed)
                        .accessibilityIdentifier("email.formatted.body")
                        .navigationTitle("Message").navigationBarTitleDisplayMode(.inline)
                        .toolbar {
                            ToolbarItem(placement: .cancellationAction) {
                                Button("Close") { showingHTML = false }
                                    .accessibilityIdentifier("email.formatted.close")
                            }
                        }
                }
            }
        }
    }

    private func forgetPqmailPin(_ address: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailPqmailForgetPin(address: address)
            model.notice = String(localized: "Encryption key removed")
            await load()
        } catch {
            model.notice = CoreErrorMessage.message(error)
        }
    }

    private func spoofWarningMessage(_ warning: EmailSpoofWarningData, authentication: EmailAuthResults?) -> String {
        switch warning.kind {
        case "dmarc_failed" where authentication?.dmarc == "none":
            return String(localized: "This sender’s domain does not publish DMARC, so dMsg can’t confirm who sent this message. Verify before replying or clicking links.")
        case "outer_from_mismatch":
            return String(
                format: NSLocalizedString("Outer SMTP From (%1$@) does not match the signed PQMail sender (%2$@).", comment: ""),
                warning.outerFrom ?? "—",
                warning.signedFrom ?? "—"
            )
        case "resealed_forward_detected":
            return String(localized: "Possible surreptitious forwarding: this PQMail message was re-encrypted to a recipient not listed in the signed headers.")
        default:
            return String(localized: "Sender authentication or display name looks suspicious. Verify before replying or clicking links.")
        }
    }

    private func guardReasonMessage(_ reason: EmailMailGuardReasonData) -> String {
        let p0 = reason.params.first.flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        let p1 = (reason.params.count > 1 ? reason.params[1] : nil).flatMap { $0.isEmpty ? nil : $0 } ?? "—"
        switch reason.code {
        case "link_text_mismatch":
            return String(format: NSLocalizedString("A link displays %1$@ but actually leads to %2$@.", comment: ""), p0, p1)
        case "lookalike_correspondent_domain":
            return String(format: NSLocalizedString("Sender domain %1$@ closely resembles your contact domain %2$@ (possible impersonation).", comment: ""), p0, p1)
        case "brand_impersonation":
            return String(format: NSLocalizedString("Sender claims to be %1$@ from unrelated domain %2$@.", comment: ""), p0, p1)
        case "html_password_form":
            return String(localized: "This message embeds a password or credential form.")
        case "double_extension_attachment", "risky_executable_attachment", "html_attachment":
            return String(format: NSLocalizedString("Risky or disguised attachment detected: %@.", comment: ""), p0)
        case "alias_unexpected_domain":
            return String(format: NSLocalizedString("Unexpected domain %2$@ sent mail to your dedicated alias %1$@.", comment: ""), p0, p1)
        case "known_name_other_address":
            return String(format: NSLocalizedString("This sender uses the name of someone you know, who writes from %@. Check with them another way.", comment: ""), p0)
        case "poses_as_mail_provider":
            return String(format: NSLocalizedString("The sender claims to manage your mailbox, but writes from %@.", comment: ""), p0)
        case "payment_request":
            return String(localized: "The message asks for money, gift cards or new bank details. Confirm in person or by phone before you pay.")
        case "disguised_word":
            return String(format: NSLocalizedString("Letters are swapped for lookalikes, as in “%@”, to get past spam filters.", comment: ""), p0)
        case "link_stored_page":
            return String(format: NSLocalizedString("A link opens a web page in online file storage (%@), not on a company’s own website.", comment: ""), p0)
        default:
            return String(localized: "Suspicious links, forms, or attachments detected. Do not enter passwords or open untrusted files.")
        }
    }

    private func guardFeedback(_ verdict: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailGuardFeedback(emailId: emailId, verdict: verdict)
            await load()
            await onChanged()
        } catch {
            model.report(error)
        }
    }

    private func setCategory(_ target: EmailCategoryKind?) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        let senderKey = detail?.summary.categorySenderKey
        let epoch = model.epoch
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailCategorySet(emailId: emailId, category: target?.rawValue)
            guard epoch == model.epoch, !model.concealed else { return }
            if let target {
                let moved = String(format: NSLocalizedString("Moved to %@", comment: ""), target.localizedTitle)
                if let senderKey {
                    model.showNotice(moved, actionLabel: String(localized: "Always for this sender")) {
                        Task {
                            guard let currentEngine = model.mailContactsEngine, model.epoch == epoch else { return }
                            do {
                                _ = try await currentEngine.emailCategoryRuleSet(sender: senderKey, category: target.rawValue)
                                model.notice = String(
                                    format: NSLocalizedString("Future emails from this sender will go to %@.", comment: ""),
                                    target.localizedTitle
                                )
                                await onChanged()
                            } catch {
                                model.report(error)
                            }
                        }
                    }
                } else {
                    model.notice = moved
                }
            } else {
                model.notice = String(localized: "Reset to automatic")
            }
            await load()
            await onChanged()
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }

    private func openReplyAll(_ detail: EmailDetailData?) {
        guard let detail else { return }
        let summary = detail.summary
        let subject = summary.subject.lowercased().hasPrefix("re:") ? summary.subject : "Re: \(summary.subject)"
        let primaryRaw = detail.replyTo.joined(separator: ", ")
        let primary = EmailDraft.preferredRecipients(primaryRaw, handles: contactRecipients)
        let selfAddr = (summary.rcptTo ?? "").lowercased()
        var seen = Set<String>(([selfAddr] + EmailDraft.addresses(primaryRaw).flatMap { [$0.lowercased(), displayRecipient($0).lowercased()] }).filter { !$0.isEmpty })
        let ccItems = ((summary.outgoing ? [] : summary.to) + detail.cc).compactMap { addr -> String? in
            let norm = addr.lowercased()
            let preferred = displayRecipient(addr)
            let prefNorm = preferred.lowercased()
            guard !norm.isEmpty, !seen.contains(norm), !seen.contains(prefNorm) else { return nil }
            seen.insert(norm)
            seen.insert(prefNorm)
            return preferred
        }
        model.mailEditor.open(EmailComposition(
            initialTo: primary,
            initialCc: ccItems.joined(separator: ", "),
            initialFrom: summary.replyFrom,
            initialSubject: subject,
            replyDraftID: "all:" + emailId,
            inReplyTo: detail.messageId ?? summary.emailId,
            threadId: summary.threadId ?? summary.emailId
        ), model: model)
    }

    private func openAdjacent(_ item: EmailSummaryData?) {
        guard let item, let folder = EmailFolderKind(rawValue: item.folder),
              !busy, model.route.message == "email:" + anchor else { return }
        model.route.emailFolder = folder
        model.route.message = "email:" + item.id
    }

    @ViewBuilder private func collapsedMessages(_ rows: ArraySlice<EmailSummaryData>) -> some View {
        if rows.count > 2 && !showAll, let first = rows.first, let last = rows.last {
            threadRow(first)
            Button { showAll = true } label: {
                Label { Text("More") + Text(verbatim: " · " + (rows.count - 2).formatted()) }
                icon: { Image(systemName: "ellipsis") }
            }.accessibilityIdentifier("email.thread.more")
            threadRow(last)
        } else {
            ForEach(rows) { threadRow($0) }
        }
    }

    private func threadRow(_ item: EmailSummaryData) -> some View {
        let name = !item.hasSecurityWarning ? item.authorDisplayName ?? item.from : (item.authorMailbox ?? item.from)
        return Button { select(item.id) } label: {
            HStack(alignment: .top, spacing: 10) {
                Avatar(name, seed: item.senderAccount ?? item.from, kind: .person)
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: name.isEmpty ? String(localized: "Unknown sender") : name)
                        .font(.body.weight(.medium)).foregroundStyle(.primary)
                    if !item.snippet.isEmpty { Text(verbatim: item.snippet).rowSubtitle().lineLimit(1) }
                }
                Spacer(minLength: 4)
                if item.dateMs > 0 {
                    Text(listDateText(Date(timeIntervalSince1970: Double(item.dateMs) / 1000))).rowSubtitle()
                }
            }
        }.disabled(busy).accessibilityIdentifier("email.thread." + item.id)
    }

    @ViewBuilder private func addressRow(_ label: LocalizedStringKey, _ addresses: [String]) -> some View {
        let values = addresses.filter { !$0.isEmpty }
        if !values.isEmpty {
            VStack(alignment: .leading) {
                Text(label).font(.footnote).foregroundStyle(.secondary)
                Text(verbatim: values.joined(separator: ", ")).textSelection(.enabled)
            }
        }
    }

    private func attachmentLabel(_ name: String, _ size: UInt64, _ icon: String) -> some View {
        Label {
            VStack(alignment: .leading) {
                Text(verbatim: name)
                Text(verbatim: formatEmailBytes(size)).rowSubtitle()
            }
        } icon: { Image(systemName: icon) }
    }

    private func export(_ attachment: EmailAttachmentData, index: Int) async {
        guard !busy else { return }
        busy = true
        defer { busy = false }
        let epoch = model.epoch
        do {
            guard let engine = model.mailContactsEngine else { throw MobileError.Failure(code: "UNAVAILABLE") }
            let bytes = try await engine.emailAttachmentBytes(emailId: emailId, index: UInt32(index))
            let verified = try await Task.detached { try attachment.verifiedDocument(bytes: bytes) }.value
            guard epoch == model.epoch, !model.concealed else { return }
            document = verified
            exportName = (attachment.filename as NSString).lastPathComponent
            exporting = true
        } catch { model.report(error) }
    }

    private func load() async {
        guard !model.concealed else { return }
        guard let engine = model.mailContactsEngine else { failed = true; return }
        let epoch = model.epoch
        failed = false
        do {
            // What was read ahead shows first; this read brings its current state.
            if detail == nil {
                let ahead = await model.mailAhead.arriving(emailId)
                guard epoch == model.epoch, !model.concealed, !Task.isCancelled else { return }
                detail = ahead
            }
            let loaded = try await model.readEmail(emailId, allowRemoteImages: allowRemoteImages)
            guard epoch == model.epoch, !model.concealed, !Task.isCancelled else { return }
            detail = loaded
            let wanted = Array(Set(([loaded.summary.senderAccount].compactMap { $0 } + loaded.summary.to + loaded.cc + loaded.bcc)
                .filter(validMessageAccount)
                .map { $0.lowercased() }))
            let resolved = wanted.isEmpty ? [:] : ((try? await engine.contactMailHandles(accounts: wanted)) ?? [:])
            guard epoch == model.epoch, !model.concealed, !Task.isCancelled else { return }
            contactRecipients = resolved
            if !automaticallyMarked && !loaded.summary.read && loaded.summary.canMarkRead && loaded.summary.folder == "inbox" {
                automaticallyMarked = true
                _ = try await engine.emailMark(emailId: emailId, folder: nil, read: true, starred: nil)
                model.requestMailWork()
                guard epoch == model.epoch, !model.concealed, !Task.isCancelled else { return }
                detail?.summary.read = true
                await onChanged()
                await model.notifications.refresh(model)
            }
            if !Task.isCancelled && !model.concealed && !loaded.summary.legacy && ["inbox", "sent", "archive"].contains(loaded.summary.folder) {
                await loadThread()
            }
        } catch {
            if epoch == model.epoch, !model.concealed, !Task.isCancelled {
                if detail == nil {
                    failed = true
                    if case MobileError.Failure(let code) = error, code == "EMAIL_BODY_EVICTED" {
                        model.notice = CoreErrorMessage.message(error)
                    }
                } else { allowRemoteImages = false; model.report(error) }
            }
        }
    }

    private func mark(folder: String?, read: Bool?, starred: Bool?) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        do {
            // The mark commits locally; what follows must not swallow the next one.
            do {
                defer { busy = false }
                _ = try await engine.emailMark(emailId: emailId, folder: folder, read: read, starred: starred)
            }
            model.requestMailWork()
            automaticallyMarked = true
            if folder != nil || read == false {
                if model.route.message == "email:" + anchor { model.route.message = nil }
            } else { await load() }
            await onChanged()
            await model.notifications.refresh(model)
        } catch {
            model.report(error)
        }
    }

    private func decideScreener(_ decision: String, allowSender: Bool) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailScreenerDecide(emailId: emailId, decision: decision, allowSender: allowSender)
            model.route.message = nil
            if allowSender || decision == "block" { model.noteContactsChanged() }
            model.notice = decision == "delete" ? String(localized: "Email deleted") : String(localized: "Saved")
            await onChanged()
            await model.notifications.refresh(model)
        } catch {
            model.report(error)
        }
    }
}

struct EmailDraft: Equatable, Codable {
    var fromAddress = ""
    var toText = ""
    var ccText = ""
    var bccText = ""
    var subject = ""
    var bodyText = ""
    var bodyFormat = "plain"
    var attachments: [EmailComposeLibraryAttachment] = []
    var cloudExpiryDays = 7
    var uncertain = false

    static func addresses(_ text: String) -> [String] {
        text.components(separatedBy: CharacterSet(charactersIn: ",;，；、\n"))
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }.filter { !$0.isEmpty }
    }

    static func appendRecipient(_ current: String, picked: String, replacing accountId: String? = nil) -> String {
        var items = addresses(current)
        if let index = items.firstIndex(where: { $0.caseInsensitiveCompare(picked) == .orderedSame }) {
            items[index] = picked
            if let accountId, accountId.caseInsensitiveCompare(picked) != .orderedSame {
                items.removeAll { $0.caseInsensitiveCompare(accountId) == .orderedSame }
            }
            return items.joined(separator: ", ")
        }
        if let accountId,
           let index = items.firstIndex(where: { $0.caseInsensitiveCompare(accountId) == .orderedSame }) {
            items[index] = picked
        } else {
            items.append(picked)
        }
        return items.joined(separator: ", ")
    }

    static func preferredRecipients(_ raw: String, handles: [String: String]) -> String {
        guard !handles.isEmpty else { return raw }
        return addresses(raw)
            .map { handles[$0.lowercased()] ?? $0 }
            .joined(separator: ", ")
    }

    static func replyIdentity(_ raw: String) -> String {
        let parts = raw.lowercased().split(separator: "@", omittingEmptySubsequences: false)
        guard parts.count == 2, !parts[0].isEmpty, !parts[1].isEmpty else { return "" }
        if parts[1] == "dmsg.net", let base = parts[0].split(separator: "+").first,
           base.contains("-") || base.contains(".") { return "\(base)@dmsg.net" }
        return raw.lowercased()
    }

    static func privacyAlias(_ address: String) -> Bool {
        guard address.hasSuffix("@dmsg.net") else { return false }
        let base = address.dropLast("@dmsg.net".count).prefix { $0 != "+" }
        return base.contains("-") || base.contains(".")
    }

    func external(_ raw: String) -> Bool {
        let address = raw.lowercased()
        guard !address.hasPrefix("@"), address.contains("@") else { return false }
        return !address.hasSuffix("@dmsg.net") || Self.privacyAlias(address) || Self.privacyAlias(fromAddress)
    }
}

extension EmailDraft {
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        fromAddress = try c.decode(String.self, forKey: .fromAddress)
        toText = try c.decode(String.self, forKey: .toText)
        ccText = try c.decode(String.self, forKey: .ccText)
        bccText = try c.decode(String.self, forKey: .bccText)
        subject = try c.decode(String.self, forKey: .subject)
        bodyText = try c.decode(String.self, forKey: .bodyText)
        bodyFormat = normalizeEmailBodyFormat(try c.decodeIfPresent(String.self, forKey: .bodyFormat))
        attachments = try c.decode([EmailComposeLibraryAttachment].self, forKey: .attachments)
        cloudExpiryDays = try c.decode(Int.self, forKey: .cloudExpiryDays)
        uncertain = try c.decode(Bool.self, forKey: .uncertain)
    }
}

struct EmailComposition: Identifiable, Equatable, Codable {
    var initialTo = ""
    var contactAccountId: String? = nil
    var initialCc = ""
    var initialFrom = ""
    var initialSubject = ""
    var initialBody = ""
    var legacyDraftID: String?
    var replyDraftID: String? = nil
    var inReplyTo: String? = nil
    var threadId: String? = nil
    var id: String { legacyDraftID.map { "legacy:" + $0 } ?? replyDraftID.map { "reply:" + $0 } ?? "to:" + (contactAccountId ?? initialTo) }
}

struct EmailComposeSheet: View {
    let composition: EmailComposition

    @Environment(SessionModel.self) private var model
    @Environment(\.dynamicTypeSize) private var typeSize
    @FocusState private var focusedField: RecipientField?
    @State private var workspace: UInt64?
    @State private var fromChoices: [String] = []
    @State private var outboundAllowed: Bool?
    @State private var choicesDisplay = DisplayLoad()
    @State private var choicesFailed = false
    @State private var showCcBcc = false
    @State private var previewingBody = false
    @State private var bodySelection: NSRange?
    @State private var renderedBody: (source: String, result: Result<String, Error>)?
    @State private var lastHtmlBytes = 0
    @State private var discarding = false
    @State private var pickingAttachment = false
    @State private var pickingTarget: RecipientField?
    private enum SendConfirmation { case plaintext, expiredPqmail }
    @State private var sendConfirmation: SendConfirmation?
    @State private var pendingPlaintextRecipients: [String] = []
    @State private var pendingExpiredPqmailRecipients: [String] = []
    @State private var conflictedPqmailRecipients: [String] = []
    @State private var confirmingConflictForget = false
    /// The expired-key dialog only covers its own recipients; others still need the plaintext one.
    @State private var expiredKeysForgotten = false
    @State private var deliveryPlanId: String?
    @State private var sending = false
    @State private var failure: String?

    enum RecipientField: String, Identifiable {
        case to, cc, bcc
        var id: String { rawValue }
    }

    private var draftKey: String { composition.id }
    private var initialDraft: EmailDraft {
        EmailDraft(fromAddress: EmailDraft.replyIdentity(composition.initialFrom), toText: composition.initialTo, ccText: composition.initialCc, subject: composition.initialSubject, bodyText: composition.initialBody)
    }
    private var draft: EmailDraft {
        get { model.mailEditor.draft(draftKey) ?? initialDraft }
        nonmutating set {
            guard workspace == model.viewGeneration, model.mailEditor.active?.id == draftKey else { return }
            model.mailEditor.edit(newValue == initialDraft ? nil : newValue, id: draftKey, model: model)
        }
    }
    private var fields: Binding<EmailDraft> { Binding(get: { draft }, set: { draft = $0 }) }
    private var dirty: Bool { workspace != nil && draft != initialDraft }
    private var toList: [String] { EmailDraft.addresses(draft.toText) }
    private var ccList: [String] { EmailDraft.addresses(draft.ccText) }
    private var bccList: [String] { EmailDraft.addresses(draft.bccText) }
    private var allRecipients: [String] { toList + ccList + bccList }
    private var externalCount: Int { allRecipients.filter(draft.external).count }
    private var invalidAddress: Bool {
        allRecipients.contains { !validEmailRecipient($0) }
    }
    private var incompatibleAlias: Bool {
        EmailDraft.privacyAlias(draft.fromAddress) && allRecipients.contains { !draft.external($0) }
    }
    private var externalBlockedByPlan: Bool {
        outboundAllowed == false && externalCount > 0
    }
    private var availableFrom: Bool { draft.fromAddress.isEmpty || fromChoices.contains(draft.fromAddress) }
    private var markdownSource: String? {
        draft.bodyFormat == "markdown" && (previewingBody || !draft.attachments.isEmpty) ? draft.bodyText : nil
    }
    private var markdownResult: Result<String, Error>? {
        guard let renderedBody, renderedBody.source == markdownSource else { return nil }
        return renderedBody.result
    }
    private var markdownFailed: Bool {
        if case .failure = markdownResult { return true }
        return false
    }
    private var attachmentPlan: EmailAttachmentPlan {
        let bodyBytes = draft.bodyText.utf8.count
        let htmlBytes = draft.bodyFormat == "markdown"
            ? ((try? markdownResult?.get())?.utf8.count ?? (lastHtmlBytes > 0 ? lastHtmlBytes : bodyBytes))
            : 0
        return classifyEmailComposeAttachments(
            draft.attachments,
            basePayloadBytes: draft.subject.utf8.count + bodyBytes + htmlBytes,
            hasExternal: externalCount > 0
        )
    }
    private var canSend: Bool {
        workspace != nil && !markdownFailed && !sending && !draft.uncertain && availableFrom && !incompatibleAlias && !invalidAddress && !externalBlockedByPlan
            && !toList.isEmpty
            && allRecipients.count <= 20
            && attachmentPlan.oversized.isEmpty
            && (!draft.subject.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || !draft.bodyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || !draft.attachments.isEmpty)
    }

    var body: some View {
        List {
            composerRows.plainListRows()
        }
        .listStyle(.plain)
        .environment(\.defaultMinListRowHeight, 48)
        .disabled(sending)
        .privateScreen(.plain)
        .navigationTitle(Text(composition.inReplyTo == nil ? "New Email" : "Reply"))
        .navigationBarTitleDisplayMode(.large)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel", systemImage: "xmark") { if dirty { discarding = true } else { model.mailEditor.close(model) } }
                    .labelStyle(.iconOnly).disabled(sending)
                    .confirmationDialog("Leave this form?", isPresented: $discarding, titleVisibility: .visible) {
                        Button("Keep draft and leave") { model.mailEditor.edit(draft, id: draftKey, model: model); model.mailEditor.close(model) }
                        Button("Discard draft", role: .destructive) { model.mailEditor.edit(nil, id: draftKey, model: model); model.mailEditor.close(model) }
                        Button("Cancel", role: .cancel) {}
                    }
            }
            ToolbarItemGroup(placement: .primaryAction) {
                Button {
                    let next = draft.bodyFormat == "markdown" ? "plain" : "markdown"
                    draft.bodyFormat = next
                    if next != "markdown" { previewingBody = false }
                } label: {
                    Image(systemName: "textformat")
                        .foregroundStyle(draft.bodyFormat == "markdown" ? Theme.forest : .primary)
                }
                .accessibilityLabel("Rich text")
                .accessibilityAddTraits(draft.bodyFormat == "markdown" ? .isSelected : [])
                .disabled(sending)
                .accessibilityIdentifier("email.compose.format")

                Button("Attach file", systemImage: "paperclip") { pickingAttachment = true }
                    .labelStyle(.iconOnly).disabled(sending).accessibilityIdentifier("email.compose.attach")
            }
            ToolbarItem(placement: .confirmationAction) {
                Button { Task { await send(confirmPlaintext: false, resetExpired: false) } } label: {
                    if sending { ProgressView().accessibilityLabel("Sending") }
                    else { Label("Send", systemImage: "arrow.up").labelStyle(.iconOnly) }
                }
                .accessibilityLabel(sending ? Text("Sending") : Text("Send"))
                    .disabled(!canSend)
                    .accessibilityIdentifier("email.compose.send")
                    .confirmationDialog(
                        sendConfirmation == .expiredPqmail
                            ? String(localized: "Expired encryption key")
                            : String(localized: "Send unencrypted copy to some recipients?"),
                        isPresented: Binding(get: { sendConfirmation != nil }, set: { if !$0 { sendConfirmation = nil } }),
                        titleVisibility: .visible
                    ) {
                        if sendConfirmation == .expiredPqmail {
                            Button("Forget key & send standard email", role: .destructive) {
                                if pendingPlaintextRecipients.isEmpty {
                                    Task { await send(confirmPlaintext: true, resetExpired: true) }
                                } else {
                                    expiredKeysForgotten = true
                                    Task {
                                        // Present the next dialog once this one has finished dismissing.
                                        try? await Task.sleep(for: .milliseconds(400))
                                        sendConfirmation = .plaintext
                                    }
                                }
                            }
                            Button("Cancel", role: .cancel) {}
                        } else {
                            Button("Send anyway", role: .destructive) { Task { await send(confirmPlaintext: true, resetExpired: expiredKeysForgotten) } }
                            Button("Cancel", role: .cancel) {}
                        }
                    } message: {
                        if sendConfirmation == .expiredPqmail {
                            Text(verbatim: String(
                                format: NSLocalizedString("The encryption key for %@ has expired and could not be updated automatically. Cancel to wait for a new message from them, or forget the expired key and send as standard email.", comment: ""),
                                pendingExpiredPqmailRecipients.joined(separator: ", ")
                            ))
                        } else {
                            Text(verbatim: String(
                                format: NSLocalizedString("These external recipients do not have a PQMail key and will receive this message over standard SMTP without end-to-end encryption: %@", comment: ""),
                                pendingPlaintextRecipients.joined(separator: ", ")
                            ))
                        }
                    }
            }
        }
        .background(DraftDismissGuard(blocked: dirty || sending) { if !sending { discarding = true } })
        .onChange(of: "\(draft.toText)\u{0}\(draft.ccText)\u{0}\(draft.bccText)\u{0}\(draft.fromAddress)") { _, _ in
            deliveryPlanId = nil
            failure = nil
            if !conflictedPqmailRecipients.isEmpty {
                conflictedPqmailRecipients = []
                confirmingConflictForget = false
            }
        }
        .task(id: "\(previewingBody):\(markdownSource ?? "\u{1}")") {
            guard let source = markdownSource else {
                renderedBody = nil
                if draft.bodyFormat != "markdown" { lastHtmlBytes = 0 }
                return
            }
            if source.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                renderedBody = (source, .success(""))
                lastHtmlBytes = 0
                return
            }
            if !previewingBody {
                try? await Task.sleep(for: .milliseconds(150))
                guard !Task.isCancelled else { return }
            }
            let result = await Task.detached { Result { try renderEmailMarkdown(markdown: source) } }.value
            if !Task.isCancelled {
                renderedBody = (source, result)
                if case .success(let html) = result { lastHtmlBytes = html.utf8.count }
            }
        }
        .onChange(of: draft.bodyFormat) { _, next in
            if next != "markdown" { previewingBody = false }
        }
        .onAppear {
            guard workspace == nil else { return }
            workspace = model.viewGeneration
            showCcBcc = !draft.ccText.isEmpty || !draft.bccText.isEmpty
            if draft == initialDraft && draft.toText.isEmpty { focusedField = .to }
        }
        .task(id: model.concealed) {
            guard !model.concealed else { return }
            await loadFromChoices()
        }
        .sheet(isPresented: $pickingAttachment) {
            NavigationStack {
                AttachmentPicker(
                    folder: "root",
                    use: .attachment,
                    attached: Set(draft.attachments.map(\.file)),
                    cancel: { pickingAttachment = false }
                ) { file in
                    pickingAttachment = false
                    if file.size > emailCloudAttachmentMaxBytes {
                        failure = String(localized: "Files over 100 MiB cannot be shared by link.")
                        return
                    }
                    let next = EmailComposeLibraryAttachment(
                        file: file.id,
                        version: file.current,
                        name: file.name,
                        size: file.size
                    )
                    if !draft.attachments.contains(where: { $0.id == next.id }) {
                        draft.attachments.append(next)
                    }
                }
            }
        }
        .sheet(item: $pickingTarget) { target in
            NavigationStack {
                EmailContactPickerSheet { picked in
                    let append: (String) -> String = { current in
                        EmailDraft.appendRecipient(current, picked: picked.address, replacing: picked.accountId)
                    }
                    switch target {
                    case .to: draft.toText = append(draft.toText)
                    case .cc: draft.ccText = append(draft.ccText)
                    case .bcc: draft.bccText = append(draft.bccText)
                    }
                }
            }
        }
    }

    @ViewBuilder private var composerRows: some View {
        if let failure {
            Section {
                NoticeBar(text: failure)
                if !conflictedPqmailRecipients.isEmpty {
                    Button("Forget encryption key", role: .destructive) {
                        confirmingConflictForget = true
                    }
                    .accessibilityIdentifier("email.compose.forgetConflictKey")
                    .confirmationDialog("Forget conflicting encryption key?", isPresented: $confirmingConflictForget, titleVisibility: .visible) {
                        Button("Forget encryption key", role: .destructive) {
                            Task { await forgetConflictedPqmailPins() }
                        }
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text(verbatim: String(
                            format: NSLocalizedString("The encryption key for %@ changed unexpectedly, which could indicate tampering. Only continue if you verified this change through another channel. This only removes the saved key and does not send your email.", comment: ""),
                            conflictedPqmailRecipients.joined(separator: ", ")
                        ))
                    }
                }
            }
        }
        if draft.uncertain && !sending {
            Section {
                NoticeBar(text: String(localized: "Delivery is unconfirmed. Check Sent before sending again."))
                Button("Check Sent") {
                    model.mailEditor.edit(draft, id: draftKey, model: model)
                    model.route.messagesMode = .email
                    model.route.emailFolder = .sent
                    model.route.message = nil
                    model.selectedTab = .messages
                    model.mailEditor.close(model)
                }
                Button("I checked Sent") { draft.uncertain = false }
            }
        }
        Section {
            recipientField("To", text: fields.toText, field: .to)
            DisclosureGroup(isExpanded: $showCcBcc) {
                recipientField("Cc", text: fields.ccText, field: .cc)
                recipientField("Bcc", text: fields.bccText, field: .bcc)
                Picker("Sender", selection: fields.fromAddress) {
                    Text("Account").tag("")
                    if !availableFrom { Text(verbatim: draft.fromAddress).tag(draft.fromAddress) }
                    ForEach(fromChoices, id: \.self) { Text(verbatim: $0).tag($0) }
                }
                if !availableFrom { Text("Choose an available sender to reply.").rowSubtitle() }
            } label: {
                let layout = typeSize.isAccessibilitySize
                    ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
                    : AnyLayout(HStackLayout(spacing: 6))
                layout {
                    Text("Cc") + Text(verbatim: " / ") + Text("Bcc")
                    if !typeSize.isAccessibilitySize { Spacer(minLength: 8) }
                    (Text("Sender") + Text(verbatim: " · ") + Text(draft.fromAddress.isEmpty ? String(localized: "Account") : draft.fromAddress))
                        .lineLimit(typeSize.isAccessibilitySize ? nil : 1).truncationMode(.middle)
                }.foregroundStyle(.secondary)
            }.accessibilityIdentifier("email.compose.headers")
            if choicesFailed { SettingsLoadStatus(loading: false, failed: true) { Task { await loadFromChoices() } } }
            HStack(alignment: .top) {
                Text("Subject").foregroundStyle(.secondary)
                TextField("Subject", text: fields.subject, prompt: Text(verbatim: ""), axis: .vertical)
                    .fixedSize(horizontal: false, vertical: true)
                    .accessibilityIdentifier("email.compose.subject")
            }
        } footer: {
            if allRecipients.count > 20 {
                Text("A single email supports at most 20 recipients.")
                    .foregroundStyle(.red)
            } else if invalidAddress {
                Text("Enter a valid email address, @handle, or account ID.").foregroundStyle(.red)
            } else if incompatibleAlias {
                Text("Use an email address for each recipient when sending from a privacy alias.")
            } else if externalBlockedByPlan {
                Text("Sending to external email addresses requires a paid plan. You can still email dMsg users by @handle or account ID.")
                    .foregroundStyle(.red)
            } else if externalCount > 0 {
                Text("External recipients receive this message by email (SMTP).")
            } else if !allRecipients.isEmpty {
                Text("dMsg checks recipient keys before sending.")
                    .foregroundStyle(Theme.forest)
            }
        }
        .listRowInsets(EdgeInsets(top: 0, leading: 18, bottom: 0, trailing: 18))
        Section {
            if draft.bodyFormat == "markdown" {
                Picker("Rich text", selection: $previewingBody) {
                    Text("Edit").tag(false)
                    Text("Preview").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .accessibilityIdentifier("email.compose.mode")
                .listRowSeparator(.hidden)

                if !previewingBody {
                    ScrollView(.horizontal, showsIndicators: false) {
                        HStack(spacing: 4) {
                            ForEach(EmailFormatAction.allCases) { action in
                                Button {
                                    let body = draft.bodyText
                                    let range = bodySelection ?? NSRange(location: body.utf16.count, length: 0)
                                    let updated = applyEmailMarkdown(body, startUTF16: range.location,
                                                                    endUTF16: NSMaxRange(range), action: action)
                                    draft.bodyText = updated.text
                                    bodySelection = NSRange(location: updated.startUTF16,
                                                            length: updated.endUTF16 - updated.startUTF16)
                                } label: {
                                    Image(systemName: action.systemImage)
                                        .frame(minWidth: 36, minHeight: 36)
                                        .contentShape(Rectangle())
                                }
                                .buttonStyle(.borderless)
                                .accessibilityLabel(action.labelKey)
                                .accessibilityIdentifier(action.accessibilityId)
                            }
                        }
                    }
                    .accessibilityIdentifier("email.compose.formatToolbar")
                    .listRowSeparator(.hidden)
                }
            }
            if case .failure(let error) = markdownResult {
                NoticeBar(text: emailSendFailure(error))
            }
            if draft.bodyFormat == "markdown" && previewingBody {
                if !markdownFailed {
                    if draft.bodyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        Text("Nothing to preview yet.")
                            .foregroundStyle(.secondary)
                            .frame(minHeight: 220, alignment: .topLeading)
                            .accessibilityIdentifier("email.compose.preview")
                            .listRowSeparator(.hidden)
                    } else if case .success(let html) = markdownResult {
                        MailHTMLView(html: html)
                            .frame(maxWidth: .infinity, minHeight: 260, idealHeight: 280)
                            .accessibilityIdentifier("email.compose.preview")
                            .listRowSeparator(.hidden)
                    } else if markdownResult == nil {
                        ProgressView()
                    }
                }
            } else {
                EmailBodyEditor(text: fields.bodyText, selection: $bodySelection)
                    .frame(minHeight: 220, alignment: .topLeading)
                    .listRowSeparator(.hidden)
            }
        }
        if !draft.attachments.isEmpty {
            Section {
                ForEach(Array(draft.attachments.enumerated()), id: \.element.id) { idx, att in
                    let isCloud = idx < attachmentPlan.modes.count && attachmentPlan.modes[idx] == .cloud
                    HStack(spacing: 8) {
                        Image(systemName: isCloud ? "link" : "paperclip")
                            .foregroundStyle(Theme.forest)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(verbatim: att.name)
                                .font(.body)
                                .lineLimit(1)
                            HStack(spacing: 6) {
                                Text(verbatim: formatEmailBytes(att.size))
                                    .font(.footnote)
                                    .foregroundStyle(.secondary)
                                if isCloud {
                                    Text("Encrypted cloud link")
                                        .font(.caption2.weight(.medium))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(Theme.fill, in: Capsule())
                                        .foregroundStyle(Theme.forest)
                                }
                            }
                        }
                        Spacer(minLength: 4)
                        Button(role: .destructive) {
                            draft.attachments.removeAll { $0.id == att.id }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Remove")
                    }
                }
                if attachmentPlan.cloudCount > 0 {
                    Picker("Expires after", selection: fields.cloudExpiryDays) {
                        Text("1 day").tag(1)
                        Text("7 days").tag(7)
                        Text("30 days").tag(30)
                    }
                }
            } header: { Text("Attachments") } footer: {
                Text("Files that exceed the message limit are sent as encrypted links. Maximum file size is 100 MiB.")
            }
        }
    }

    private func recipientField(_ title: LocalizedStringKey, text: Binding<String>, field: RecipientField) -> some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 0))
            : AnyLayout(HStackLayout(spacing: 8))
        let picker = Button { pickingTarget = field } label: {
            Image(systemName: "plus.circle.fill").font(.title3)
                .frame(minWidth: 44, minHeight: 44).contentShape(Rectangle())
        }
        .buttonStyle(.borderless)
        .accessibilityLabel(Text("Pick from contacts") + Text(verbatim: " · ") + Text(title))
        .accessibilityIdentifier("email.compose.pick." + field.rawValue)
        return layout {
            if typeSize.isAccessibilitySize {
                HStack { Text(title).foregroundStyle(.secondary); Spacer(); picker }
            } else { Text(title).foregroundStyle(.secondary) }
            TextField(title, text: text, prompt: Text(verbatim: ""), axis: .vertical)
                .keyboardType(.emailAddress).textInputAutocapitalization(.never).autocorrectionDisabled()
                .environment(\.layoutDirection, .leftToRight)
                .focused($focusedField, equals: field)
                .accessibilityLabel(title).accessibilityIdentifier("email.compose." + field.rawValue)
            if !typeSize.isAccessibilitySize { picker }
        }
    }

    private func loadFromChoices() async {
        guard let engine = model.mailContactsEngine else { return }
        choicesFailed = false
        if model.engine != nil && !model.uiTesting {
            await choicesDisplay.load(model, kind: "email-settings", force: choicesDisplay.failed) { (settings: EmailSettingsData) in
                applyChoices(settings)
            }
            choicesFailed = choicesDisplay.failed
            return
        }
        do {
            let settings: EmailSettingsData = try await model.decodeInBackground(try await engine.emailSettingsGet())
            guard !Task.isCancelled, workspace == model.viewGeneration else { return }
            applyChoices(settings)
        } catch { choicesFailed = true }
    }

    private func applyChoices(_ settings: EmailSettingsData) {
        var list: [String] = []
        let original = initialDraft.fromAddress
        if original.hasSuffix("@dmsg.net"), !EmailDraft.privacyAlias(original) { list.append(original) }
        outboundAllowed = settings.outboundAllowed
        for a in settings.aliases where a.status == "active" && a.outboundEnabled {
            list.append("\(a.aliasNorm)@dmsg.net")
        }
        var seenDomains: Set<String> = []
        for d in settings.domains where d.status == "active_full" && d.outboundEnabled && d.reputationSuspended != true {
            let senders = d.senders.isEmpty ? ["me"] : d.senders
            for s in senders {
                let addr = "\(s)@\(d.domainNorm)"
                if seenDomains.insert(addr).inserted { list.append(addr) }
            }
        }
        for b in settings.domainBindings ?? [] where b.outboundEnabled && b.reputationSuspended != true {
            for p in b.prefixes where p.status == "active" {
                let addr = "\(p.localPart)@\(b.domainNorm)"
                if seenDomains.insert(addr).inserted { list.append(addr) }
            }
        }
        fromChoices = list
    }

    private func forgetConflictedPqmailPins() async {
        guard let engine = model.mailContactsEngine, !conflictedPqmailRecipients.isEmpty else { return }
        let epoch = model.epoch
        let targets = conflictedPqmailRecipients
        sending = true
        defer { sending = false }
        do {
            for address in targets {
                _ = try await engine.emailPqmailForgetPin(address: address)
                guard workspace == model.viewGeneration, epoch == model.epoch, !model.concealed else { return }
            }
            conflictedPqmailRecipients = []
            failure = nil
            model.notice = String(localized: "Encryption key removed")
        } catch {
            guard workspace == model.viewGeneration else { return }
            failure = CoreErrorMessage.message(error)
        }
    }

    private func send(confirmPlaintext: Bool, resetExpired: Bool) async {
        guard let engine = model.mailContactsEngine, canSend else { return }
        let epoch = model.epoch
        var submitted = false
        sending = true
        failure = nil
        conflictedPqmailRecipients = []
        confirmingConflictForget = false
        defer { sending = false }
        var payload = EmailComposePayload(
            fromAddress: draft.fromAddress.isEmpty ? nil : draft.fromAddress,
            to: toList,
            cc: ccList,
            bcc: bccList,
            subject: draft.subject.trimmingCharacters(in: .whitespacesAndNewlines),
            text: draft.bodyText,
            bodyFormat: draft.bodyFormat,
            libraryAttachments: draft.attachments.map {
                EmailComposeLibraryAttachmentPayload(file: $0.file, version: $0.version.isEmpty ? nil : $0.version)
            },
            cloudAttachmentExpiresInMs: attachmentPlan.cloudCount > 0
                ? UInt64(draft.cloudExpiryDays) * 86_400_000
                : nil,
            inReplyTo: composition.inReplyTo,
            threadId: composition.threadId,
            confirmSafetyWarnings: false,
            confirmPlaintextRecipients: confirmPlaintext,
            resetExpiredPqmailPins: resetExpired,
            deliveryPlanId: deliveryPlanId
        )
        do {
            let json = try encodeEmailCompose(payload)
            if !confirmPlaintext && !resetExpired {
                expiredKeysForgotten = false
                let snapshot = try await engine.emailPlanSendJson(inputJson: json)
                guard workspace == model.viewGeneration, epoch == model.epoch, !model.concealed else { return }
                let plan: EmailDeliveryPlan = try model.decode(snapshot)
                deliveryPlanId = plan.deliveryPlanId
                payload.deliveryPlanId = plan.deliveryPlanId
                if !plan.conflictedPqmail.isEmpty {
                    conflictedPqmailRecipients = plan.conflictedPqmail
                    failure = String(
                        format: NSLocalizedString("The encryption key for %@ changed unexpectedly. Sending is blocked to protect against tampering. Verify the change out of band before forgetting the saved key.", comment: ""),
                        plan.conflictedPqmail.joined(separator: ", ")
                    )
                    return
                }
                if !plan.expiredPqmail.isEmpty {
                    pendingExpiredPqmailRecipients = plan.expiredPqmail
                    pendingPlaintextRecipients = plan.requiresPlaintextConfirmation ? plan.plaintextSmtp : []
                    sendConfirmation = .expiredPqmail
                    return
                }
                if plan.requiresPlaintextConfirmation {
                    pendingPlaintextRecipients = plan.plaintextSmtp
                    sendConfirmation = .plaintext
                    return
                }
            }
            if !model.uiTesting, let core = model.engine, model.emailCounts?.automation?.send == true,
               !confirmPlaintext, !payload.confirmSafetyWarnings, draft.fromAddress.isEmpty, toList.count == 1,
               ccList.isEmpty, bccList.isEmpty, !resetExpired, payload.cloudAttachmentExpiresInMs == nil,
               draft.attachments.allSatisfy({ !$0.version.isEmpty }),
               try await core.emailCanQueue(inputJson: encodeEmailCompose(payload)) {
                guard workspace == model.viewGeneration, epoch == model.epoch, !model.concealed else { return }
                model.mailEditor.edit(draft, id: draftKey, model: model)
                try await model.mailEditor.queue(model, id: draftKey, input: try encodeEmailCompose(payload))
                guard workspace == model.viewGeneration, !model.concealed else { return }
                model.notice = String(localized: "Waiting to sync")
                model.emailRevision &+= 1
                model.requestMailWork()
                return
            }
            guard workspace == model.viewGeneration, epoch == model.epoch, !model.concealed else { return }
            draft.uncertain = true
            try await model.mailEditor.flush(model)
            guard workspace == model.viewGeneration else { return }
            guard epoch == model.epoch, !model.concealed else { draft.uncertain = false; return }
            submitted = true
            let sent = try await engine.emailSendJson(inputJson: try encodeEmailCompose(payload))
            // The Sent copy follows by itself.
            model.requestMailWork()
            guard workspace == model.viewGeneration else { return }
            model.mailEditor.edit(nil, id: draftKey, model: model)
            let result: EmailSendResult? = try? model.decode(sent)
            let missed = result?.missed ?? []
            // Name the dMsg recipients who refused the mail that went out.
            model.notice = result?.pending == true ? String(localized: "Waiting to sync")
                : missed.isEmpty ? String(localized: "Email sent") : partlyDelivered(missed)
            model.mailEditor.close(model)
            model.emailRevision &+= 1
        } catch {
            guard workspace == model.viewGeneration else { return }
            if submitted && (epoch != model.epoch || model.concealed || Task.isCancelled) { return }
            draft.uncertain = false
            if case MobileError.Failure(let code) = error, ["EXECUTION_UNKNOWN", "RESULT_EXPIRED", "PENDING"].contains(code) {
                draft.uncertain = true
                if submitted { model.requestMailWork() }
            } else {
                if case MobileError.Failure("EMAIL_SENDER_REQUIRED") = error, !fromChoices.isEmpty {
                    showCcBcc = true
                }
                failure = emailSendFailure(error)
            }
        }
    }
}

func validEmailHandle(_ value: String) -> Bool {
    let bytes = value.utf8
    guard !bytes.isEmpty, bytes.count <= 19, let first = bytes.first, first != 95 else { return false }
    return bytes.allSatisfy {
        (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) || $0 == 95
    }
}

func validEmailRecipient(_ value: String) -> Bool {
    if value.hasPrefix("@") {
        return validEmailHandle(String(value.dropFirst()))
    }
    if value.contains("@") {
        guard validContactEmail(value) else { return false }
        let lower = value.lowercased()
        if lower.hasSuffix("@dmsg.net") {
            let local = lower.dropLast("@dmsg.net".count)
            let base = String(local.prefix { $0 != "+" })
            if !base.contains("-") && !base.contains(".") {
                return validMessageAccount(base) || validEmailHandle(base)
            }
        }
        return true
    }
    return validMessageAccount(value.lowercased())
}

private func partlyDelivered(_ recipients: [String]) -> String {
    String(localized: "Sent, but not delivered to \(recipients.formatted(.list(type: .and))).")
}

@MainActor
func emailSendFailure(_ error: Error) -> String {
    CoreErrorMessage.message(error, context: .email)
}

private struct EmailContactPickerSheet: View {
    let onPick: (ContactMailTarget) -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var hits: [ContactSearchHitData] = []
    @State private var loading = true
    @State private var failed = false
    @State private var projection: ContactProjectionData?

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
            } else if loading && hits.isEmpty {
                LoadingRow()
            } else if hits.isEmpty {
                ContentUnavailableView {
                    Label("No matching contacts", glyph: .profile)
                }
            } else {
                ForEach(hits) { hit in
                    let rec = hit.entry.record
                    let addresses = rec.mailTargets(projection: projection)
                    if addresses.count > 1 {
                        DisclosureGroup {
                            ForEach(addresses, id: \.address) { target in
                                Button { pick(target) } label: {
                                    Text(verbatim: target.address)
                                        .environment(\.layoutDirection, .leftToRight)
                                }
                            }
                        } label: { person(rec, id: hit.id) }
                    } else if let target = addresses.first {
                        Button { pick(target) } label: { person(rec, id: hit.id) }.foregroundStyle(.primary)
                    }
                }
            }
        }
        .privateScreen(.plain)
        .navigationTitle("Pick from contacts")
        .navigationBarTitleDisplayMode(.inline)
        .searchable(text: $query, prompt: "Search contacts")
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
        }
        .task(id: "\(query):\(model.epoch):\(model.concealed)") {
            if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                do { try await Task.sleep(for: .milliseconds(180)) } catch { return }
            }
            await load()
        }
    }

    private func person(_ record: ContactRecordData, id: String) -> some View {
        HStack(spacing: 10) {
            Avatar(record.effectiveName, seed: record.dmsg?.accountId ?? id, kind: .person)
            VStack(alignment: .leading) {
                Text(verbatim: record.effectiveName).font(.body.weight(.medium))
                Text(verbatim: record.subtitle).rowSubtitle()
                    .environment(\.layoutDirection, .leftToRight)
            }
        }
    }

    private func pick(_ target: ContactMailTarget) { onPick(target); dismiss() }

    private func load() async {
        guard let engine = model.mailContactsEngine, !model.concealed else { return }
        let request = query
        let epoch = model.epoch
        loading = true
        failed = false
        hits = []
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.contactProjectionStatus())
            let all: [ContactSearchHitData] = try await model.decodeInBackground(
                try await engine.contactsSearch(query: request, filterKind: "all", group: nil, limit: 50))
            guard request == query, epoch == model.epoch, !Task.isCancelled else { return }
            projection = env.projection
            hits = all.filter { !$0.entry.record.mailTargets(projection: env.projection).isEmpty }
            loading = false
        } catch {
            if request == query, epoch == model.epoch, !Task.isCancelled { failed = true; loading = false }
        }
    }
}
