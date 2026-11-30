import CryptoKit
import Foundation
import UniformTypeIdentifiers

struct IncomingShare: Codable, Identifiable, Sendable {
    let id: String
    let name: String
    let size: Int64
    let sha256: String
    var accountHash: String?
    var folder: String?
    var lastDeliveryID: String?
    var batch: String?
    var position: Int?

    var reviewGroup: String { !sha256.isEmpty && accountHash == nil ? batch ?? id : id }

    private var isImage: Bool { UTType(filenameExtension: (name as NSString).pathExtension)?.conforms(to: .image) == true }

    fileprivate func canBeSameFile(as other: Self) -> Bool {
        name == other.name || (batch == nil && other.batch == nil && isImage && other.isImage)
    }

    fileprivate func matches(_ other: Self) -> Bool {
        !sha256.isEmpty && sha256 == other.sha256 && size == other.size && canBeSameFile(as: other)
    }
}

struct IncomingShares: Sendable {
    static let group = "group.net.dmsg.ios.incoming"
    let root: URL
    init(root: URL? = nil) throws {
        guard let base = root ?? FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: Self.group) else { throw CocoaError(.fileReadNoPermission) }
        let directoryName = "incoming"
        try FileManager.default.createDirectory(
            at: base.appending(path: directoryName, directoryHint: .isDirectory),
            withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete]
        )
        // Foundation leaves aliases unresolved when a new item's path doesn't exist yet.
        // Resolve the existing App Group before constructing any paths beneath it.
        self.root = base.resolvingSymlinksInPath().appending(path: directoryName, directoryHint: .isDirectory)
        var url = self.root; var flags = URLResourceValues(); flags.isExcludedFromBackup = true; try url.setResourceValues(flags)
    }
    static func accountHash(_ account: String) -> String { SHA256.hash(data: Data(account.utf8)).map { String(format: "%02x", $0) }.joined() }
    static func digest(_ file: URL, expectedSize: Int64? = nil) throws -> String {
        let input = try FileHandle(forReadingFrom: file); defer { try? input.close() }
        var hash = SHA256()
        var size: Int64 = 0
        while let bytes = try input.read(upToCount: 1024 * 1024), !bytes.isEmpty {
            size += Int64(bytes.count)
            if let expectedSize, size > expectedSize { throw CocoaError(.fileReadCorruptFile) }
            hash.update(data: bytes)
        }
        if let expectedSize, size != expectedSize { throw CocoaError(.fileReadCorruptFile) }
        return hash.finalize().map { String(format: "%02x", $0) }.joined()
    }
    func file(_ record: IncomingShare) throws -> URL {
        guard UUID(uuidString: record.id) != nil, record.name == URL(fileURLWithPath: record.name).lastPathComponent,
              !record.name.contains("/"), !record.name.contains("\\"), record.name != ".", record.name != ".." else { throw CocoaError(.fileReadInvalidFileName) }
        let directory = root.appending(path: record.id)
        let file = directory.appending(path: record.name)
        guard directory.resolvingSymlinksInPath().standardizedFileURL.path == root.resolvingSymlinksInPath().appending(path: record.id).standardizedFileURL.path,
              file.resolvingSymlinksInPath().deletingLastPathComponent().standardizedFileURL.path == directory.resolvingSymlinksInPath().standardizedFileURL.path else { throw CocoaError(.fileReadNoPermission) }
        return file
    }
    // The extension, Shortcuts and the app share these records. Coordinate metadata
    // changes across processes, keeping the file copy and content hashing outside.
    private func withQueue<T>(_ operation: () throws -> T) throws -> T {
        var coordinationError: NSError?
        var result: Result<T, Error>?
        NSFileCoordinator().coordinate(writingItemAt: root, options: [], error: &coordinationError) { _ in
            result = Result { try operation() }
        }
        if let coordinationError { throw coordinationError }
        guard let result else { throw CocoaError(.fileWriteUnknown) }
        return try result.get()
    }

    func list() throws -> [IncomingShare] {
        try withQueue { try pendingRecords() }
    }

    private var batchURL: URL { root.appending(path: "selection") }

    private func currentBatch() throws -> String? {
        guard FileManager.default.fileExists(atPath: batchURL.path) else { return nil }
        return try String(contentsOf: batchURL, encoding: .utf8)
    }

    func beginBatch() throws -> String {
        let batch = UUID().uuidString
        try withQueue { try Data(batch.utf8).write(to: batchURL, options: [.atomic, .completeFileProtection]) }
        return batch
    }

    func selection() throws -> [IncomingShare] {
        try withQueue {
            let entries = try pendingRecords()
            guard let batch = try currentBatch() else { return entries }
            return entries.filter { $0.batch == batch }
        }
    }

    func finishBatch(_ batch: String) throws {
        try withQueue {
            guard try currentBatch() == batch else { throw CocoaError(.userCancelled) }
            for entry in try pendingRecords() where entry.accountHash == nil && entry.batch != batch {
                try removeFiles(entry)
            }
        }
    }

    func removeUnclaimed(_ items: [IncomingShare]) throws {
        try withQueue {
            for entry in try pendingRecords() where entry.accountHash == nil && items.contains(where: {
                $0.id == entry.id && $0.batch == entry.batch && $0.lastDeliveryID == entry.lastDeliveryID
            }) { try removeFiles(entry) }
        }
    }

    private func pendingRecords() throws -> [IncomingShare] {
        let records = try FileManager.default.contentsOfDirectory(at: root, includingPropertiesForKeys: nil)
            .filter { $0.pathExtension == "json" && UUID(uuidString: $0.deletingPathExtension().lastPathComponent) != nil }
            .map { url in
                let entry = try JSONDecoder().decode(IncomingShare.self, from: Data(contentsOf: url))
                guard entry.id == url.deletingPathExtension().lastPathComponent else { throw CocoaError(.fileReadCorruptFile) }
                return entry
            }
        // An unclaimed copy can go to any account. Each claimed ID belongs to
        // a separate import, with its own destination and journal.
        var kept = records
        for entry in records where entry.accountHash == nil && !entry.sha256.isEmpty {
            if try storedCopy(of: entry, in: kept) != nil {
                try removeFiles(entry)
                kept.removeAll { $0.id == entry.id }
            }
        }
        return kept
    }

    private func storedCopy(of entry: IncomingShare, in records: [IncomingShare]) throws -> IncomingShare? {
        try records.first { candidate in
            guard candidate.accountHash == nil, entry.id != candidate.id, entry.matches(candidate) else { return false }
            // A previous discard may have removed the payload before its record.
            let url = try file(candidate)
            guard FileManager.default.fileExists(atPath: url.path) else { return false }
            let values = try url.resourceValues(forKeys: [.isRegularFileKey, .fileSizeKey])
            return values.isRegularFile == true && values.fileSize.map(Int64.init) == entry.size
        }
    }
    func write(_ record: IncomingShare) throws {
        _ = try file(record)
        try JSONEncoder().encode(record).write(to: root.appending(path: record.id + ".json"), options: [.atomic, .completeFileProtection])
    }

    func readable(_ entry: IncomingShare, account: String) throws -> IncomingShare {
        _ = try file(entry)
        let current = try JSONDecoder().decode(IncomingShare.self, from: Data(contentsOf: root.appending(path: entry.id + ".json")))
        guard current.id == entry.id, current.size >= 0, current.size == entry.size, current.name == entry.name,
              !current.sha256.isEmpty, current.sha256 == entry.sha256 else { throw CocoaError(.fileReadCorruptFile) }
        guard current.accountHash == nil || current.accountHash == Self.accountHash(account) else { throw CocoaError(.fileReadNoPermission) }
        return current
    }

    func claim(_ entry: IncomingShare, account: String, folder: String) throws -> IncomingShare {
        try withQueue {
            var current = try readable(entry, account: account)
            current.accountHash = Self.accountHash(account)
            current.folder = current.folder ?? folder
            try write(current)
            return current
        }
    }
    func stage(_ source: URL, name: String? = nil, batch: String? = nil, position: Int? = nil) throws -> IncomingShare {
        let access = source.startAccessingSecurityScopedResource(); defer { if access { source.stopAccessingSecurityScopedResource() } }
        let values = try source.resourceValues(forKeys: [.fileSizeKey, .isRegularFileKey])
        guard values.isRegularFile == true, let size = values.fileSize, size <= 100 * 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
        let id = UUID().uuidString
        let filename = name ?? source.lastPathComponent
        let provisional = IncomingShare(id: id, name: filename, size: Int64(size), sha256: "", batch: batch, position: position)
        let destination = try file(provisional), directory = destination.deletingLastPathComponent()
        var reserved = false
        var done = false
        defer { if reserved && !done { try? remove(provisional) } }

        try withQueue {
            var existing = try pendingRecords()
            func hasRoom() -> Bool { existing.count < 10 && existing.reduce(Int64(size), { $0 + $1.size }) <= 200 * 1024 * 1024 }
            if let batch {
                guard try currentBatch() == batch else { throw CocoaError(.userCancelled) }
                for old in existing where !hasRoom() && old.accountHash == nil && old.batch != batch {
                    try removeFiles(old)
                    existing.removeAll { $0.id == old.id }
                }
            }
            guard hasRoom() else {
                // Check a possible repeat by reading the source without taking a queue slot.
                guard existing.contains(where: { $0.accountHash == nil && !$0.sha256.isEmpty && $0.size == provisional.size && $0.canBeSameFile(as: provisional) }) else {
                    throw CocoaError(.fileWriteOutOfSpace)
                }
                return
            }
            try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true, attributes: [.protectionKey: FileProtectionType.complete])
            reserved = true
            try write(provisional)
        }
        if reserved {
            try FileManager.default.copyItem(at: source, to: destination)
            try FileManager.default.setAttributes([.protectionKey: FileProtectionType.complete], ofItemAtPath: destination.path)
        }
        let digest = try Self.digest(reserved ? destination : source, expectedSize: provisional.size)
        let final = IncomingShare(id: id, name: filename, size: provisional.size, sha256: digest, batch: batch, position: position)
        return try withQueue {
            if let batch, try currentBatch() != batch { throw CocoaError(.userCancelled) }
            let existing = try pendingRecords()
            if reserved && !existing.contains(where: { $0.id == id }) { throw CocoaError(.userCancelled) }
            if var duplicate = try storedCopy(of: final, in: existing) {
                // Reopen review on the next foreground without changing the import's ID.
                duplicate.lastDeliveryID = id
                duplicate.batch = batch
                duplicate.position = position
                try write(duplicate)
                if reserved { try removeFiles(provisional) }
                done = true
                return duplicate
            }
            guard reserved else { throw CocoaError(.fileWriteOutOfSpace) }
            try write(final)
            done = true
            return final
        }
    }
    private static var documentInboxes: [URL] {
        var inboxes = [URL.documentsDirectory.appending(path: "Inbox", directoryHint: .isDirectory)]
        if let bundle = Bundle.main.bundleIdentifier {
            inboxes.append(URL.temporaryDirectory.appending(path: bundle + "-Inbox", directoryHint: .isDirectory))
        }
        return inboxes
    }

    /// Open-in delivers an app-owned copy. Consume only regular files in the system inboxes.
    func receiveInboxDocument(_ url: URL, inboxes: [URL] = Self.documentInboxes) throws {
        let parent = url.deletingLastPathComponent().resolvingSymlinksInPath().standardizedFileURL.path
        guard url.isFileURL, inboxes.contains(where: { $0.resolvingSymlinksInPath().standardizedFileURL.path == parent }),
              try FileManager.default.attributesOfItem(atPath: url.path)[.type] as? FileAttributeType == .typeRegular else {
            throw CocoaError(.fileReadNoPermission)
        }
        defer { try? FileManager.default.removeItem(at: url) }
        if url.pathExtension.lowercased() == "dmsgselection" {
            guard try url.resourceValues(forKeys: [.fileSizeKey]).fileSize == 36,
                  let batch = try currentBatch(), try String(contentsOf: url, encoding: .utf8) == batch else {
                throw CocoaError(.fileReadCorruptFile)
            }
            return
        }
        let batch = try beginBatch()
        _ = try stage(url, batch: batch)
        try finishBatch(batch)
    }

    func stageText(_ text: String, batch: String? = nil, position: Int? = nil) throws -> IncomingShare {
        guard text.utf8.count <= 1024 * 1024 else { throw CocoaError(.fileReadTooLarge) }
        let temporary = root.appending(path: UUID().uuidString + ".txt")
        defer { try? FileManager.default.removeItem(at: temporary) }
        try Data(text.utf8).write(to: temporary, options: [.completeFileProtection])
        return try stage(temporary, name: "Shared text.txt", batch: batch, position: position)
    }
    func remove(_ record: IncomingShare) throws {
        try withQueue { try removeFiles(record) }
    }

    private func removeFiles(_ record: IncomingShare) throws {
        let directory = try file(record).deletingLastPathComponent()
        if FileManager.default.fileExists(atPath: directory.path) { try FileManager.default.removeItem(at: directory) }
        try FileManager.default.removeItem(at: root.appending(path: record.id + ".json"))
    }
}
