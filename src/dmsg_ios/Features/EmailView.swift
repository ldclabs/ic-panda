import SwiftUI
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
}

struct EmailSummaryData: Decodable, Equatable, Identifiable, Sendable {
    let emailId: String
    let threadId: String?
    let folder: String
    let from: String
    let mailFrom: String?
    let senderAccount: String?
    let to: [String]
    let rcptTo: String?
    let subject: String
    let snippet: String
    let dateMs: UInt64
    let read: Bool
    let starred: Bool
    let hasAttachments: Bool
    let securityTier: String
    let signatureVerified: Bool
    let postQuantumSigned: Bool
    let dmarcPass: Bool?
    let spoofWarnings: [EmailSpoofWarningData]
    let legacyBodyUnrecoverable: Bool
    let bytes: UInt64
    var id: String { emailId }

    private enum CodingKeys: String, CodingKey {
        case emailId, threadId, folder, from, mailFrom, senderAccount, to, rcptTo
        case subject, snippet, dateMs, read, starred, hasAttachments
        case securityTier, signatureVerified, postQuantumSigned, dmarcPass
        case spoofWarnings, legacyBodyUnrecoverable, bytes
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        emailId = try c.decode(String.self, forKey: .emailId)
        threadId = try c.decodeIfPresent(String.self, forKey: .threadId)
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
    }

    var displaySender: String {
        if folder == "sent" {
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

struct EmailCountsData: Decodable, Equatable, Sendable {
    let inbox: Int
    let inboxUnread: Int
    let screener: Int
    let sent: Int
    let archive: Int
    let trash: Int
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
    let summary: EmailSummaryData
    let cc: [String]
    let bcc: [String]
    let messageId: String?
    let inReplyTo: String?
    let text: String
    let sanitizedHtml: String?
    let blockedRemoteImages: Int
    let attachments: [EmailAttachmentData]
    let cloudAttachments: [EmailCloudAttachmentData]
    let authResults: EmailAuthResults?
    let emailKeyGen: UInt64?

    private enum CodingKeys: String, CodingKey {
        case summary, cc, bcc, messageId, inReplyTo, text, sanitizedHtml
        case blockedRemoteImages, attachments, cloudAttachments, emailKeyGen, authResults
    }

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        summary = try c.decode(EmailSummaryData.self, forKey: .summary)
        cc = try c.decodeIfPresent([String].self, forKey: .cc) ?? []
        bcc = try c.decodeIfPresent([String].self, forKey: .bcc) ?? []
        messageId = try c.decodeIfPresent(String.self, forKey: .messageId)
        inReplyTo = try c.decodeIfPresent(String.self, forKey: .inReplyTo)
        text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
        sanitizedHtml = try c.decodeIfPresent(String.self, forKey: .sanitizedHtml)
        blockedRemoteImages = try c.decodeIfPresent(Int.self, forKey: .blockedRemoteImages) ?? 0
        attachments = try c.decodeIfPresent([EmailAttachmentData].self, forKey: .attachments) ?? []
        cloudAttachments = try c.decodeIfPresent([EmailCloudAttachmentData].self, forKey: .cloudAttachments) ?? []
        authResults = try c.decodeIfPresent(EmailAuthResults.self, forKey: .authResults)
        emailKeyGen = try c.decodeIfPresent(UInt64.self, forKey: .emailKeyGen)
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

struct EmailComposeLibraryAttachment: Equatable, Identifiable, Sendable {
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
let emailExternalInlineAttachmentLimit: UInt64 = 128 * 1024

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
            && (!hasExternal || nativeRaw + item.size <= emailExternalInlineAttachmentLimit)
        if fitsNative {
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

struct EmailComposePayload: Encodable, Sendable {
    let fromAddress: String?
    let to: [String]
    let cc: [String]
    let bcc: [String]
    let subject: String
    let text: String
    let libraryAttachments: [EmailComposeLibraryAttachmentPayload]
    let cloudAttachmentExpiresInMs: UInt64?
    let inReplyTo: String?
    let threadId: String?
    let confirmSafetyWarnings: Bool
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

    var missed: [String] { (undelivered ?? []).map { $0.name ?? $0.recipient } }
}

private func stripBasicHTML(_ html: String) -> String {
    var out = ""
    var inTag = false
    for ch in html {
        if ch == "<" { inTag = true; continue }
        if ch == ">" { inTag = false; out.append(" "); continue }
        if !inTag { out.append(ch) }
    }
    return out.replacingOccurrences(of: "&nbsp;", with: " ")
        .replacingOccurrences(of: "&amp;", with: "&")
        .replacingOccurrences(of: "&lt;", with: "<")
        .replacingOccurrences(of: "&gt;", with: ">")
        .replacingOccurrences(of: "&quot;", with: "\"")
        .trimmingCharacters(in: .whitespacesAndNewlines)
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
    var selected = false
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize

    var body: some View {
        let sender = item.displaySender
        let header = dynamicTypeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 2))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 8))
        HStack(alignment: .top, spacing: 10) {
            Avatar(sender, seed: item.senderAccount ?? item.from, kind: .person)
            VStack(alignment: .leading, spacing: 2) {
                header {
                    HStack(spacing: 5) {
                        if !item.read {
                            Circle().fill(Theme.forest).frame(width: 6, height: 6).accessibilityHidden(true)
                        }
                        Text(verbatim: sender)
                            .font(item.read ? .body : .body.weight(.semibold))
                            .lineLimit(1)
                    }
                    Spacer(minLength: 4)
                    Text(listDateText(Date(timeIntervalSince1970: Double(item.dateMs) / 1000)))
                        .rowSubtitle()
                        .fixedSize(horizontal: true, vertical: false)
                }
                HStack(spacing: 6) {
                    Text(verbatim: item.displaySubject)
                        .font(item.read ? .subheadline : .subheadline.weight(.medium))
                        .foregroundStyle(selected ? AnyShapeStyle(.primary) : AnyShapeStyle(.primary))
                        .lineLimit(1)
                    if item.securityTier == "legacy_letter" {
                        Text("Legacy")
                            .font(.caption2.weight(.medium))
                            .padding(.horizontal, 5)
                            .padding(.vertical, 2)
                            .background(Theme.fill, in: Capsule())
                            .foregroundStyle(Theme.forest)
                    }
                }
                HStack(spacing: 6) {
                    Text(verbatim: item.legacyBodyUnrecoverable
                         ? String(localized: "Legacy outgoing body unavailable")
                         : (item.snippet.isEmpty ? "—" : item.snippet))
                        .rowSubtitle()
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                    Spacer(minLength: 4)
                    if item.hasAttachments {
                        Image(systemName: "paperclip")
                            .font(.caption2)
                            .foregroundStyle(.secondary)
                    }
                    if item.starred {
                        Image(systemName: "star.fill")
                            .font(.caption2)
                            .foregroundStyle(.orange)
                    }
                    if item.securityTier == "dmsg_e2ee_classic" {
                        Image(systemName: "exclamationmark.triangle")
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

struct EmailDetailView: View {
    let emailId: String
    let onChanged: () async -> Void
    @Environment(SessionModel.self) private var model
    @State private var detail: EmailDetailData?
    @State private var loading = false
    @State private var failed = false
    @State private var busy = false
    @State private var allowRemoteImages = false
    @State private var showSecurityDetails = false
    @State private var replying = false

    private var isLegacy: Bool { emailId.hasPrefix("legacy") }

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
            } else if loading && detail == nil {
                ProgressView("Loading…")
            } else if let detail {
                let summary = detail.summary
                let sec = EmailSecurityDescriptor.forTier(summary.securityTier)

                Section {
                    VStack(alignment: .leading, spacing: 6) {
                        Text(verbatim: summary.displaySubject)
                            .font(.title3.weight(.semibold))
                        HStack(spacing: 8) {
                            Avatar(summary.displaySender, seed: summary.senderAccount ?? summary.from, kind: .person)
                            VStack(alignment: .leading, spacing: 2) {
                                Text(verbatim: summary.displaySender)
                                    .font(.body.weight(.medium))
                                if let rcpt = summary.rcptTo, !rcpt.isEmpty {
                                    Text(verbatim: "→ \(rcpt)")
                                        .font(.footnote.monospaced())
                                        .foregroundStyle(.secondary)
                                        .environment(\.layoutDirection, .leftToRight)
                                }
                                Text(Date(timeIntervalSince1970: Double(summary.dateMs) / 1000), format: .dateTime)
                                    .font(.footnote)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                }

                Section {
                    DisclosureGroup(isExpanded: $showSecurityDetails) {
                        LabeledContent("Signature") {
                            Text(summary.signatureVerified
                                 ? (summary.postQuantumSigned ? "Ed25519 + ML-DSA-65" : "Ed25519")
                                 : String(localized: "Not verified"))
                                .font(.footnote.monospaced())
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
                    } label: {
                        Label(sec.label, systemImage: sec.systemImage)
                            .font(.subheadline.weight(.medium))
                            .foregroundStyle(sec.tint)
                    }
                }

                if !summary.spoofWarnings.isEmpty {
                    Section {
                        NoticeBar(text: String(localized: "Sender authentication or display name looks suspicious. Verify before replying or clicking links."))
                    }
                }

                if summary.folder == "screener" {
                    Section {
                        VStack(alignment: .leading, spacing: 8) {
                            Text("First-time external sender")
                                .font(.headline)
                            Text("Messages in Screener do not use your storage quota and expire after 14 days.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                            SettingsAction("Allow and add contact", systemImage: "checkmark.circle", prominent: true, working: busy) {
                                Task { await decideScreener("allow", allowSender: true) }
                            }
                            SettingsAction("Allow once", systemImage: "tray.and.arrow.down", working: busy) {
                                Task { await decideScreener("allow", allowSender: false) }
                            }
                            SettingsAction("Block globally", systemImage: "hand.raised", role: .destructive, working: busy) {
                                Task { await decideScreener("block", allowSender: false) }
                            }
                        }
                    }
                }

                if detail.blockedRemoteImages > 0 && !allowRemoteImages {
                    Section {
                        NoticeBar(text: String(localized: "Remote images are blocked to protect your IP and privacy."))
                        Button("Load remote images once") {
                            allowRemoteImages = true
                            Task { await load() }
                        }
                    }
                }

                Section {
                    if summary.legacyBodyUnrecoverable {
                        ContentUnavailableView(
                            "Original outgoing body unavailable",
                            systemImage: "tray",
                            description: Text("Legacy outgoing letters only preserved recipient and delivery metadata.")
                        )
                    } else {
                        let readable = !detail.text.isEmpty
                            ? detail.text
                            : (detail.sanitizedHtml.map(stripBasicHTML) ?? "—")
                        Text(verbatim: readable.isEmpty ? "—" : readable)
                            .textSelection(.enabled)
                    }
                }

                if !detail.attachments.isEmpty || !detail.cloudAttachments.isEmpty {
                    Section("Attachments") {
                        ForEach(detail.attachments) { att in
                            LabeledContent {
                                Text(verbatim: formatEmailBytes(att.size))
                                    .font(.footnote)
                                    .foregroundStyle(.secondary)
                            } label: {
                                Label(att.filename, systemImage: "paperclip")
                            }
                        }
                        ForEach(detail.cloudAttachments) { cloud in
                            LabeledContent {
                                Text(verbatim: formatEmailBytes(cloud.size))
                                    .font(.footnote)
                                    .foregroundStyle(.secondary)
                            } label: {
                                Label(cloud.filename, systemImage: "link")
                            }
                        }
                    }
                }

                Section {
                    SettingsAction("Reply", systemImage: "arrowshape.turn.up.left", prominent: true) {
                        replying = true
                    }
                    .accessibilityIdentifier("email.reply")
                }
            }
        }
        .privateScreen()
        .navigationTitle("Email")
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("email.detail")
        .toolbar {
            if let summary = detail?.summary, !isLegacy {
                ToolbarItem(placement: .primaryAction) {
                    Menu("Actions", systemImage: "ellipsis.circle") {
                        Button(LocalizedStringKey(summary.starred ? "Remove star" : "Star"), systemImage: summary.starred ? "star.slash" : "star") {
                            Task { await mark(folder: nil, read: nil, starred: !summary.starred) }
                        }
                        Button(LocalizedStringKey(summary.folder == "archive" ? "Move to Inbox" : "Archive"), systemImage: "archivebox") {
                            Task { await mark(folder: summary.folder == "archive" ? "inbox" : "archive", read: nil, starred: nil) }
                        }
                        Button(LocalizedStringKey(summary.read ? "Mark as unread" : "Mark as read"), systemImage: "envelope.open") {
                            Task { await mark(folder: nil, read: !summary.read, starred: nil) }
                        }
                        Button("Delete", systemImage: "trash", role: .destructive) {
                            Task { await mark(folder: "trash", read: nil, starred: nil) }
                        }
                    }
                    .disabled(busy)
                }
            }
        }
        .task(id: "\(emailId):\(allowRemoteImages):\(model.epoch)") {
            await load()
        }
        .sheet(isPresented: $replying) {
            if let summary = detail?.summary {
                let target = summary.senderAccount ?? summary.mailFrom ?? summary.from
                let subj = summary.subject.lowercased().hasPrefix("re:") ? summary.subject : "Re: \(summary.subject)"
                NavigationStack {
                    EmailComposeSheet(
                        initialTo: target,
                        initialSubject: subj,
                        inReplyTo: detail?.messageId ?? summary.emailId,
                        threadId: summary.threadId ?? summary.emailId
                    ) {
                        await onChanged()
                    }
                }
            }
        }
    }

    private func load() async {
        guard let engine = model.engine, !model.concealed else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        do {
            let loaded: EmailDetailData = try model.decode(
                try await engine.emailGet(emailId: emailId, allowRemoteImages: allowRemoteImages)
            )
            guard epoch == model.epoch else { return }
            detail = loaded
            if !loaded.summary.read && !isLegacy && loaded.summary.folder == "inbox" {
                _ = try? await engine.emailMark(emailId: emailId, folder: nil, read: true, starred: nil)
                await onChanged()
            }
        } catch {
            if epoch == model.epoch { failed = true }
        }
    }

    private func mark(folder: String?, read: Bool?, starred: Bool?) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailMark(emailId: emailId, folder: folder, read: read, starred: starred)
            await load()
            await onChanged()
        } catch {
            model.report(error)
        }
    }

    private func decideScreener(_ decision: String, allowSender: Bool) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailScreenerDecide(emailId: emailId, decision: decision, allowSender: allowSender)
            model.notice = String(localized: "Saved")
            await onChanged()
        } catch {
            model.report(error)
        }
    }
}

struct EmailComposeSheet: View {
    var initialTo = ""
    var initialSubject = ""
    var inReplyTo: String? = nil
    var threadId: String? = nil
    let onSent: () async -> Void

    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var fromAddress = ""
    @State private var fromChoices: [String] = []
    @State private var toText = ""
    @State private var ccText = ""
    @State private var bccText = ""
    @State private var showCcBcc = false
    @State private var subject = ""
    @State private var bodyText = ""
    @State private var attachments: [EmailComposeLibraryAttachment] = []
    @State private var cloudExpiryDays = 7
    @State private var pickingAttachment = false
    @State private var confirmSafety = false
    @State private var pickingTarget: RecipientField?
    @State private var sending = false
    @State private var failure: String?

    enum RecipientField: String, Identifiable {
        case to, cc, bcc
        var id: String { rawValue }
    }

    private func splitList(_ raw: String) -> [String] {
        raw.split(whereSeparator: { $0 == "," || $0 == ";" || $0 == "\n" })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
    }

    private var toList: [String] { splitList(toText) }
    private var ccList: [String] { splitList(ccText) }
    private var bccList: [String] { splitList(bccText) }
    private var allRecipients: [String] { toList + ccList + bccList }
    private var externalCount: Int {
        allRecipients.filter { $0.contains("@") && !$0.lowercased().hasSuffix("@dmsg.net") }.count
    }
    private var attachmentPlan: EmailAttachmentPlan {
        classifyEmailComposeAttachments(
            attachments,
            basePayloadBytes: subject.utf8.count + bodyText.utf8.count,
            hasExternal: externalCount > 0
        )
    }
    private var canSend: Bool {
        !sending
            && !toList.isEmpty
            && allRecipients.count <= 20
            && attachmentPlan.oversized.isEmpty
            && (!subject.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || !bodyText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                || !attachments.isEmpty)
    }

    var body: some View {
        Form {
            if let failure {
                Section {
                    NoticeBar(text: failure)
                    Toggle("Confirm recipient identity warning", isOn: $confirmSafety)
                }
            }
            if !fromChoices.isEmpty {
                Section {
                    Picker("Sender", selection: $fromAddress) {
                        Text("Account").tag("")
                        ForEach(fromChoices, id: \.self) { addr in
                            Text(verbatim: addr).tag(addr)
                        }
                    }
                }
            }
            Section {
                HStack {
                    TextField("To (@handle, account ID, or email)", text: $toText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                        .accessibilityIdentifier("email.compose.to")
                    Button { pickingTarget = .to } label: {
                        Image(systemName: "person.crop.circle.badge.plus")
                    }
                    .accessibilityLabel("Pick from contacts")
                }
                if showCcBcc {
                    HStack {
                        TextField("Cc", text: $ccText)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .environment(\.layoutDirection, .leftToRight)
                        Button { pickingTarget = .cc } label: {
                            Image(systemName: "person.crop.circle.badge.plus")
                        }
                    }
                    HStack {
                        TextField("Bcc", text: $bccText)
                            .textInputAutocapitalization(.never)
                            .autocorrectionDisabled()
                            .environment(\.layoutDirection, .leftToRight)
                        Button { pickingTarget = .bcc } label: {
                            Image(systemName: "person.crop.circle.badge.plus")
                        }
                    }
                } else {
                    Button("Add Cc / Bcc") { showCcBcc = true }
                        .font(.footnote)
                }
            } header: {
                Text("Recipients")
            } footer: {
                if allRecipients.count > 20 {
                    Text("A single email supports at most 20 recipients.")
                        .foregroundStyle(.red)
                } else if externalCount > 0 {
                    Text("External recipients cannot use dMsg post-quantum E2EE and fall back to SMTP TLS unless OpenPGP is configured.")
                } else if !allRecipients.isEmpty {
                    Text("Post-quantum end-to-end encrypted (X-Wing + ML-DSA-65).")
                        .foregroundStyle(Theme.forest)
                }
            }
            Section("Message") {
                TextField("Subject", text: $subject)
                    .accessibilityIdentifier("email.compose.subject")
                TextEditor(text: $bodyText)
                    .frame(minHeight: 160)
                    .accessibilityIdentifier("email.compose.body")
            }
            Section {
                ForEach(Array(attachments.enumerated()), id: \.element.id) { idx, att in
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
                            attachments.removeAll { $0.id == att.id }
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                                .foregroundStyle(.secondary)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Remove")
                    }
                }
                if attachmentPlan.cloudCount > 0 {
                    Picker("Expires after", selection: $cloudExpiryDays) {
                        Text("1 day").tag(1)
                        Text("7 days").tag(7)
                        Text("30 days").tag(30)
                    }
                }
                Button("Attach file", systemImage: "paperclip") {
                    pickingAttachment = true
                }
                .disabled(sending)
                .accessibilityIdentifier("email.compose.attach")
            } header: {
                Text("Attachments")
            } footer: {
                Text("Attachments up to 25 MiB inline; larger files use encrypted cloud links.")
            }
        }
        .privateScreen()
        .navigationTitle("New Email")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Send") { Task { await send() } }
                    .disabled(!canSend)
                    .accessibilityIdentifier("email.compose.send")
            }
        }
        .onAppear {
            if toText.isEmpty && !initialTo.isEmpty { toText = initialTo }
            if subject.isEmpty && !initialSubject.isEmpty { subject = initialSubject }
        }
        .task {
            await loadFromChoices()
        }
        .sheet(isPresented: $pickingAttachment) {
            NavigationStack {
                AttachmentPicker(
                    folder: "root",
                    use: .attachment,
                    attached: Set(attachments.map(\.file)),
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
                    if !attachments.contains(where: { $0.id == next.id }) {
                        attachments.append(next)
                    }
                }
            }
        }
        .sheet(item: $pickingTarget) { target in
            NavigationStack {
                EmailContactPickerSheet { picked in
                    let append: (String) -> String = { current in
                        var items = splitList(current)
                        if !items.contains(picked) { items.append(picked) }
                        return items.joined(separator: ", ")
                    }
                    switch target {
                    case .to: toText = append(toText)
                    case .cc: ccText = append(ccText)
                    case .bcc: bccText = append(bccText)
                    }
                }
            }
        }
    }

    private func loadFromChoices() async {
        guard let engine = model.engine else { return }
        if let settings: EmailSettingsData = try? await model.decodeInBackground(try await engine.emailSettingsGet()) {
            var list: [String] = []
            for a in settings.aliases where a.status == "active" && a.outboundEnabled {
                list.append("\(a.aliasNorm)@dmsg.net")
            }
            for d in settings.domains where d.status == "active_full" && d.outboundEnabled {
                let senders = d.senders.isEmpty ? ["me"] : d.senders
                for s in senders { list.append("\(s)@\(d.domainNorm)") }
            }
            fromChoices = list
        }
    }

    private func send() async {
        guard let engine = model.engine, canSend else { return }
        sending = true
        failure = nil
        defer { sending = false }
        let payload = EmailComposePayload(
            fromAddress: fromAddress.isEmpty ? nil : fromAddress,
            to: toList,
            cc: ccList,
            bcc: bccList,
            subject: subject.trimmingCharacters(in: .whitespacesAndNewlines),
            text: bodyText,
            libraryAttachments: attachments.map {
                EmailComposeLibraryAttachmentPayload(file: $0.file, version: $0.version)
            },
            cloudAttachmentExpiresInMs: attachmentPlan.cloudCount > 0
                ? UInt64(cloudExpiryDays) * 86_400_000
                : nil,
            inReplyTo: inReplyTo,
            threadId: threadId,
            confirmSafetyWarnings: confirmSafety
        )
        do {
            let json = try encodeEmailCompose(payload)
            let sent = try await engine.emailSendJson(inputJson: json)
            // The mail went out and sits in Sent; name the dMsg recipients who refused it.
            let result: EmailSendResult? = try? model.decode(sent)
            let missed = result?.missed ?? []
            model.notice = missed.isEmpty
                ? String(localized: "Email sent")
                : String(localized: "Sent, but not delivered to \(missed.formatted(.list(type: .and))).")
            await onSent()
            dismiss()
        } catch {
            failure = error.localizedDescription
        }
    }
}

private struct EmailContactPickerSheet: View {
    let onPick: (String) -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var query = ""
    @State private var hits: [ContactSearchHitData] = []
    @State private var loading = false

    var body: some View {
        List {
            if loading && hits.isEmpty {
                ProgressView("Loading…")
            } else if hits.isEmpty {
                ContentUnavailableView {
                    Label("No matching contacts", glyph: .profile)
                }
            } else {
                ForEach(hits) { hit in
                    let rec = hit.entry.record
                    if let target = rec.dmsg?.accountId ?? rec.externalEmails.first?.address {
                        Button {
                            onPick(target)
                            dismiss()
                        } label: {
                            HStack(spacing: 10) {
                                Avatar(rec.effectiveName, seed: rec.dmsg?.accountId ?? hit.entry.id, kind: .person)
                                VStack(alignment: .leading, spacing: 2) {
                                    Text(verbatim: rec.effectiveName).font(.body.weight(.medium))
                                    Text(verbatim: rec.subtitle).rowSubtitle().lineLimit(1)
                                }
                            }
                        }
                        .foregroundStyle(.primary)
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
        .task(id: "\(query):\(model.epoch)") {
            await load()
        }
    }

    private func load() async {
        guard let engine = model.engine else { return }
        loading = true
        defer { loading = false }
        do {
            let all: [ContactSearchHitData] = try await model.decodeInBackground(
                try await engine.contactsSearch(query: query, filterKind: "all", group: nil, limit: 50)
            )
            hits = all.filter { !$0.entry.record.blocked }
        } catch {
            hits = []
        }
    }
}
