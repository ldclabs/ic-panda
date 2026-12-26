import Foundation

struct LocalAccountIdentity: Codable, Equatable, Sendable {
    var name: String?
    var avatar: Data?
}

struct LocalPreferences: Codable, Equatable, Sendable {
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
    /// Avatar bytes are persisted as separate files under `avatars/` so frequent
    /// preference updates (e.g. tab switches) never base64-encode all avatars.
    var accountIdentities: [String: LocalAccountIdentity]?
    var deviceLabels: [String: String]?
    /// The tab to open on the next launch.
    var lastTab: String?
    /// Accounts that dismissed the reminder about files without a cloud backup.
    var backupHintDismissed: Set<String>?
    var nearbyDiscoveryAccounts: Set<String>?
    /// Version check result and timestamp for the installed release.
    var cachedAppUpdate: AppUpdateModel.CachedCheck?
    /// Latest optional update version dismissed via "Later".
    var dismissedUpdateVersion: String?

    private static let writeQueue = DispatchQueue(label: "net.dmsg.preferences.write", qos: .userInitiated)

    private static func avatarDirectory(at root: URL) -> URL {
        root.appending(path: "avatars", directoryHint: .isDirectory)
    }

    private static func avatarFile(at root: URL, account: String) -> URL {
        avatarDirectory(at: root).appending(path: IncomingShares.accountHash(account))
    }

    static func read(at root: URL) throws -> Self {
        try Self.writeQueue.sync {
            let file = root.appending(path: "privacy-preferences.json")
            guard FileManager.default.fileExists(atPath: file.path) else { return Self() }
            var prefs = try JSONDecoder().decode(Self.self, from: Data(contentsOf: file))
            guard var identities = prefs.accountIdentities else { return prefs }
            // Earlier releases kept avatar bytes in this file. Move them out now: a
            // quiet write leaves the avatar files alone and would drop them.
            let inline = identities.values.contains { $0.avatar != nil }
            for (account, var identity) in identities where identity.avatar == nil {
                let avatarURL = avatarFile(at: root, account: account)
                if let bytes = try? Data(contentsOf: avatarURL), !bytes.isEmpty {
                    identity.avatar = bytes
                    identities[account] = identity
                }
            }
            prefs.accountIdentities = identities
            if inline { try? prefs.persist(at: root, syncAvatars: true) }
            return prefs
        }
    }

    /// Every write goes through one queue, so an older snapshot queued by
    /// `writeInBackground` cannot land after this newer one.
    func write(at root: URL, syncAvatars: Bool = true) throws {
        try Self.writeQueue.sync { try persist(at: root, syncAvatars: syncAvatars) }
    }

    func writeInBackground(at root: URL, syncAvatars: Bool = false,
                           onFailure: (@MainActor @Sendable (Error) -> Void)? = nil) {
        Self.writeQueue.async {
            do { try persist(at: root, syncAvatars: syncAvatars) }
            catch {
                if let onFailure { Task { @MainActor in onFailure(error) } }
            }
        }
    }

    private func persist(at root: URL, syncAvatars: Bool) throws {
        var stripped = self
        if let identities = accountIdentities {
            if syncAvatars {
                let dir = Self.avatarDirectory(at: root)
                var hasAnyAvatar = false
                var expectedFiles: Set<String> = []
                for (account, identity) in identities {
                    if let bytes = identity.avatar, !bytes.isEmpty {
                        if !hasAnyAvatar {
                            try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                                    attributes: [.protectionKey: FileProtectionType.complete])
                            var protected = dir
                            var values = URLResourceValues(); values.isExcludedFromBackup = true
                            try? protected.setResourceValues(values)
                            hasAnyAvatar = true
                        }
                        let file = Self.avatarFile(at: root, account: account)
                        expectedFiles.insert(file.lastPathComponent)
                        if (try? Data(contentsOf: file)) != bytes {
                            try bytes.write(to: file, options: [.atomic, .completeFileProtection])
                        }
                    }
                }
                if let existing = try? FileManager.default.contentsOfDirectory(atPath: dir.path) {
                    for name in existing where !expectedFiles.contains(name) {
                        try? FileManager.default.removeItem(at: dir.appending(path: name))
                    }
                }
            }
            stripped.accountIdentities = identities.mapValues { LocalAccountIdentity(name: $0.name, avatar: nil) }
        }
        try JSONEncoder().encode(stripped).write(to: root.appending(path: "privacy-preferences.json"),
                                                 options: [.atomic, .completeFileProtection])
    }
}
