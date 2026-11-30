import Foundation

struct LocalAccountIdentity: Codable, Equatable {
    var name: String?
    var avatar: Data?
}

struct LocalPreferences: Codable, Equatable {
    var immediateBackgroundLock = false
    /// Accounts that turned automatic sync off; every other account syncs
    /// while the app is open and unlocked. Optional, as are the fields
    /// below, so files written before it existed still decode.
    var manualSyncAccounts: Set<String>?
    /// Accounts already told that they sync automatically.
    var syncIntroduced: Set<String>?
    /// Accounts whose security-alert prompt was set aside.
    var notificationSetupDismissed: Set<String>?
    /// Public identity thumbnails in the protected, device-local preferences.
    var accountIdentities: [String: LocalAccountIdentity]?
    var deviceLabels: [String: String]?
    /// The tab to open on the next launch.
    var lastTab: String?
    /// Accounts that dismissed the reminder about files without a cloud backup.
    var backupHintDismissed: Set<String>?
    var nearbyDiscoveryAccounts: Set<String>?
    /// Last successful `/public/client-versions` check timestamp in Unix milliseconds.
    var lastUpdateCheckAtMs: Int64?
    /// Latest optional update version dismissed via "Later".
    var dismissedUpdateVersion: String?
    static func read(at root: URL) throws -> Self {
        let file = root.appending(path: "privacy-preferences.json")
        guard FileManager.default.fileExists(atPath: file.path) else { return Self() }
        return try JSONDecoder().decode(Self.self, from: Data(contentsOf: file))
    }
    func write(at root: URL) throws {
        try JSONEncoder().encode(self).write(to: root.appending(path: "privacy-preferences.json"),
                                           options: [.atomic, .completeFileProtection])
    }
}
