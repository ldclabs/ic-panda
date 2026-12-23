import Foundation

enum ReminderCategory: String, Codable, CaseIterable {
    case security, action, message, service
    var title: String {
        switch self {
        case .security: String(localized: "Account security")
        case .action: String(localized: "Approvals")
        case .message: NoticeCopy.text("noticeMessages")
        case .service: NoticeCopy.text("noticeServices")
        }
    }
    var bodyKey: String {
        switch self { case .security: "noticeSecurityBody"; case .action: "noticeActionBody"; case .message: "noticeMessageBody"; case .service: "noticeServiceBody" }
    }
}

enum ReminderTarget: Hashable, Codable {
    case channel(String), inbox(String?), email(String?), approval(String), recovery(String), agentMail(String)
    case task(String), plan(String), service(String), wallet(String, String), summary(ReminderCategory)
    private enum Keys: String, CodingKey { case kind, id }
    private struct Wallet: Codable { let wallet: String; let proposal: String }
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        let kind = try c.decode(String.self, forKey: .kind)
        switch kind {
        case "wallet":
            let value = try c.decode(Wallet.self, forKey: .id)
            guard UInt64(value.proposal).map(String.init) == value.proposal else { throw Self.invalid(decoder) }
            self = .wallet(value.wallet, value.proposal)
        case "summary": self = .summary(try c.decode(ReminderCategory.self, forKey: .id))
        case "inbox", "email":
            let id = try c.decodeIfPresent(String.self, forKey: .id)
            if let id, !validHexID(id) { throw Self.invalid(decoder) }
            self = kind == "email" ? .email(id) : .inbox(id)
        default:
            let id = try c.decode(String.self, forKey: .id)
            switch kind {
            case "channel", "approval", "recovery", "plan":
                guard validHexID(id) else { throw Self.invalid(decoder) }
                switch kind { case "channel": self = .channel(id); case "approval": self = .approval(id); case "recovery": self = .recovery(id); default: self = .plan(id) }
            case "agent_mail": guard id.hasPrefix("did:agent:") && id.count <= 256 else { throw Self.invalid(decoder) }; self = .agentMail(id)
            case "task": guard id.hasPrefix("conflicts:") || id.hasPrefix("sync_failed:") else { throw Self.invalid(decoder) }; self = .task(id)
            case "service": guard id.hasPrefix("network:") || id.hasPrefix("registration:") else { throw Self.invalid(decoder) }; self = .service(id)
            default: throw Self.invalid(decoder)
            }
        }
    }
    func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: Keys.self)
        let kind: String, id: String?
        switch self {
        case .channel(let v): kind = "channel"; id = v
        case .inbox(let v): kind = "inbox"; id = v
        case .email(let v): kind = "email"; id = v
        case .approval(let v): kind = "approval"; id = v
        case .recovery(let v): kind = "recovery"; id = v
        case .agentMail(let v): kind = "agent_mail"; id = v
        case .task(let v): kind = "task"; id = v
        case .plan(let v): kind = "plan"; id = v
        case .service(let v): kind = "service"; id = v
        case .summary(let v): kind = "summary"; id = v.rawValue
        case .wallet(let wallet, let proposal):
            try c.encode("wallet", forKey: .kind); try c.encode(Wallet(wallet: wallet, proposal: proposal), forKey: .id); return
        }
        try c.encode(kind, forKey: .kind); try c.encode(id, forKey: .id)
    }
    var category: ReminderCategory {
        switch self {
        case .recovery: .security
        case .approval, .wallet: .action
        case .task, .plan, .service: .service
        case .summary(let category): category
        default: .message
        }
    }
    var symbol: String {
        switch self {
        case .recovery: "shield"
        case .approval, .wallet: "signature"
        case .channel, .inbox, .agentMail: "bubble.left.and.bubble.right"
        case .email: "envelope"
        case .task: "arrow.trianglehead.2.clockwise.rotate.90"
        case .service(let id): id.hasPrefix("network:") ? "wifi.slash" : "bell.badge"
        case .plan: "calendar"
        case .summary: "bell"
        }
    }

    private static func invalid(_ decoder: Decoder) -> DecodingError { .dataCorrupted(.init(codingPath: decoder.codingPath, debugDescription: "Unsupported notification target")) }
}

struct ReminderItem: Decodable, Identifiable, Hashable {
    let id: String; let account: String; let target: ReminderTarget; let version: String
    var syncSeq: String? = nil; var hintId: String? = nil
    let open: Bool; let unread: UInt64?
    let firstAt: UInt64; let updatedAt: UInt64; let deadline: UInt64?
    let stage: UInt8; let snoozedUntil: UInt64?
    var unverified: Bool? = nil
    var isUnverified: Bool { unverified == true }
    var title: String {
        switch target {
        case .recovery: String(localized: "Account recovery is pending")
        case .wallet: String(localized: "Wallet") + " · " + String(localized: "Approvals")
        case .service(let id): id.hasPrefix("network:") ? String(localized: "Sync paused") : String(localized: "Notification connection needs attention")
        case .task(let id): id.hasPrefix("conflicts:") ? String(localized: "Sync conflicts") : String(localized: "Sync paused")
        case .plan: String(localized: "Plan and usage")
        case .email: String(localized: "Email")
        default: target.category.title
        }
    }
    /// What went wrong, where the title alone does not say it.
    var detail: String? {
        guard case .service(let id) = target else { return nil }
        return id.hasPrefix("network:") ? String(localized: "Connection unavailable. Your saved content stays on this device.")
            : String(localized: "Notifications may be delayed. Open dMsg to sync your content.")
    }
    /// What the deadline does: a recovery takes effect, a membership ends, a request closes.
    var deadlineText: String? {
        guard let deadline else { return nil }
        let date = ConversationTimeline.date(deadline).formatted(date: .abbreviated, time: .shortened)
        switch target {
        case .recovery: return String(localized: "Waiting period ends") + " · " + date
        case .plan: return String(localized: "Valid until") + " · " + date
        default: return String(localized: "Due \(date)")
        }
    }
}
struct ReminderPage: Decodable { let items: [ReminderItem]; let next: UInt32? }
struct ReminderCounts: Decodable { let actionable: UInt64; let unread: UInt64; let unverified: Bool }
struct ReminderStatus: Decodable {
    struct Account: Decodable, Identifiable { let account: String; let enabled: Bool; let counts: ReminderCounts; var id: String { account } }
    let counts: ReminderCounts; let accounts: [Account]; let badge: UInt64; let enabled: Bool

    func hasReminders(for account: String?) -> Bool {
        guard let counts = accounts.first(where: { $0.account == account })?.counts else { return false }
        return counts.actionable > 0 || counts.unread > 0 || counts.unverified
    }

    /// Workspace bell shows only unresolved actionable items for the selected account.
    func actionableCount(for account: String?) -> UInt64 {
        accounts.first(where: { $0.account == account })?.counts.actionable ?? 0
    }

    /// Account switcher shows combined actionable and unread counts independent of system badge preference.
    func reminderCount(for account: String) -> UInt64 {
        guard let counts = accounts.first(where: { $0.account == account })?.counts else { return 0 }
        let (total, overflow) = counts.actionable.addingReportingOverflow(counts.unread)
        return overflow ? .max : total
    }
}
struct ReminderPlan: Decodable, Identifiable {
    struct Covered: Decodable { let id: String; let version: String; let stage: UInt8 }
    let systemId: String; let deliveryId: String; let account: String
    let category: ReminderCategory; let target: ReminderTarget; let covered: [Covered]
    let count: UInt64?; let sound: Bool; let inApp: Bool; let update: Bool
    var id: String { deliveryId }
    var body: String { NoticeCopy.text(category != .security && count == nil ? "noticeUpdatesBody" : category.bodyKey) }
}
struct ReminderBatch: Decodable {
    let plans: [ReminderPlan]
    let remove: [String]
    let remoteRemoveBefore: [String: UInt64]?
    let nextDue: UInt64?
}
struct ReminderRoute: Decodable { let account: String; let target: ReminderTarget; let ended: Bool }
struct ReminderEntry: Identifiable { let id = UUID(); var account: String?; var target: ReminderTarget?; var ended = false; var retryRoute: String? }

enum NotificationRoute {
    static func parse(_ value: Any?) -> String? {
        guard let payload = value as? [String: Any], payload["version"] as? Int == 1 else { return nil }
        if let route = payload["route"] as? String {
            // Keep old account-only routes readable during the one-time migration.
            guard route.count == 64 || route.count == 128,
                  route.utf8.allSatisfy({ (48...57).contains($0) || (97...102).contains($0) }) else { return nil }
            return route
        }
        if let local = payload["local"] as? String, validHexID(local) { return "local:" + local }
        return nil
    }
}

struct NoticeCategoryPreference: Codable, Equatable { var enabled: Bool; var sound: Bool }
struct NoticeAccountPreference: Codable, Equatable {
    var revision: UInt64; var enabled: Bool; var categories: [String: NoticeCategoryPreference]
    var agentMail: [String: Bool]; var remoteRevision: UInt64
}
struct NoticeQuietHours: Codable, Equatable { var start: Int; var end: Int; var timezone: String }
struct NoticeGlobalPreference: Codable, Equatable {
    var revision: UInt64; var enabled: Bool; var pausedUntil: UInt64?; var quietHours: NoticeQuietHours?
    var securityException: Bool; var badge: String
}
struct NoticePreferences: Codable, Equatable {
    var global: NoticeGlobalPreference; var account: NoticeAccountPreference?; var accountId: String?
    var remoteSupported: Bool; var globalPendingSync: Bool?; var globalConflict: Bool?; var accountConflict: Bool?
    var registrationRequired: Bool?
    var pending: Bool { globalPendingSync == true || (account.map { $0.revision > $0.remoteRevision } ?? false) }
    var conflict: Bool { globalConflict == true || accountConflict == true }
    /// Security alerts reach this device only with all three switches on.
    var securityAlertsOn: Bool { global.enabled && account?.enabled == true && account?.categories[ReminderCategory.security.rawValue]?.enabled == true }
}

enum NoticeEncoding {
    static func json<T: Encodable>(_ value: T) throws -> String {
        let encoder = JSONEncoder(); encoder.keyEncodingStrategy = .convertToSnakeCase
        return String(decoding: try encoder.encode(value), as: UTF8.self)
    }
}

enum NotificationTime {
    static var now: UInt64 { UInt64(max(0, Date.now.timeIntervalSince1970 * 1000)) }
    static func quietUntil(_ preference: NoticeGlobalPreference, at now: Date = .now) -> UInt64? {
        guard let hours = preference.quietHours, let zone = TimeZone(identifier: hours.timezone), hours.start != hours.end else { return nil }
        var calendar = Calendar(identifier: .gregorian); calendar.timeZone = zone
        // Compare real interval boundaries. During the repeated fall-back hour,
        // wall-clock minutes alone can incorrectly end quiet hours an hour early.
        let today = calendar.startOfDay(for: now)
        for offset in [-1, 0] {
            guard let day = calendar.date(byAdding: .day, value: offset, to: today),
                  let endDay = calendar.date(byAdding: .day, value: hours.end <= hours.start ? 1 : 0, to: day),
                  let start = calendar.nextDate(after: day.addingTimeInterval(-1), matching: DateComponents(hour: hours.start / 60, minute: hours.start % 60, second: 0),
                      matchingPolicy: .nextTimePreservingSmallerComponents, repeatedTimePolicy: .first),
                  let end = calendar.nextDate(after: endDay.addingTimeInterval(-1), matching: DateComponents(hour: hours.end / 60, minute: hours.end % 60, second: 0),
                      matchingPolicy: .nextTimePreservingSmallerComponents, repeatedTimePolicy: .last) else { continue }
            if now >= start && now < end { return UInt64(end.timeIntervalSince1970 * 1000) }
        }
        return nil
    }
    static func tomorrow(_ now: Date = .now, timezone: String? = nil) -> UInt64 {
        var calendar = Calendar(identifier: .gregorian)
        calendar.timeZone = timezone.flatMap(TimeZone.init(identifier:)) ?? .current
        let day = calendar.date(byAdding: .day, value: 1, to: calendar.startOfDay(for: now))!
        return UInt64(calendar.date(bySettingHour: 8, minute: 0, second: 0, of: day)!.timeIntervalSince1970 * 1000)
    }
}

enum NoticeCopy {
    static func text(_ key: String) -> String { Bundle.main.localizedString(forKey: "dmsg." + key, value: fallback[key] ?? key, table: nil) }
    // Kept with the shared desktop notification vocabulary by sync-notifications.mjs.
    static let fallback: [String: String] = [
        "noticeTitle": "To do",
        "noticeSettings": "Notifications",
        "noticeEnable": "System notifications on this device",
        "noticeAccount": "Receive notifications for this account",
        "noticeSound": "Sound",
        "noticeMessages": "Messages",
        "noticeServices": "Sync and membership",
        "noticePause15": "Pause for 15 minutes",
        "noticePauseHour": "Pause for 1 hour",
        "noticePauseTomorrow": "Pause until tomorrow at 08:00",
        "noticeResume": "Resume notifications",
        "noticeQuiet": "Daily quiet hours",
        "noticeFrom": "From",
        "noticeUntil": "Until",
        "noticeZone": "Time zone",
        "noticeSecurityException": "Allow security alerts during quiet hours",
        "noticeBadge": "App icon badge",
        "noticeBadgeAll": "Actions and unread messages",
        "noticeBadgeActions": "Actions only",
        "noticeBadgeOff": "Off",
        "noticeAgent": "Agent Mail alerts",
        "noticeTest": "Test notification",
        "noticeSystem": "Open system settings",
        "noticeManaged": "Managed by the operating system",
        "noticeUnsupported": "Unavailable on this system",
        "noticePending": "Saved here; remote settings pending",
        "noticeRemote": "Remote notification filtering is not available yet",
        "noticeLater": "Remind me later",
        "noticeUnsnooze": "Cancel later reminder",
        "noticeLate": "This time is after the deadline",
        "noticeEmpty": "No reminders",
        "noticeVerifyHint": "Message status needs verification.",
        "noticeSwitch": "Switch to this account to open the item",
        "noticeEnded": "This item has ended or is unavailable",
        "noticeSecurityBody": "An account security change needs your review.",
        "noticeActionBody": "An item needs your attention.",
        "noticeMessageBody": "You have new messages.",
        "noticeServiceBody": "A service needs your attention.",
        "noticeTestSent": "Test notification submitted to the system",
        "noticeReadOnlyHint": "Viewing reminders does not complete actions or mark messages as read.",
        "noticePendingHint": "Your settings apply here immediately. Remote alerts may use earlier settings until the update is confirmed.",
        "noticeScopeHint": "Quiet hours and sounds apply to this device. Channel mutes follow your account.",
        "noticeUpdatesBody": "Open dMsg to check for new activity.",
        "noticeLinkTitle": "Turn on notifications for another account?",
        "noticeLinkBody": "The notification service and the push provider will know that these accounts are on the same device. They do not receive account names or message content.",
        "noticeLinkAccounts": "Already receiving notifications on this device",
        "noticeLinkConfirm": "Turn on for this account",
        "noticeSetupTitle": "Turn on security alerts",
        "noticeSetupBody": "Notifications are off on this device. Turn on security alerts so an account recovery or other security change reaches you when dMsg is in the background.",
        "noticeSetupOpen": "Set up notifications",
        "noticeSetupLater": "Not now"
    ]
}
