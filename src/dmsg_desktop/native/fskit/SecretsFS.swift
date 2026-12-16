// Apple FSKit only. No FUSE compatibility layer, owner credential, or plaintext backing file.
import Foundation
import FSKit
import os

/// Fixed failure reasons only: never paths, names or content.
let diagnostics = Logger(subsystem: "net.dmsg.desktop.SecretFiles", category: "volume")

@main struct SecretsExtension: UnaryFileSystemExtension {
    var fileSystem: FSUnaryFileSystem & FSUnaryFileSystemOperations { SecretsFileSystem() }
}

final class SecretsFileSystem: FSUnaryFileSystem, FSUnaryFileSystemOperations {
    private enum State {
        case idle
        case loading(resource: FSPathURLResource, token: UUID, request: ContentRequest?)
        case loaded(resource: FSPathURLResource, volume: SecretVolume)
    }
    private var state: State = .idle
    let lifecycle = NSLock()

    /// Called under the lifecycle lock, including when a load finishes after unload.
    private func loading(_ token: UUID) -> Bool {
        if case .loading(_, let current, _) = state { return current == token }
        return false
    }

    func probeResource(resource: FSResource, replyHandler reply: @escaping (FSProbeResult?, Error?) -> Void) {
        guard resource is FSPathURLResource else { return reply(nil, POSIXError(.ENOTSUP)) }
        reply(.usable(name: "dMsg secret files", containerID: FSContainerIdentifier(uuid: UUID())), nil)
    }

    func loadResource(resource: FSResource, options: FSTaskOptions, replyHandler reply: @escaping (FSVolume?, Error?) -> Void) {
        guard let path = resource as? FSPathURLResource else { diagnostics.error("load refused: not a path resource"); return reply(nil, POSIXError(.EACCES)) }
        guard !options.taskOptions.contains("-f") else { diagnostics.error("load refused: force option"); return reply(nil, POSIXError(.EACCES)) }
        guard path.url.startAccessingSecurityScopedResource() else { diagnostics.error("load refused: no security-scoped access"); return reply(nil, POSIXError(.EACCES)) }
        let token = UUID()
        lifecycle.lock()
        guard case .idle = state else { lifecycle.unlock(); path.url.stopAccessingSecurityScopedResource(); return reply(nil, POSIXError(.EBUSY)) }
        state = .loading(resource: path, token: token, request: nil)
        lifecycle.unlock()
        // The daemon's socket, in the team's App Group container (see the daemon's `IPC_SOCKET`).
        let socket = path.url.appendingPathComponent("c").path
        let job = ContentRequest(path: socket, request: ["method": "metadata"]) { [weak self] result in
            guard let self else { return reply(nil, POSIXError(.EIO)) }
            do {
                let volume = try SecretVolume(socket: socket, metadata: result.get())
                self.lifecycle.lock()
                let live = self.loading(token)
                if live { self.state = .loaded(resource: path, volume: volume) }
                self.lifecycle.unlock()
                guard live else { volume.stop(); return reply(nil, POSIXError(.ECANCELED)) }
                self.containerStatus = .ready; reply(volume, nil); volume.watch()
            } catch {
                diagnostics.error("load refused: content service \((error as NSError).code, privacy: .public)")
                self.lifecycle.lock()
                let live = self.loading(token)
                if live { self.state = .idle }
                self.lifecycle.unlock()
                if live { path.url.stopAccessingSecurityScopedResource() }
                reply(nil, POSIXError(.EACCES))
            }
        }
        lifecycle.lock()
        let live = loading(token)
        if live { state = .loading(resource: path, token: token, request: job) }
        lifecycle.unlock()
        if !live { job.cancel() }
    }

    func unloadResource(resource: FSResource, options: FSTaskOptions, replyHandler reply: @escaping (Error?) -> Void) {
        lifecycle.lock()
        let previous = state
        state = .idle
        lifecycle.unlock()
        switch previous {
        case .idle: break
        case .loading(let path, _, let request):
            request?.cancel(); path.url.stopAccessingSecurityScopedResource()
        case .loaded(let path, let volume):
            volume.stop(); path.url.stopAccessingSecurityScopedResource()
        }
        reply(nil)
    }

}

final class SecretNode: FSItem {
    let number: UInt64
    let path: String
    let parentNumber: UInt64
    let entry: String?
    let generation: UInt64
    let size: UInt64
    /// Set only when the volume stops or the content version changes. An ended
    /// window keeps the item: macOS hands later opens of the path to this same item.
    var invalid = false
    var closed = true
    /// Ended windows whose cached bytes this module has cleared.
    var revoked: UInt64 = 0
    init(number: UInt64, path: String, parent: UInt64 = 2, entry: String?, generation: UInt64, size: UInt64) {
        self.number = number; self.path = path; self.parentNumber = parent; self.entry = entry; self.generation = generation; self.size = size
        super.init()
    }
}

final class SecretVolume: FSVolume, FSVolume.Handler, FSVolume.ReadWriteHandler, FSVolume.DataCacheHandler, FSVolume.AccessCheckHandler {
    let socket: String
    let owner: uid_t
    let windowMilliseconds: UInt64
    let root = SecretNode(number: 2, path: "", entry: nil, generation: 0, size: 0)
    let state = DispatchQueue(label: "net.dmsg.secrets.volume")
    let cache = DispatchQueue(label: "net.dmsg.secrets.cache")
    var nodes: [String: SecretNode] = [:]
    var jobs: [UUID: (SecretNode?, ContentRequest)] = [:]
    var active = true
    var watching = false
    var pollWork: DispatchWorkItem?
    var windows: [String: (String, UInt64)] = [:]
    var nextDirectory: UInt64 = 3

    init(socket: String, metadata: [String: Any]) throws {
        guard let uid = unsigned(metadata["owner_uid"], maximum: UInt64(UInt32.max)), uid == getuid(),
              let mode = metadata["authorization"] as? [String: Any], mode["type"] as? String == "macos_file_window",
              let window = unsigned(mode["window_ms"], maximum: 60000), window > 0 else { throw POSIXError(.EACCES) }
        self.socket = socket; owner = uid_t(uid); windowMilliseconds = window
        super.init(volumeID: FSVolume.Identifier(uuid: UUID()), volumeName: FSFileName(string: "dMsg secret files"))
        nodes[""] = root
        try install(metadata)
    }

    var maximumLinkCount: Int { 1 }
    var maximumNameLength: Int { 255 }
    var restrictsOwnershipChanges: Bool { true }
    var truncatesLongNames: Bool { false }
    var isDataCacheInhibited: Bool { false }
    var isAccessCheckInhibited: Bool { false }
    var supportedVolumeCapabilities: FSVolume.SupportedCapabilities { FSVolume.SupportedCapabilities() }
    var volumeStatistics: FSStatFSResult {
        let r = FSStatFSResult(fileSystemTypeName: "dmsgsecrets")
        r.blockSize = 4096; r.ioSize = 1048576; r.totalBlocks = 1; r.usedBlocks = 1
        r.totalFiles = state.sync { UInt64(nodes.count) }; return r
    }

    private func itemIdentifier(_ raw: UInt64) -> FSItem.Identifier {
        FSItem.Identifier(rawValue: raw) ?? .rootDirectory
    }

    func attributes(_ node: SecretNode) -> FSItem.Attributes {
        let a = FSItem.Attributes(); a.type = node.entry == nil ? .directory : .file
        a.mode = node.entry == nil ? 0o500 : 0o400; a.uid = owner; a.gid = getgid(); a.linkCount = 1
        a.fileID = itemIdentifier(node.number); a.parentID = itemIdentifier(node.parentNumber)
        a.size = node.size; a.allocSize = node.size; return a
    }

    // State queue only, except the initial construction before publication.
    func install(_ metadata: [String: Any]) throws {
        guard let entries = metadata["entries"] as? [[String: Any]], entries.count <= 64 else { throw POSIXError(.EIO) }
        var seen = Set<String>()
        var seenDirs = Set<String>([""])
        let maxGeneration: UInt64 = (UInt64(1) << 54) - 1
        for (index, entry) in entries.enumerated() {
            guard let id = entry["id"] as? String, let path = entry["path"] as? String,
                  let generation = unsigned(entry["generation"], maximum: maxGeneration), generation > 0,
                  let size = unsigned(entry["size"], maximum: 104857600), !path.isEmpty, path.utf8.count <= 1024,
                  !path.contains("\\"), !path.unicodeScalars.contains(where: CharacterSet.controlCharacters.contains),
                  seen.insert(path).inserted else { throw POSIXError(.EIO) }
            let parts = path.split(separator: "/", omittingEmptySubsequences: false)
            guard parts.count <= 8, parts.allSatisfy({ !$0.isEmpty && $0 != "." && $0 != ".." && $0.utf8.count <= 255 }) else { throw POSIXError(.EIO) }
            var directory = ""
            var parentNumber: UInt64 = 2
            for part in parts.dropLast() {
                directory += directory.isEmpty ? String(part) : "/" + part
                seenDirs.insert(directory)
                if nodes[directory] == nil { nodes[directory] = SecretNode(number: nextDirectory, path: directory, parent: parentNumber, entry: nil, generation: 0, size: 0); nextDirectory += 1 }
                parentNumber = nodes[directory]!.number
            }
            if let old = nodes[path], old.generation != generation {
                if !old.invalid { old.invalid = true; revoke(old) }
            }
            let revoked = unsigned(entry["revoked"]) ?? 0
            if nodes[path]?.generation != generation {
                let node = SecretNode(number: (UInt64(1) << 62) | (generation << 7) | UInt64(index), path: path, parent: parentNumber, entry: id, generation: generation, size: size)
                node.revoked = revoked; nodes[path] = node
            } else if let node = nodes[path], revoked > node.revoked {
                // A window ended or was revoked: the item stays, its cached bytes go.
                node.revoked = revoked; windows.removeValue(forKey: id); revoke(node, acknowledge: revoked)
            }
        }
        // Remove entries and empty directories that disappeared from the manifest.
        for (path, node) in Array(nodes) {
            if let entryId = node.entry {
                if !seen.contains(path) {
                    nodes.removeValue(forKey: path)
                    windows.removeValue(forKey: entryId)
                    if !node.invalid { node.invalid = true; revoke(node) }
                }
            } else if !seenDirs.contains(path) {
                nodes.removeValue(forKey: path)
            }
        }
    }

    func request(_ payload: [String: Any], node: SecretNode? = nil, completion: @escaping (Result<[String: Any], Error>) -> Void) {
        let id = UUID()
        let job = ContentRequest(path: socket, request: payload) { [weak self] result in
            guard let self else { return }
            self.state.async { self.jobs.removeValue(forKey: id); completion(result) }
        }
        jobs[id] = (node, job)
    }

    func watch() {
        state.async {
            guard self.active, !self.watching else { return }
            self.watching = true; self.pollMetadata()
        }
    }

    private func schedulePoll(delayMs: Int) {
        pollWork?.cancel()
        guard active, watching else { pollWork = nil; return }
        let work = DispatchWorkItem { [weak self] in self?.pollMetadata() }
        pollWork = work
        state.asyncAfter(deadline: .now() + .milliseconds(delayMs), execute: work)
    }

    private func pollMetadata() {
        pollWork = nil
        guard active else { return }
        request(["method": "metadata"]) { result in
            do { try self.install(result.get()) } catch {
                diagnostics.error("metadata refused: \((error as NSError).code, privacy: .public)")
                self.stopOnQueue(); return
            }
            // Poll quickly while a read window is active so revocations settle well within 3s;
            // back off 10x while idle to avoid waking the CPU 5 times per second.
            self.schedulePoll(delayMs: self.windows.isEmpty ? 2000 : 250)
        }
    }

    func acknowledge(_ node: SecretNode, revoked: UInt64, failed: Bool) {
        guard let entry = node.entry else { return }
        request(["method": "acknowledge", "entry": entry, "revoked": revoked, "failed": failed]) { _ in }
    }

    /// Clear the item's kernel caches; confirm `revoked` to the daemon, and any failure.
    func revoke(_ node: SecretNode, acknowledge revoked: UInt64? = nil) {
        // Never hold the state queue while FSKit can call back into this volume.
        cache.async {
            let closed = self.state.sync { node.closed }
            let error = closed ? nil : self.setCacheState(for: node, cacheMode: .none, coherencyType: .noCache, action: .revoke)
            self.state.async {
                let failed = error != nil && !node.closed
                if failed { diagnostics.error("cache revocation failed: \((error as NSError?)?.code ?? 0, privacy: .public)") }
                if failed || revoked != nil { self.acknowledge(node, revoked: revoked ?? node.revoked, failed: failed) }
                if failed { self.stopOnQueue() }
            }
        }
    }

    func stopOnQueue() {
        guard active else { return }; active = false
        pollWork?.cancel(); pollWork = nil
        diagnostics.info("volume stopped serving content")
        for (_, job) in jobs.values { job.cancel() }; jobs.removeAll()
        for node in nodes.values where node.entry != nil { node.invalid = true; revoke(node) }
        windows.removeAll()
    }
    func stop() { state.async { self.stopOnQueue() } }

    func activateVolume(options: FSTaskOptions, replyHandler reply: @escaping (FSActivateResult?, Error?) -> Void) { reply(FSActivateResult(rootItem: root), nil) }
    func deactivateVolume(options: FSDeactivateOptions, replyHandler reply: @escaping (Error?) -> Void) { stop(); reply(nil) }
    func mount(options: FSTaskOptions, replyHandler reply: @escaping (Error?) -> Void) { reply(nil) }
    func unmount(replyHandler reply: @escaping () -> Void) { stop(); reply() }
    func synchronize(flags: FSSyncFlags, replyHandler reply: @escaping (Error?) -> Void) { reply(nil) }
    func getAttributes(_ desiredAttributes: FSItem.GetAttributesRequest, of item: FSItem, context: FSContext, replyHandler reply: @escaping (FSGetAttributesResult?, Error?) -> Void) {
        guard let node = item as? SecretNode else { return reply(nil, POSIXError(.EINVAL)) }; reply(FSGetAttributesResult(attributes: attributes(node)), nil)
    }
    func setAttributes(_ newAttributes: FSItem.SetAttributesRequest, on item: FSItem, context: FSContext, replyHandler reply: @escaping (FSSetAttributesResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func lookupItem(named name: FSFileName, in directory: FSItem, context: FSContext, replyHandler reply: @escaping (FSLookupItemResult?, Error?) -> Void) {
        guard let parent = directory as? SecretNode, parent.entry == nil, let nameString = name.string, !nameString.contains("/"), nameString != ".", nameString != ".." else { return reply(nil, POSIXError(.ENOENT)) }
        state.async { let path = parent.path.isEmpty ? nameString : parent.path + "/" + nameString; guard let node = self.nodes[path], !node.invalid else { return reply(nil, POSIXError(.ENOENT)) }; reply(FSLookupItemResult(foundItem: node, itemName: name, itemAttributes: self.attributes(node)), nil) }
    }
    func reclaimItem(_ item: FSItem, replyHandler reply: @escaping (Error?) -> Void) { reply(nil) }
    func readSymbolicLink(_ item: FSItem, context: FSContext, replyHandler reply: @escaping (FSReadSymlinkResult?, Error?) -> Void) { reply(nil, POSIXError(.ENOTSUP)) }
    func createItem(named name: FSFileName, type: FSItem.ItemType, in directory: FSItem, attributes newAttributes: FSItem.SetAttributesRequest, context: FSContext, replyHandler reply: @escaping (FSCreateItemResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func createSymbolicLink(named name: FSFileName, in directory: FSItem, attributes newAttributes: FSItem.SetAttributesRequest, linkContents contents: FSFileName, context: FSContext, replyHandler reply: @escaping (FSCreateSymlinkResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func createLink(to item: FSItem, named name: FSFileName, in directory: FSItem, context: FSContext, replyHandler reply: @escaping (FSCreateLinkResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func removeItem(_ item: FSItem, named name: FSFileName, from directory: FSItem, context: FSContext, replyHandler reply: @escaping (FSRemoveItemResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func renameItem(_ item: FSItem, inDirectory sourceDirectory: FSItem, named sourceName: FSFileName, to destinationName: FSFileName, inDirectory destinationDirectory: FSItem, overItem: FSItem?, context: FSContext, replyHandler reply: @escaping (FSRenameItemResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
    func enumerateDirectory(_ directory: FSItem, startingAt cookie: FSDirectoryCookie, verifier: FSDirectoryVerifier, attributes: FSItem.GetAttributesRequest?, packer: FSDirectoryEntryPacker, context: FSContext, replyHandler reply: @escaping (FSEnumerateDirectoryResult?, Error?) -> Void) {
        guard let parent = directory as? SecretNode, parent.entry == nil else { return reply(nil, POSIXError(.ENOTDIR)) }
        state.async {
            let prefix = parent.path.isEmpty ? "" : parent.path + "/"
            let children = self.nodes.values.filter { !$0.path.isEmpty && !$0.invalid && $0.path.hasPrefix(prefix) && !$0.path.dropFirst(prefix.count).contains("/") }.sorted { $0.path < $1.path }
            guard cookie.rawValue <= children.count else { return reply(nil, POSIXError(.EINVAL)) }
            for index in Int(cookie.rawValue)..<children.count {
                let node = children[index]; let name = String(node.path.dropFirst(prefix.count))
                if !packer.packEntry(name: FSFileName(string: name), itemType: node.entry == nil ? .directory : .file, itemID: self.itemIdentifier(node.number), nextCookie: FSDirectoryCookie(UInt64(index + 1)), attributes: self.attributes(node)) { break }
            }
            reply(FSEnumerateDirectoryResult(verifier: 1), nil)
        }
    }
    func checkAccess(to item: FSItem, requestedAccess access: FSVolume.AccessMask, context: FSContext, replyHandler reply: @escaping (FSCheckAccessResult?, Error?) -> Void) {
        let directory = (item as? SecretNode)?.entry == nil
        // Read/list, read metadata and directory search only. All mutation and executable-file access is denied.
        let allowed: UInt = (1 << 1) | (1 << 7) | (1 << 9) | (1 << 11) | (directory ? (1 << 3) : 0)
        reply(FSCheckAccessResult(accessAllowed: context.realUserID == Int(owner) && context.effectiveUserID == Int(owner) && access.rawValue & ~allowed == 0), nil)
    }
    private func expireOnQueue(_ node: SecretNode) {
        guard let entry = node.entry, let window = windows[entry] else { return }
        guard let now = try? continuousMilliseconds(), now < window.1 else {
            windows.removeValue(forKey: entry); revoke(node); return
        }
    }

    func open(_ item: FSItem, modes: FSVolume.OpenModes, cacheMode: FSVolume.DataCacheMode, context: FSContext, replyHandler reply: @escaping (FSOpenItemResult?, Error?) -> Void) {
        guard let node = item as? SecretNode, context.realUserID == Int(owner), context.effectiveUserID == Int(owner), !modes.contains(.write) else { return reply(nil, POSIXError(.EACCES)) }
        state.async { self.expireOnQueue(node); guard self.active, !node.invalid else { return reply(nil, POSIXError(.EACCES)) }; node.closed = false; reply(FSOpenItemResult(grantedCoherency: .noCache), nil) }
    }
    func close(_ item: FSItem, context: FSContext, replyHandler reply: @escaping () -> Void) {
        state.async {
            if let node = item as? SecretNode { node.closed = true; for (pending, job) in self.jobs.values where pending === node { job.cancel() } }
            reply()
        }
    }
    // After a window ends its cache state is revoked, and the kernel asks again before
    // the next open reads. Grant only `noCache`: the bytes stay uncached and each read
    // still needs a live window.
    func upgrade(_ item: FSItem, cacheMode: FSVolume.DataCacheMode, context: FSContext, replyHandler reply: @escaping (FSUpgradeItemResult?, Error?) -> Void) {
        guard let node = item as? SecretNode, context.realUserID == Int(owner), context.effectiveUserID == Int(owner) else { return reply(nil, POSIXError(.EACCES)) }
        state.async { guard self.active, !node.invalid else { return reply(nil, POSIXError(.EACCES)) }; reply(FSUpgradeItemResult(grantedCoherency: .noCache), nil) }
    }
    func read(from item: FSItem, at offset: off_t, length: Int, into buffer: FSMutableFileDataBuffer, replyHandler reply: @escaping (FSReadFileResult?, Error?) -> Void) {
        guard let node = item as? SecretNode, let entry = node.entry, offset >= 0, (0...1048576).contains(length) else { return reply(nil, POSIXError(.EINVAL)) }
        state.async {
            self.expireOnQueue(node)
            guard self.active, !node.invalid, !node.closed, self.jobs.values.filter({ $0.0 != nil }).count < 64 else { return reply(nil, POSIXError(.EACCES)) }
            self.request(["method": "read", "entry": entry, "generation": node.generation, "offset": UInt64(offset), "length": length], node: node) { result in
                do {
                    let value = try result.get()
                    guard self.active, !node.invalid, !node.closed, let encoded = value["base64url"] as? String,
                          let grant = value["grant"] as? [String: Any], let request = grant["request_id"] as? String,
                          let remaining = unsigned(grant["remaining_ms"], maximum: 60000), remaining > 0,
                          let candidate = unsigned(grant["monotonic_deadline_ms"]) else { throw POSIXError(.EACCES) }
                    var base64 = encoded.replacingOccurrences(of: "-", with: "+").replacingOccurrences(of: "_", with: "/"); base64 += String(repeating: "=", count: (4 - base64.count % 4) % 4)
                    guard var bytes = Data(base64Encoded: base64), bytes.count <= length, UInt64(bytes.count) <= node.size.saturatingSubtract(UInt64(offset)) else { throw POSIXError(.EIO) }
                    defer { bytes.resetBytes(in: 0..<bytes.count) }
                    let now = try continuousMilliseconds()
                    guard now < candidate, candidate - now <= self.windowMilliseconds else { throw POSIXError(.EACCES) }
                    if let old = self.windows[entry], old.0 == request { self.windows[entry] = (request, min(old.1, candidate)) }
                    else {
                        let wasIdle = self.windows.isEmpty
                        self.windows[entry] = (request, candidate)
                        if wasIdle && self.watching { self.schedulePoll(delayMs: 250) }
                        self.state.asyncAfter(deadline: .now() + .milliseconds(Int(candidate - now))) {
                            guard self.windows[entry]?.0 == request else { return }
                            self.windows.removeValue(forKey: entry)
                            self.revoke(node); self.watch()
                        }
                    }
                    guard let deadline = self.windows[entry]?.1, try continuousMilliseconds() < deadline else { throw POSIXError(.EACCES) }
                    let copied = buffer.withUnsafeMutableBytes { destination -> Bool in
                        guard bytes.count <= destination.count else { return false }
                        bytes.withUnsafeBytes { source in if !bytes.isEmpty { destination.baseAddress!.copyMemory(from: source.baseAddress!, byteCount: bytes.count) } }
                        return true
                    }
                    guard copied, try continuousMilliseconds() < deadline else {
                        _ = buffer.withUnsafeMutableBytes { $0.initializeMemory(as: UInt8.self, repeating: 0) }
                        throw POSIXError(.EACCES)
                    }
                    reply(FSReadFileResult(bytesRead: bytes.count, itemAttributes: self.attributes(node)), nil)
                } catch { reply(nil, POSIXError(.EACCES)) }
            }
        }
    }
    func write(contents: Data, to item: FSItem, at offset: off_t, replyHandler reply: @escaping (FSWriteFileResult?, Error?) -> Void) { reply(nil, POSIXError(.EROFS)) }
}

private extension UInt64 { func saturatingSubtract(_ other: UInt64) -> UInt64 { self >= other ? self - other : 0 } }
