import CryptoKit
import Foundation
import LocalAuthentication
import Security

enum ExportPurpose: String, Codable, Sendable {
    case credentials, files
    var group: String { self == .credentials ? "group.net.dmsg.ios.autofill" : "group.net.dmsg.ios.files" }
    var keyGroupSuffix: String { self == .credentials ? "net.dmsg.ios.autofill" : "net.dmsg.ios.files" }
}
struct ExportHeader: Codable, Sendable {
    let id: String
    let purpose: ExportPurpose
    let accountHash: String
    let expires: UInt64
    var createdAt: UInt64? = nil
    var count: Int? = nil
    var digest: String? = nil
}
struct CredentialExport: Codable, Identifiable, Sendable {
    let id: String; let title: String; let username: String; let origin: String
    var itemID: String? = nil
    var searchKeys: [String]? = nil
}
extension CredentialExport {
    /// System suggestions can outlive a snapshot refresh. Only an exact current
    /// reference may fill immediately; otherwise the person chooses from the list.
    static func requested(_ identifier: String?, user: String, in header: ExportHeader, entries: [CredentialExport]) -> CredentialExport? {
        guard let identifier else { return nil }
        let parts = identifier.split(separator: ":", omittingEmptySubsequences: false)
        guard parts.count == 2 else { return nil }
        if parts[0] == header.accountHash { return entries.first { $0.itemID == String(parts[1]) && $0.username == user } }
        guard parts[0] == header.id else { return nil }
        return entries.first { $0.id == parts[1] && $0.username == user }
    }

    /// Whether this login belongs to the site that is asking, allowing a parent
    /// domain credential to match its subdomains while rejecting reverse child→apex
    /// matching and multi-tenant/public-suffix roots.
    func matches(service identifier: String) -> Bool {
        guard let requested = Self.host(identifier), let own = Self.host(origin) else { return false }
        if requested == own { return true }
        guard Self.allowsSubdomainMatch(own) else { return false }
        return requested.hasSuffix("." + own)
    }

    private static let publicOrSharedSuffixes: Set<String> = [
        "co.uk", "org.uk", "ac.uk", "gov.uk", "com.au", "net.au", "org.au",
        "com.cn", "net.cn", "org.cn", "gov.cn", "co.jp", "ne.jp", "or.jp",
        "co.kr", "com.br", "com.hk", "com.tw", "com.sg", "co.nz", "co.in",
        "co.za", "com.mx", "com.tr", "com.ar", "github.io", "gitlab.io",
        "pages.dev", "workers.dev", "vercel.app", "netlify.app", "herokuapp.com",
        "appspot.com", "firebaseapp.com", "web.app", "azurewebsites.net",
        "blogspot.com", "amazonaws.com", "cloudfront.net", "fly.dev",
        "onrender.com", "railway.app", "supabase.co"
    ]

    private static func allowsSubdomainMatch(_ host: String) -> Bool {
        let labels = host.split(separator: ".", omittingEmptySubsequences: false)
        guard labels.count >= 2, !host.contains(":"), !labels.allSatisfy({ $0.allSatisfy(\.isNumber) }) else { return false }
        return !publicOrSharedSuffixes.contains(host)
    }

    func contains(_ query: String) -> Bool {
        let terms = query.trimmingCharacters(in: .whitespacesAndNewlines)
            .split(whereSeparator: \.isWhitespace)
            .map(String.init)
        guard !terms.isEmpty else { return true }
        let fields = [title, username, origin] + (searchKeys ?? [])
        return terms.allSatisfy { term in
            fields.contains { $0.localizedCaseInsensitiveContains(term) }
        }
    }

    private static func host(_ value: String) -> String? {
        let text = value.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !text.isEmpty, let host = URL(string: text.contains("://") ? text : "https://" + text)?.host else { return nil }
        return host.hasPrefix("www.") ? String(host.dropFirst(4)) : host
    }
}

struct FileExport: Codable, Identifiable, Sendable { let id: String; let name: String; let size: UInt64; let sha256: String; let parts: Int; let modified: UInt64 }
struct CredentialInput: Sendable {
    let title: String; let username: String; let password: String; let origin: String
    var itemID: String? = nil
    var searchKeys: [String]? = nil
}
struct FileExportInput: Sendable { let url: URL; let name: String; let sha256: String; let size: UInt64 }
struct PreparedExport: Sendable { let header: ExportHeader; let key: SymmetricKey; let directory: URL }
struct OpenExport: Sendable {
    let header: ExportHeader
    let key: SymmetricKey
    let manifest: Data?
    init(header: ExportHeader, key: SymmetricKey, manifest: Data? = nil) {
        self.header = header
        self.key = key
        self.manifest = manifest
    }
}

enum ExportAccessError: Error, Equatable {
    case notConfigured, expired, authenticationCancelled, authenticationFailed
}

/// Only login fields or explicitly exported files live in these groups. This store never knows
/// a Client workspace, device signing key or content root.
struct SystemExports: Sendable {
    let purpose: ExportPurpose
    let root: URL
    private let keyGroup: String
    private let legacyKeyGroup: String?
    private var service: String { "net.dmsg.export." + purpose.rawValue }
    init(_ purpose: ExportPurpose, root: URL? = nil, keyGroup: String? = nil) throws {
        self.purpose = purpose
        guard let directory = root ?? FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: purpose.group) else { throw CocoaError(.fileReadNoPermission) }
        self.root = directory.resolvingSymlinksInPath().appending(path: "exports", directoryHint: .isDirectory)
        self.keyGroup = keyGroup ?? purpose.group
        if keyGroup == nil, try KeychainMigration.signingPrefix() == KeychainMigration.originalPrefix {
            legacyKeyGroup = KeychainMigration.originalPrefix + purpose.keyGroupSuffix
        } else { legacyKeyGroup = nil }
        try FileManager.default.createDirectory(at: self.root, withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete])
        var protected = self.root; var values = URLResourceValues(); values.isExcludedFromBackup = true; try protected.setResourceValues(values)
    }
    private func query(_ name: String, group: String? = nil) -> [String: Any] {
        [kSecClass as String: kSecClassGenericPassword, kSecAttrService as String: service,
         kSecAttrAccount as String: name, kSecAttrAccessGroup as String: group ?? keyGroup, kSecAttrSynchronizable as String: false]
    }
    private func encode<T: Encodable>(_ value: T) throws -> Data {
        let encoder = JSONEncoder(); encoder.outputFormatting = [.sortedKeys]; return try encoder.encode(value)
    }
    private func aad(_ header: ExportHeader, _ name: String) throws -> Data {
        var bytes = try encode(header); bytes.append(Data((":" + name).utf8)); return bytes
    }
    private func directory(_ header: ExportHeader) throws -> URL {
        guard header.purpose == purpose, UUID(uuidString: header.id) != nil else { throw CocoaError(.fileReadCorruptFile) }
        let directory = root.resolvingSymlinksInPath().appending(path: header.id, directoryHint: .isDirectory)
        guard directory.resolvingSymlinksInPath().standardizedFileURL.path == directory.standardizedFileURL.path else { throw CocoaError(.fileReadNoPermission) }
        return directory
    }
    func header(checkExpiry: Bool = true) throws -> ExportHeader {
        let file = root.appending(path: "current.json")
        guard FileManager.default.fileExists(atPath: file.path) else { throw ExportAccessError.notConfigured }
        guard (try file.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? Int.max) <= 4096 else { throw CocoaError(.fileReadTooLarge) }
        let header = try JSONDecoder().decode(ExportHeader.self, from: Data(contentsOf: file))
        _ = try directory(header)
        guard !checkExpiry || (purpose == .credentials && header.digest != nil && header.expires == 0) || Double(header.expires) > Date.now.timeIntervalSince1970 * 1000 else { throw ExportAccessError.expired }
        return header
    }

    func prepareCredentials(_ entries: [CredentialInput], account: String, expires: UInt64 = 0, digest: String? = nil) throws -> PreparedExport {
        guard purpose == .credentials else { throw CocoaError(.coderInvalidValue) }
        let prepared = try prepare(account: account, expires: expires, count: entries.count, digest: digest)
        var committed = false; defer { if !committed { discard(prepared) } }
        var metadata: [CredentialExport] = []
        metadata.reserveCapacity(entries.count)
        var secrets: [String: String] = [:]
        secrets.reserveCapacity(entries.count)
        for entry in entries {
            guard entry.password.utf8.count <= 65_536, entry.username.utf8.count <= 65_536 else { throw CocoaError(.fileReadTooLarge) }
            let id = UUID().uuidString
            metadata.append(CredentialExport(id: id, title: entry.title, username: entry.username, origin: entry.origin, itemID: entry.itemID, searchKeys: entry.searchKeys))
            secrets[id] = entry.password
        }
        // Pack all passwords into one sealed blob to avoid O(N) atomic file writes
        // and to stop leaking vault login counts through directory entry counts.
        try seal(encode(secrets), name: "secrets", prepared: prepared)
        try seal(encode(metadata), name: "manifest", prepared: prepared); committed = true; return prepared
    }
    func prepareFiles(_ entries: [FileExportInput], account: String, expires: UInt64) throws -> PreparedExport {
        guard purpose == .files, !entries.isEmpty, entries.count <= 10,
              entries.allSatisfy({ $0.size <= 100 * 1024 * 1024 }),
              entries.reduce(UInt64(0), { $0 + $1.size }) <= 200 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
        let prepared = try prepare(account: account, expires: expires, count: entries.count)
        var committed = false; defer { if !committed { discard(prepared) } }
        var metadata: [FileExport] = []
        for entry in entries {
            guard entry.size <= 100 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
            let id = UUID().uuidString, input = try FileHandle(forReadingFrom: entry.url)
            defer { try? input.close() }
            var hash = SHA256(), size: UInt64 = 0, parts = 0
            while let bytes = try input.read(upToCount: 1024 * 1024), !bytes.isEmpty {
                size += UInt64(bytes.count); guard size <= entry.size else { throw CocoaError(.fileReadCorruptFile) }
                hash.update(data: bytes); try seal(bytes, name: id + "." + String(parts), prepared: prepared); parts += 1
            }
            guard size == entry.size, hash.finalize().map({ String(format: "%02x", $0) }).joined() == entry.sha256 else { throw CocoaError(.fileReadCorruptFile) }
            metadata.append(FileExport(id: id, name: entry.name, size: size, sha256: entry.sha256, parts: parts, modified: UInt64(Date.now.timeIntervalSince1970 * 1000)))
        }
        try seal(encode(metadata), name: "manifest", prepared: prepared); committed = true; return prepared
    }
    private func prepare(account: String, expires: UInt64, count: Int, digest: String? = nil) throws -> PreparedExport {
        let now = UInt64(Date.now.timeIntervalSince1970 * 1000)
        guard (purpose == .credentials && digest != nil && expires == 0) || (expires > now && expires - now <= 86_400_000) else { throw CocoaError(.coderInvalidValue) }
        let header = ExportHeader(id: UUID().uuidString, purpose: purpose, accountHash: IncomingShares.accountHash(account), expires: expires, createdAt: now, count: count, digest: digest)
        let directory = try directory(header)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete])
        return PreparedExport(header: header, key: SymmetricKey(size: .bits256), directory: directory)
    }
    private func seal(_ bytes: Data, name: String, prepared: PreparedExport) throws {
        let box = try AES.GCM.seal(bytes, using: prepared.key, authenticating: aad(prepared.header, name))
        guard let combined = box.combined else { throw CocoaError(.coderInvalidValue) }
        try combined.write(to: prepared.directory.appending(path: name), options: [.atomic, .completeFileProtection])
    }
    /// Publish only after the main app rechecks the originating account/session.
    func publish(_ prepared: PreparedExport, biometryOnly: Bool) throws {
        var published = false
        defer { if !published { discard(prepared) } }
        let previous = try? header(checkExpiry: false)
        guard let acl = SecAccessControlCreateWithFlags(nil, kSecAttrAccessibleWhenPasscodeSetThisDeviceOnly,
            biometryOnly ? .biometryCurrentSet : .userPresence, nil) else { throw CocoaError(.fileWriteNoPermission) }
        var attributes = query(prepared.header.id)
        attributes[kSecValueData as String] = prepared.key.withUnsafeBytes { Data($0) }
        attributes[kSecAttrAccessControl as String] = acl
        let status = SecItemAdd(attributes as CFDictionary, nil)
        guard status == errSecSuccess else { throw NSError(domain: NSOSStatusErrorDomain, code: Int(status)) }
        do { try encode(prepared.header).write(to: root.appending(path: "current.json"), options: [.atomic, .completeFileProtection]) }
        catch { SecItemDelete(query(prepared.header.id) as CFDictionary); throw error }
        published = true
        lockFiles()
        if let previous, previous.id != prepared.header.id { retire(previous) }
    }

    private func retire(_ header: ExportHeader) {
        SecItemDelete(query(header.id) as CFDictionary)
        if let legacyKeyGroup { SecItemDelete(query(header.id, group: legacyKeyGroup) as CFDictionary) }
        if let directory = try? directory(header) { try? FileManager.default.removeItem(at: directory) }
    }

    /// Stop access to superseded passwords while retaining remembered choices.
    func withdrawCredentials(ifCurrent old: ExportHeader) throws {
        guard purpose == .credentials, try header(checkExpiry: false).id == old.id else { return }
        try FileManager.default.removeItem(at: root.appending(path: "current.json"))
        retire(old)
    }

    func authenticate(migrateItem: (CFDictionary, CFDictionary) -> OSStatus = SecItemUpdate) throws -> OpenExport {
        let header = try header()
        let context = LAContext(); context.localizedReason = purpose == .credentials ? String(localized: "Password AutoFill") : String(localized: "Access the copies you explicitly exported from dMsg")
        defer { context.invalidate() }
        if let legacyKeyGroup {
            do {
                try KeychainMigration.move(service: service, from: legacyKeyGroup, to: keyGroup,
                    account: header.id, context: context, update: migrateItem)
            } catch KeychainMigration.Failure.unavailable(let status) {
                // Migration authenticates the same saved copy as the read
                // below. Keep cancellation and failures retryable in AutoFill.
                if status == errSecUserCanceled { throw ExportAccessError.authenticationCancelled }
                throw ExportAccessError.authenticationFailed
            }
        }
        var query = query(header.id); query[kSecReturnData as String] = true; query[kSecMatchLimit as String] = kSecMatchLimitOne; query[kSecUseAuthenticationContext as String] = context
        var result: CFTypeRef?
        let status = SecItemCopyMatching(query as CFDictionary, &result)
        if status == errSecUserCanceled { throw ExportAccessError.authenticationCancelled }
        if status == errSecItemNotFound { throw ExportAccessError.notConfigured }
        guard status == errSecSuccess else { throw ExportAccessError.authenticationFailed }
        guard let data = result as? Data, data.count == 32 else { throw CocoaError(.fileReadCorruptFile) }
        let opened = OpenExport(header: header, key: SymmetricKey(data: data))
        let manifest = try plain("manifest", opened: opened)
        return OpenExport(header: header, key: opened.key, manifest: manifest)
    }
    func credentialMetadata(_ opened: OpenExport) throws -> [CredentialExport] {
        guard try header().id == opened.header.id else { throw CocoaError(.userCancelled) }
        let data = try opened.manifest ?? plain("manifest", opened: opened)
        return try JSONDecoder().decode([CredentialExport].self, from: data)
    }
    func credential(_ id: String, opened: OpenExport) throws -> String {
        guard purpose == .credentials, UUID(uuidString: id) != nil else { throw CocoaError(.fileReadNoSuchFile) }
        let entries = try credentialMetadata(opened)
        guard entries.contains(where: { $0.id == id }) else { throw CocoaError(.fileReadNoSuchFile) }
        let directory = try directory(opened.header)
        let packed = directory.appending(path: "secrets")
        if FileManager.default.fileExists(atPath: packed.path) {
            let blob = try plain("secrets", opened: opened)
            let secrets = try JSONDecoder().decode([String: String].self, from: blob)
            guard let value = secrets[id] else { throw CocoaError(.fileReadNoSuchFile) }
            return value
        }
        // Fallback for snapshots written by older releases with one file per entry.
        guard let value = String(data: try plain(id, opened: opened), encoding: .utf8) else { throw CocoaError(.fileReadCorruptFile) }
        return value
    }
    // Only opaque identifiers are persisted. The order survives catalog replacement.
    private func usageFile(account: String, service: String) -> URL {
        root.appending(path: "used-" + IncomingShares.accountHash(account + ":" + service))
    }

    func recentLogins(account: String, service: String?) throws -> [String] {
        guard let service else { return [] }
        let url = usageFile(account: account, service: service)
        do { return try JSONDecoder().decode([String].self, from: Data(contentsOf: url)) }
        catch let error as CocoaError where error.code == .fileReadNoSuchFile { return [] }
    }

    func remember(_ item: String, service: String, opened: OpenExport) throws {
        guard try header().id == opened.header.id else { throw ExportAccessError.expired }
        let account = opened.header.accountHash
        let recent = try recentLogins(account: account, service: service)
        try encode([item] + recent.filter { $0 != item }).write(to: usageFile(account: account, service: service), options: [.atomic, .completeFileProtection])
    }

    func fileMetadata(_ opened: OpenExport) throws -> [FileExport] { try JSONDecoder().decode([FileExport].self, from: plain("manifest", opened: opened)) }
    func materialize(_ file: FileExport, opened: OpenExport, output: URL, cancelled: () -> Bool) throws {
        guard purpose == .files, UUID(uuidString: file.id) != nil, file.parts >= 0, file.parts <= 100, file.size <= 100 * 1024 * 1024 else { throw CocoaError(.fileReadCorruptFile) }
        guard try header().id == opened.header.id else { throw CocoaError(.userCancelled) }
        let directory = try directory(opened.header)
        let resolvedDirectory = directory.resolvingSymlinksInPath().path
        let headerBytes = try encode(opened.header)
        guard FileManager.default.createFile(atPath: output.path, contents: nil, attributes: [.protectionKey: FileProtectionType.complete]) else { throw CocoaError(.fileWriteUnknown) }
        let stream = try FileHandle(forWritingTo: output); defer { try? stream.close() }
        var complete = false; defer { if !complete { try? FileManager.default.removeItem(at: output) } }
        var hash = SHA256(), size: UInt64 = 0
        for part in 0..<file.parts {
            if cancelled() { throw CocoaError(.userCancelled) }
            let name = file.id + "." + String(part)
            let bytes = try openPart(name, directory: directory, resolvedDirectory: resolvedDirectory, headerBytes: headerBytes, key: opened.key)
            hash.update(data: bytes); size += UInt64(bytes.count); guard size <= file.size else { throw CocoaError(.fileReadCorruptFile) }
            try stream.write(contentsOf: bytes)
        }
        guard size == file.size, hash.finalize().map({ String(format: "%02x", $0) }).joined() == file.sha256 else { throw CocoaError(.fileReadCorruptFile) }
        try stream.synchronize(); complete = true
    }
    private func openPart(_ name: String, directory: URL, resolvedDirectory: String, headerBytes: Data, key: SymmetricKey) throws -> Data {
        let path = directory.appending(path: name)
        let limit = purpose == .credentials && (name == "manifest" || name == "secrets") ? 64 * 1024 * 1024 : 1024 * 1024 + 64
        guard path.resolvingSymlinksInPath().deletingLastPathComponent().path == resolvedDirectory,
              (try path.resourceValues(forKeys: [.fileSizeKey]).fileSize ?? Int.max) <= limit else { throw CocoaError(.fileReadCorruptFile) }
        var auth = headerBytes
        auth.append(Data((":" + name).utf8))
        return try AES.GCM.open(AES.GCM.SealedBox(combined: Data(contentsOf: path)), using: key, authenticating: auth)
    }
    private func plain(_ name: String, opened: OpenExport) throws -> Data {
        guard try header().id == opened.header.id else { throw CocoaError(.userCancelled) }
        let directory = try directory(opened.header)
        return try openPart(name, directory: directory, resolvedDirectory: directory.resolvingSymlinksInPath().path, headerBytes: try encode(opened.header), key: opened.key)
    }
    struct FileSession: Codable { let snapshot: String; let key: Data; let expires: UInt64 }
    /// File Provider's short session is established only by its interactive UI.
    func unlockFiles(_ opened: OpenExport) throws {
        guard purpose == .files, try header().id == opened.header.id else { throw CocoaError(.fileReadNoPermission) }
        let session = FileSession(snapshot: opened.header.id, key: opened.key.withUnsafeBytes { Data($0) }, expires: min(opened.header.expires, UInt64(Date.now.timeIntervalSince1970 * 1000) + 300_000))
        lockFiles()
        var entry = query("file-session"); entry[kSecValueData as String] = try encode(session); entry[kSecAttrAccessible as String] = kSecAttrAccessibleWhenUnlockedThisDeviceOnly
        guard SecItemAdd(entry as CFDictionary, nil) == errSecSuccess else { throw CocoaError(.fileWriteNoPermission) }
    }
    func fileSession() throws -> OpenExport {
        guard purpose == .files else { throw CocoaError(.fileReadNoPermission) }
        let header = try header()
        if let legacyKeyGroup {
            try KeychainMigration.move(service: service, from: legacyKeyGroup, to: keyGroup, account: "file-session")
        }
        var query = query("file-session"); query[kSecReturnData as String] = true; query[kSecMatchLimit as String] = kSecMatchLimitOne
        var result: CFTypeRef?
        guard SecItemCopyMatching(query as CFDictionary, &result) == errSecSuccess, let data = result as? Data else { throw CocoaError(.userCancelled) }
        let session = try JSONDecoder().decode(FileSession.self, from: data)
        guard session.snapshot == header.id, session.key.count == 32, Double(session.expires) > Date.now.timeIntervalSince1970 * 1000 else { throw CocoaError(.userCancelled) }
        return OpenExport(header: header, key: SymmetricKey(data: session.key))
    }
    func lockFiles() {
        guard purpose == .files else { return }
        SecItemDelete(query("file-session") as CFDictionary)
        if let legacyKeyGroup { SecItemDelete(query("file-session", group: legacyKeyGroup) as CFDictionary) }
    }
    /// A committed snapshot is removed by replacement or explicit invalidation.
    func discard(_ prepared: PreparedExport) {
        guard (try? header(checkExpiry: false).id) != prepared.header.id else { return }
        try? FileManager.default.removeItem(at: prepared.directory)
    }
    func invalidate(account: String? = nil) throws {
        if let account, let current = try? header(), current.accountHash != IncomingShares.accountHash(account) { return }
        var query: [String: Any] = [kSecClass as String:kSecClassGenericPassword,kSecAttrService as String:service,kSecAttrAccessGroup as String:keyGroup]
        query[kSecAttrSynchronizable as String] = false
        SecItemDelete(query as CFDictionary)
        if let legacyKeyGroup {
            query[kSecAttrAccessGroup as String] = legacyKeyGroup
            SecItemDelete(query as CFDictionary)
        }
        if FileManager.default.fileExists(atPath: root.path) { try FileManager.default.removeItem(at: root) }
    }
}
