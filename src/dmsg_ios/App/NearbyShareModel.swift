import Foundation
import Observation
import UIKit
import UniformTypeIdentifiers
@preconcurrency import DMsgCore

enum NearbyFileSelection {
    case library([LibraryFile])
    case staged([IncomingShare])
}

final class IncomingNearbyReader: NearbyFileReader, @unchecked Sendable {
    let storage: IncomingShares
    let entry: IncomingShare
    let account: String
    private let lock = NSLock()
    private var openedHandle: FileHandle?
    private var validatedSize: UInt64?

    init(storage: IncomingShares, entry: IncomingShare, account: String) {
        self.storage = storage; self.entry = entry; self.account = account
    }

    deinit {
        try? openedHandle?.close()
    }

    func read(offset: UInt64, length: UInt32) throws -> Data {
        do {
            return try lock.withLock {
                let handle: FileHandle
                let size: UInt64
                if let existing = openedHandle, let cachedSize = validatedSize {
                    handle = existing
                    size = cachedSize
                } else {
                    let current = try storage.readable(entry, account: account)
                    let fileHandle = try FileHandle(forReadingFrom: storage.file(current))
                    openedHandle = fileHandle
                    validatedSize = UInt64(current.size)
                    handle = fileHandle
                    size = UInt64(current.size)
                }
                guard offset <= size, UInt64(length) <= size - offset else { throw CocoaError(.fileReadCorruptFile) }
                try handle.seek(toOffset: offset)
                guard let bytes = try handle.read(upToCount: Int(length)), bytes.count == Int(length) else { throw CocoaError(.fileReadCorruptFile) }
                return bytes
            }
        } catch { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
    }
}

/// Coordinates foreground face-to-face nearby sharing (`dmsg-nearby-share/1`) on iOS,
/// pairing Rust's `NearbyHost` (LAN TCP + blind relay) with Apple AWDL `Network.framework`
/// peer-to-peer bridges and lifecycle teardown on background or lock.
@MainActor @Observable
final class NearbyShareModel {
    struct Failure: Decodable, Equatable {
        let code: String
        let message: String
    }

    struct FileSummary: Decodable, Equatable, Identifiable {
        let index: UInt32
        let name: String
        let mime: String
        let size: UInt64
        var id: UInt32 { index }
    }

    struct Progress: Decodable, Equatable {
        let totalItems: UInt32
        let completedItems: UInt32
        let totalBytes: UInt64
        let bytes: UInt64
        let currentName: String?
    }

    struct PendingPeer: Decodable, Equatable, Identifiable {
        let peerId: String
        let sas: String
        let qrBound: Bool
        let transport: String
        let kind: String
        let files: [FileSummary]
        let packageSize: UInt64?
        let alias: String?
        var id: String { peerId }
    }

    struct ReceivedFile: Decodable, Equatable, Identifiable {
        let index: UInt32
        let fileId: String
        let versionId: String
        let name: String
        let size: UInt64
        var id: String { fileId }
    }

    struct PeerIdentity: Decodable, Equatable {
        let environment: String
        let account: String
        let device: String
        let handle: String?
        let status: String
    }

    struct ReceiveOutcome: Decodable, Equatable {
        let kind: String
        let files: [ReceivedFile]
        let packagePreview: SecretPackagePreview?
        let identity: PeerIdentity?

        static func == (lhs: ReceiveOutcome, rhs: ReceiveOutcome) -> Bool {
            lhs.kind == rhs.kind && lhs.files == rhs.files && lhs.packagePreview?.digest == rhs.packagePreview?.digest && lhs.identity == rhs.identity
        }
    }

    struct SendOutcome: Decodable, Equatable {
        let kind: String
        let sentItems: UInt32
        let bytes: UInt64
        let packageDigest: String?
        let identity: PeerIdentity?
    }

    struct ReceiveStatus: Decodable, Equatable {
        let id: UInt64
        let state: String
        let alias: String
        let discoverable: Bool
        let advert: String
        let pkHint: String
        let port: UInt16
        let addrs: [String]
        let offer: String
        let expiresAt: UInt64
        let relayReady: Bool
        let transport: String?
        let pendingPeers: [PendingPeer]
        let verificationCodes: [String]?
        let activePeer: String?
        let progress: Progress
        let outcome: ReceiveOutcome?
        let error: Failure?
        var active: Bool { state == "waiting" || state == "running" }
    }

    struct SendStatus: Decodable, Equatable {
        let id: UInt64
        let state: String
        let kind: String
        let transport: String?
        let sas: String?
        let transcript: String?
        let qrBound: Bool
        let peerLabel: String
        let shareJobId: String?
        let progress: Progress
        let outcome: SendOutcome?
        let error: Failure?
        var active: Bool {
            ["connecting", "awaiting_sas", "awaiting_accept", "running"].contains(state)
        }
    }

    struct Status: Decodable, Equatable {
        let receive: ReceiveStatus?
        let send: SendStatus?
    }

    struct ParsedOffer: Decodable {
        let offer: String
        let expiresAt: UInt64
        let addrs: [String]
        let advert: String?
        let hasRelay: Bool
        let pkHint: String
    }

    private(set) var status: Status?
    private(set) var peers: [DiscoveredReceiver] = []
    private(set) var browsing = false
    private(set) var working = false
    private(set) var localNetworkDenied = false
    private(set) var error: String?

    private var listener: NearbyAWDLListener?
    private var browser: NearbyAWDLBrowser?
    private var connectors: [NearbyAWDLConnector] = []
    private var receiveGeneration = 0
    private var closingReceive: Task<Void, Never>?
    private var browseGeneration = 0
    private var watcher: Task<Void, Never>?
    private var idleLease: IdleTimerLease?
    private var pendingSend: (id: UInt64, files: [IncomingShare])?
    private var epoch = 0
    private var reloadedFilesForReceiveId: UInt64?

    nonisolated static func groupedSas(_ sas: String) -> String {
        guard sas.count == 6 else { return sas }
        let idx = sas.index(sas.startIndex, offsetBy: 3)
        // Keep the groups in protocol order when embedded in right-to-left text.
        return "\(sas[..<idx])\u{00a0}\(sas[idx...])"
    }

    func startReceive(_ model: SessionModel, discoverable: Bool) async {
        guard !Task.isCancelled, model.unlocked, let engine = model.engine else { return }
        receiveGeneration += 1
        let generation = receiveGeneration
        let session = model.epoch
        epoch += 1
        watcher?.cancel()
        listener?.stop()
        listener = nil
        status = Status(receive: nil, send: status?.send)
        working = true
        defer { if generation == receiveGeneration { working = false } }
        await closingReceive?.value
        guard generation == receiveGeneration, session == model.epoch, !Task.isCancelled else { return }
        closingReceive = nil
        error = nil
        localNetworkDenied = false
        let alias = UIDevice.current.name
        do {
            let snap = try await engine.nearbyReceiveStart(alias: alias, discoverable: discoverable)
            guard generation == receiveGeneration, session == model.epoch, !Task.isCancelled else { return }
            let decoded: Status = try model.decode(snap)
            status = decoded
            if discoverable, let recv = decoded.receive, recv.active {
                listener = NearbyAWDLListener(
                    receiveId: recv.id,
                    advert: recv.advert,
                    alias: recv.alias,
                    pkHint: recv.pkHint,
                    engine: engine
                ) { [weak self] ok in
                    if !ok {
                        Task { @MainActor in if self?.receiveGeneration == generation { self?.localNetworkDenied = true } }
                    }
                }
            }
            watch(model)
        } catch {
            guard generation == receiveGeneration, session == model.epoch, !Task.isCancelled else { return }
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    func accept(_ model: SessionModel, peerId: String, folder: String, selected: [UInt32], shareIdentity: Bool) {
        guard let engine = model.engine else { return }
        error = nil
        do {
            let snap = try engine.nearbyReceiveAccept(peerId: peerId, folder: folder, selected: selected, shareIdentity: shareIdentity)
            status = try model.decode(snap)
            if status?.receive?.state == "running" { listener?.withdraw() }
            watch(model)
        } catch {
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    func reject(_ model: SessionModel, peerId: String) {
        guard let engine = model.engine else { return }
        error = nil
        do {
            let snap = try engine.nearbyReceiveReject(peerId: peerId)
            status = try model.decode(snap)
        } catch {
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    @discardableResult
    func closeReceive(_ model: SessionModel) -> Task<Void, Never>? {
        guard working || status?.receive?.active == true else { return closingReceive }
        receiveGeneration += 1
        let generation = receiveGeneration
        working = false
        listener?.stop()
        listener = nil
        guard let engine = model.engine else { return nil }
        let cancellation = Task {
            if let snap = try? await engine.nearbyReceiveCancel(), generation == receiveGeneration {
                status = try? model.decode(snap)
                updateIdleTimer()
            }
        }
        closingReceive = cancellation
        return cancellation
    }

    func startBrowse() {
        stopBrowse()
        localNetworkDenied = false
        browsing = true
        let generation = browseGeneration
        browser = NearbyAWDLBrowser(
            onPeers: { [weak self] discovered in
                Task { @MainActor in
                    guard let self, self.browseGeneration == generation else { return }
                    let own = self.status?.receive
                    self.peers = nearbyGroupReceivers(peers: discovered).filter { $0.advert != own?.advert || $0.pkHint != own?.pkHint }
                }
            },
            onDenied: { [weak self] in
                Task { @MainActor in
                    if self?.browseGeneration == generation { self?.localNetworkDenied = true }
                }
            }
        )
    }

    func stopBrowse() {
        browseGeneration += 1
        browser?.stop()
        browser = nil
        peers = []
        browsing = false
    }

    private func stopConnectors() {
        connectors.forEach { $0.stop() }
        connectors = []
    }

    private func destination(_ engine: MobileEngine, offer: String?, peer: DiscoveredReceiver?) -> NearbyDestination {
        stopConnectors()
        var bridges = peer?.routes.map { ($0.advert, $0.supportsPq) } ?? []
        if let offer, let json = try? nearbyParseOffer(text: offer, expectedEnv: nil),
           let parsed = try? makeDecoder().decode(ParsedOffer.self, from: Data(json.utf8)), let advert = parsed.advert {
            let name = peers.first { $0.advert == advert && $0.pkHint == parsed.pkHint }?.routes.first?.advert ?? advert
            bridges = [(name, false)]
        }
        connectors = bridges.compactMap { NearbyAWDLConnector(advert: $0.0, supportsPQ: $0.1, engine: engine) }
        return NearbyDestination(offer: offer, routes: peer?.routes ?? [], bridgeIds: connectors.map(\.bridgeId))
    }

    func sendFiles(
        _ model: SessionModel,
        offer: String?,
        peer: DiscoveredReceiver?,
        files: NearbyFileSelection,
        shareIdentity: Bool
    ) async {
        guard let engine = model.engine else { return }
        working = true
        error = nil
        defer { working = false }
        do {
            let snap: ObjectSnapshot
            switch files {
            case .library(let items):
                snap = try await engine.nearbySendFiles(destination: destination(engine, offer: offer, peer: peer),
                    files: items.map { NearbyFileItem(fileId: $0.id, versionId: $0.current) },
                    alias: UIDevice.current.name, shareIdentity: shareIdentity)
            case .staged(let entries):
                guard model.unlocked, !model.concealed, let account = model.session?.account else { throw CancellationError() }
                let storage = try IncomingShares()
                let items = try entries.map { try storage.readable($0, account: account) }
                let files = items.map { item in
                    let mime = UTType(filenameExtension: (item.name as NSString).pathExtension)?.preferredMIMEType ?? "application/octet-stream"
                    return NearbyStagedFile(name: item.name, mime: mime, size: UInt64(item.size), sha256: item.sha256)
                }
                snap = try await engine.nearbySendStagedFiles(destination: destination(engine, offer: offer, peer: peer),
                    files: files, readers: items.map { IncomingNearbyReader(storage: storage, entry: $0, account: account) },
                    alias: UIDevice.current.name, shareIdentity: shareIdentity)
            }
            status = try model.decode(snap)
            if case .staged(let entries) = files, let id = status?.send?.id { pendingSend = (id, entries) }
            watch(model)
        } catch {
            stopConnectors()
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    func sendVault(
        _ model: SessionModel,
        offer: String?,
        peer: DiscoveredReceiver?,
        input: SecretSnapshotInput,
        shareIdentity: Bool
    ) async {
        guard let engine = model.engine else { return }
        working = true
        error = nil
        defer { working = false }
        do {
            let snap = try await engine.nearbySendVault(
                destination: destination(engine, offer: offer, peer: peer),
                input: input,
                alias: UIDevice.current.name,
                shareIdentity: shareIdentity
            )
            status = try model.decode(snap)
            watch(model)
        } catch {
            stopConnectors()
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    func confirmSas(_ model: SessionModel) {
        guard let engine = model.engine else { return }
        do {
            status = try model.decode(try engine.nearbySendConfirmSas())
        } catch {
            self.error = CoreErrorMessage.message(error)
            model.report(error)
        }
    }

    func cancelSend(_ model: SessionModel) {
        stopConnectors()
        if let engine = model.engine {
            status = try? model.decode(engine.nearbySendCancel())
        }
        updateIdleTimer()
    }

    func background() {
        receiveGeneration += 1
        working = false
        epoch += 1
        watcher?.cancel()
        watcher = nil
        pendingSend = nil
        listener?.stop()
        listener = nil
        stopBrowse()
        stopConnectors()
        status = nil
        peers = []
        idleLease?.release()
        idleLease = nil
    }

    func reset() {
        background()
        error = nil
        localNetworkDenied = false
        reloadedFilesForReceiveId = nil
    }

    private func watch(_ model: SessionModel) {
        epoch += 1
        let current = epoch
        watcher?.cancel()
        updateIdleTimer()
        watcher = Task { @MainActor [weak self] in
            while !Task.isCancelled {
                try? await Task.sleep(for: .milliseconds(350))
                guard let self, current == self.epoch, let engine = model.engine else { return }
                if let next: Status = try? model.decode(engine.nearbyStatus()) {
                    if self.status != next { self.status = next }
                    if let pending = self.pendingSend, let send = next.send, pending.id == send.id, !send.active {
                        self.pendingSend = nil
                        if send.state == "done" {
                            do { try IncomingShares().removeUnclaimed(pending.files); await model.loadFileSummary() }
                            catch { model.reportFileError(error) }
                            guard !Task.isCancelled, current == self.epoch else { return }
                        }
                    }
                    if let recv = next.receive, !recv.active, recv.progress.completedItems > 0,
                       recv.outcome?.kind != "secret_package",
                       self.reloadedFilesForReceiveId != recv.id {
                        self.reloadedFilesForReceiveId = recv.id
                        await model.loadFiles()
                        guard !Task.isCancelled, current == self.epoch else { return }
                    }
                    if next.receive?.active != true {
                        self.listener?.stop()
                        self.listener = nil
                    }
                    if next.send?.active != true {
                        self.stopConnectors()
                    }
                    self.updateIdleTimer()
                    if next.receive?.active != true && next.send?.active != true {
                        return
                    }
                }
            }
        }
    }

    private func updateIdleTimer() {
        let active = status?.receive?.active == true || status?.send?.active == true
        if active {
            if idleLease == nil { idleLease = IdleTimerLease.acquire() }
        } else {
            idleLease?.release()
            idleLease = nil
        }
    }

    private func makeDecoder() -> JSONDecoder {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return decoder
    }
}
