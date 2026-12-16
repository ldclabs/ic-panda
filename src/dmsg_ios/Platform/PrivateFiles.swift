import Foundation
import ImageIO
import UniformTypeIdentifiers

enum LibraryImportUse: Sendable {
    case library, attachment, feedbackScreenshot

    func validate(_ source: URL, size: Int) throws {
        let limit = switch self { case .library: 1000; case .attachment: 100; case .feedbackScreenshot: 10 }
        guard size >= 0, size <= limit * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
        if self == .feedbackScreenshot {
            guard let image = CGImageSourceCreateWithURL(source as CFURL, [kCGImageSourceShouldCache: false] as CFDictionary),
                  let type = CGImageSourceGetType(image),
                  [UTType.png, .jpeg, .webP, .gif].contains(where: { $0.identifier == type as String }) else {
                throw CocoaError(.fileReadCorruptFile)
            }
        }
    }
}

struct PrivateFiles: Sendable {
    private static let previewSharePrefix = "dmsg-share-"
    let root: URL
    let workspace: URL
    let staging: URL
    let installation: String

    init(base: URL? = nil, environment: String = "production") throws {
        guard ["production","staging"].contains(environment) else { throw CocoaError(.fileWriteInvalidFileName) }
        let manager = FileManager.default
        root = try base ?? manager.url(for: .applicationSupportDirectory, in: .userDomainMask,
                                      appropriateFor: nil, create: true).appending(path: environment == "production" ? "dMsg" : "dMsg-staging")
        workspace = root.appending(path: environment)
        staging = root.appending(path: "imports")
        for directory in [root, workspace, staging] {
            try manager.createDirectory(at: directory, withIntermediateDirectories: true,
                attributes: [.protectionKey: FileProtectionType.complete])
            var directory = directory
            var values = URLResourceValues(); values.isExcludedFromBackup = true
            try directory.setResourceValues(values)
        }
        let marker = root.appending(path: "installation")
        do {
            let saved = try String(contentsOf: marker, encoding: .utf8)
            guard UUID(uuidString: saved) != nil else { throw KeychainMigration.Failure.preparationMissing }
            installation = saved
        } catch let error as CocoaError where error.code == .fileReadNoSuchFile {
            // An installation UUID selects the Keychain service. Only the two
            // empty directories created above are evidence of a fresh install.
            guard try Set(manager.contentsOfDirectory(atPath: root.path)) == [workspace.lastPathComponent, staging.lastPathComponent],
                  try manager.contentsOfDirectory(atPath: workspace.path).isEmpty,
                  try manager.contentsOfDirectory(atPath: staging.path).isEmpty else {
                throw KeychainMigration.Failure.preparationMissing
            }
            installation = UUID().uuidString
            // The main app serializes startup. Publish the entire UUID in one rename.
            try Data(installation.utf8).write(to: marker, options: [.atomic, .completeFileProtection])
        } catch let error as CocoaError where error.code == .fileReadNoPermission {
            // Complete file protection blocks reads if the device locks
            // mid-startup; retrying after unlock reads the original identifier.
            throw KeychainMigration.Failure.unavailable(errSecInteractionNotAllowed)
        } catch {
            throw KeychainMigration.Failure.preparationMissing
        }
        // Previews are read-only app-owned copies; never preserve them across
        // a process restart. Import staging is managed separately below.
        for namespace in ["accounts", "logins"] {
            let parent = workspace.appending(path: namespace)
            for account in (try? manager.contentsOfDirectory(at: parent, includingPropertiesForKeys: [.isSymbolicLinkKey])) ?? [] {
                guard try account.resourceValues(forKeys: [.isSymbolicLinkKey]).isSymbolicLink != true else { continue }
                let copies = account.appending(path: "open")
                if manager.fileExists(atPath: copies.path) { try manager.removeItem(at: copies) }
            }
        }
        PhotoImport.removeAbandoned()
        let temporary = manager.temporaryDirectory
        for name in (try? manager.contentsOfDirectory(atPath: temporary.path)) ?? []
        where name.hasPrefix(Self.previewSharePrefix) && UUID(uuidString: String(name.dropFirst(Self.previewSharePrefix.count))) != nil {
            try? manager.removeItem(at: temporary.appending(path: name))
        }
    }

    static func sanitizedFilename(_ raw: String, fallback: String = "file") -> String {
        let leaf = (raw as NSString).lastPathComponent
        let cleaned = leaf.unicodeScalars.filter { scalar in
            scalar.value >= 0x20 && scalar.value != 0x7f && scalar != "/" && scalar != "\\"
        }
        let name = String(String.UnicodeScalarView(cleaned)).trimmingCharacters(in: .whitespacesAndNewlines)
        guard !name.isEmpty, name != ".", name != ".." else { return fallback }
        return name
    }

    static func previewShareCopy(_ bytes: Data, name: String) throws -> URL {
        let manager = FileManager.default
        let directory = manager.temporaryDirectory.appending(path: previewSharePrefix + UUID().uuidString)
        try manager.createDirectory(at: directory, withIntermediateDirectories: false,
                                    attributes: [.protectionKey: FileProtectionType.complete])
        let url = directory.appending(path: sanitizedFilename(name))
        do {
            try bytes.write(to: url, options: [.completeFileProtection])
            return url
        } catch {
            try? manager.removeItem(at: directory)
            throw error
        }
    }

    /// Only the caller that completed an import may remove its exact temporary
    /// copy. Interrupted imports remain available to retry after restart.
    func finishImport(_ file: URL) throws {
        let directory = file.deletingLastPathComponent()
        guard directory.deletingLastPathComponent().deletingLastPathComponent().standardizedFileURL == staging.standardizedFileURL,
              directory.lastPathComponent.hasPrefix("dmsg-import-") else { throw CocoaError(.fileWriteInvalidFileName) }
        try FileManager.default.removeItem(at: file)
        let metadata = directory.appendingPathExtension("json")
        if FileManager.default.fileExists(atPath: metadata.path) { try FileManager.default.removeItem(at: metadata) }
        if try FileManager.default.contentsOfDirectory(atPath: directory.path).isEmpty {
            try FileManager.default.removeItem(at: directory)
        }
    }

    func importDocument(_ url: URL, account: String, folder: String = "root", purpose: String = "file", sharedId: String? = nil, use: LibraryImportUse = .library) throws -> URL {
        guard account.count == 20, account.utf8.allSatisfy({ (48...57).contains($0) || (97...118).contains($0) }) else {
            throw CocoaError(.fileWriteInvalidFileName)
        }
        let allowed = url.startAccessingSecurityScopedResource()
        defer { if allowed { url.stopAccessingSecurityScopedResource() } }
        let directory = staging.appending(path: account).appending(path: "dmsg-import-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true,
                                               attributes: [.protectionKey: FileProtectionType.complete])
        let safeName = Self.sanitizedFilename(url.lastPathComponent)
        let destination = directory.appending(path: safeName)
        var record = PendingImport(id: directory.lastPathComponent, account: account, name: safeName,
            folder: folder, purpose: purpose, ready: false, sharedId: sharedId)
        var copied = false
        defer {
            if !copied {
                try? FileManager.default.removeItem(at: directory)
                try? FileManager.default.removeItem(at: directory.appendingPathExtension("json"))
            }
        }
        try save(record)
        var coordinationError: NSError?
        var copyError: Error?
        NSFileCoordinator().coordinate(readingItemAt: url, options: .withoutChanges, error: &coordinationError) { source in
            do {
                // URL resource values can retain a size from an earlier import of this path.
                let attributes = try FileManager.default.attributesOfItem(atPath: source.path)
                guard attributes[.type] as? FileAttributeType == .typeRegular else { throw CocoaError(.fileReadUnknown) }
                guard let size = (attributes[.size] as? NSNumber)?.intValue else { throw CocoaError(.fileReadUnknown) }
                if purpose == "vault-backup" {
                    guard size >= 0, size <= 320 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
                } else {
                    try (purpose == "file" ? use : .attachment).validate(source, size: size)
                }
                let available = try staging.resourceValues(forKeys: [.volumeAvailableCapacityForImportantUsageKey]).volumeAvailableCapacityForImportantUsage
                if let available, available < Int64(size) * 3 + 8 * 1024 * 1024 { throw CocoaError(.fileWriteOutOfSpace) }
                try FileManager.default.copyItem(at: source, to: destination)
                try FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: destination.path)
            } catch { copyError = error }
        }
        if let error = coordinationError ?? copyError as NSError? { throw error }
        record.ready = true; try save(record); copied = true
        return destination
    }
    struct PendingImport: Codable, Identifiable, Sendable {
        let id: String; let account: String; let name: String; let folder: String; let purpose: String; var ready: Bool; var sharedId: String? = nil
        var handle: String { account + "/" + id + "/" + name }
    }

    func prepareSharedImport(_ entry: IncomingShare, from store: IncomingShares, account: String, folder: String) throws -> PendingImport {
        let previous = try pending(account: account).first { $0.sharedId == entry.id && $0.ready }
        let claimed = try store.claim(entry, account: account, folder: previous?.folder ?? folder)
        if let previous {
            let copy = staging.appending(path: previous.handle)
            if FileManager.default.fileExists(atPath: copy.path), try IncomingShares.digest(copy) == claimed.sha256 { return previous }
            try discard(previous)
        }
        let destination = claimed.folder ?? folder
        let copy = try importDocument(store.file(claimed), account: account, folder: destination, sharedId: claimed.id)
        guard try IncomingShares.digest(copy) == claimed.sha256 else { try finishImport(copy); throw CocoaError(.fileReadCorruptFile) }
        return PendingImport(id: copy.deletingLastPathComponent().lastPathComponent, account: account, name: copy.lastPathComponent,
                             folder: destination, purpose: "file", ready: true, sharedId: claimed.id)
    }

    private func save(_ record: PendingImport) throws {
        let file = staging.appending(path: record.account).appending(path: record.id).appendingPathExtension("json")
        try JSONEncoder().encode(record).write(to: file, options: [.atomic, .completeFileProtection])
    }

    func pending(account: String) throws -> [PendingImport] {
        let directory = staging.appending(path: account)
        guard FileManager.default.fileExists(atPath: directory.path) else { return [] }
        return try FileManager.default.contentsOfDirectory(at: directory, includingPropertiesForKeys: nil)
            .filter { $0.lastPathComponent.hasPrefix("dmsg-import-") && $0.pathExtension == "json" }
            .map { try JSONDecoder().decode(PendingImport.self, from: Data(contentsOf: $0)) }
            .filter {
                $0.account == account
                    && $0.id.hasPrefix("dmsg-import-")
                    && !$0.id.contains("/") && !$0.id.contains("\\") && $0.id != "." && $0.id != ".."
                    && !$0.name.isEmpty && !$0.name.contains("/") && !$0.name.contains("\\") && $0.name != "." && $0.name != ".."
            }
            .sorted { $0.id < $1.id }
    }

    func discard(_ record: PendingImport) throws {
        guard try pending(account: record.account).contains(where: { $0.id == record.id }) else { throw CocoaError(.fileReadNoSuchFile) }
        let directory = staging.appending(path: record.account).appending(path: record.id)
        if FileManager.default.fileExists(atPath: directory.path) { try FileManager.default.removeItem(at: directory) }
        try FileManager.default.removeItem(at: directory.appendingPathExtension("json"))
    }

    private func privateStateFile(name: String) -> URL {
        root.appending(path: "state", directoryHint: .isDirectory).appending(path: name)
    }

    private func readStateString(name: String) -> String? {
        let url = privateStateFile(name: name)
        guard let text = try? String(contentsOf: url, encoding: .utf8), !text.isEmpty else { return nil }
        return text
    }

    private func writeStateString(_ value: String?, name: String) {
        let url = privateStateFile(name: name)
        if let value, !value.isEmpty {
            let dir = url.deletingLastPathComponent()
            try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true,
                                                     attributes: [.protectionKey: FileProtectionType.complete])
            var protected = dir
            var values = URLResourceValues(); values.isExcludedFromBackup = true
            try? protected.setResourceValues(values)
            try? Data(value.utf8).write(to: url, options: [.atomic, .completeFileProtection])
        } else {
            try? FileManager.default.removeItem(at: url)
        }
    }

    func vaultBackupReceipt(account: String) -> String? {
        guard !account.isEmpty else { return nil }
        let fileName = "vault-backup-" + IncomingShares.accountHash(account)
        if let stored = readStateString(name: fileName) { return stored }
        let legacyKey = "vault-backup-receipt-" + account
        if let legacy = UserDefaults.standard.string(forKey: legacyKey), !legacy.isEmpty {
            writeStateString(legacy, name: fileName)
            UserDefaults.standard.removeObject(forKey: legacyKey)
            return legacy
        }
        return nil
    }

    func setVaultBackupReceipt(_ id: String?, account: String) {
        guard !account.isEmpty else { return }
        UserDefaults.standard.removeObject(forKey: "vault-backup-receipt-" + account)
        writeStateString(id, name: "vault-backup-" + IncomingShares.accountHash(account))
    }

    func autoFillIndexedSnapshot() -> String? {
        if let stored = readStateString(name: "autofill-indexed-snapshot") { return stored }
        let legacyKey = "autofill-indexed-snapshot"
        if let legacy = UserDefaults.standard.string(forKey: legacyKey), !legacy.isEmpty {
            writeStateString(legacy, name: "autofill-indexed-snapshot")
            UserDefaults.standard.removeObject(forKey: legacyKey)
            return legacy
        }
        return nil
    }

    func setAutoFillIndexedSnapshot(_ id: String?) {
        UserDefaults.standard.removeObject(forKey: "autofill-indexed-snapshot")
        writeStateString(id, name: "autofill-indexed-snapshot")
    }

}
