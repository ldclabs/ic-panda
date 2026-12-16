import Foundation
import Network
import dnssd
@preconcurrency import DMsgCore

extension DiscoveredReceiver {
    var rowID: [String] { [advert, pkHint] }
}

private let nearbyServiceType = "_dmsg-share._tcp"
private let nearbyMaxFrameBytes = 1_114_176

private func makePeerToPeerParameters() -> NWParameters {
    let params = NWParameters.tcp
    params.includePeerToPeer = true
    return params
}

/// Pumps 4-byte big-endian length-prefixed frames between an `NWConnection` and a
/// Rust `BridgeTransport` slot (`nearbyBridgeOpen` / `Push` / `Pull` / `Close`).
private final class FramedAWDLBridge: @unchecked Sendable {
    let bridgeId: UInt64
    private let connection: NWConnection
    private let engine: MobileEngine
    private let queue: DispatchQueue
    private let onClose: (@Sendable () -> Void)?
    private var writerTask: Task<Void, Never>?
    private var closed = false

    init(connection: NWConnection, engine: MobileEngine, bridgeId: UInt64, queue: DispatchQueue, onClose: (@Sendable () -> Void)? = nil) {
        self.connection = connection
        self.engine = engine
        self.bridgeId = bridgeId
        self.queue = queue
        self.onClose = onClose
    }

    func start(outgoing: Bool = false) {
        queue.async {
            guard !self.closed else { return }
            self.connection.stateUpdateHandler = { [weak self] state in
                guard let self else { return }
                switch state {
                case .ready: self.readNextHeader()
                case .failed, .cancelled: self.stop()
                default: break
                }
            }
            if !outgoing { self.connection.start(queue: self.queue) }
            let engine = self.engine
            let bridgeId = self.bridgeId
            self.writerTask = Task.detached { [weak self] in
                // An alternate route should not occupy a receiver slot until Rust tries it.
                var needsConnection = outgoing
                do {
                    while !Task.isCancelled, let frame = try await engine.nearbyBridgePull(bridgeId: bridgeId) {
                        guard let self, !Task.isCancelled else { return }
                        if needsConnection {
                            self.queue.async {
                                guard !self.closed else { return }
                                self.connection.start(queue: self.queue)
                            }
                            needsConnection = false
                        }
                        try await self.sendFramed(frame)
                    }
                } catch { }
                self?.stop()
            }
        }
    }

    private func sendFramed(_ frame: Data) async throws {
        var packet = Data(capacity: 4 + frame.count)
        var length = UInt32(frame.count).bigEndian
        withUnsafeBytes(of: &length) { packet.append(contentsOf: $0) }
        packet.append(frame)
        try await withCheckedThrowingContinuation { (continuation: CheckedContinuation<Void, Error>) in
            connection.send(content: packet, completion: .contentProcessed { error in
                if let error {
                    continuation.resume(throwing: error)
                } else {
                    continuation.resume()
                }
            })
        }
    }

    private func receiveExact(count: Int, accumulated: Data = Data(), then completion: @escaping @Sendable (Data) -> Void) {
        let remaining = count - accumulated.count
        guard remaining > 0 else {
            completion(accumulated)
            return
        }
        connection.receive(minimumIncompleteLength: 1, maximumLength: remaining) { [weak self] content, _, isComplete, error in
            guard let self, !self.closed else { return }
            if error != nil {
                self.stop()
                return
            }
            guard let content, !content.isEmpty else {
                self.stop()
                return
            }
            var buffer = accumulated
            if buffer.isEmpty {
                if content.count == count {
                    completion(content)
                    return
                }
                buffer = Data(capacity: count)
            }
            buffer.append(content)
            if buffer.count == count {
                completion(buffer)
            } else if isComplete {
                self.stop()
            } else {
                self.receiveExact(count: count, accumulated: buffer, then: completion)
            }
        }
    }

    private func readNextHeader() {
        receiveExact(count: 4) { [weak self] header in
            guard let self, !self.closed else { return }
            let length = header.withUnsafeBytes { raw in
                Int(raw.loadUnaligned(as: UInt32.self).bigEndian)
            }
            guard length > 0, length <= nearbyMaxFrameBytes else {
                self.stop()
                return
            }
            self.readBody(length: length)
        }
    }

    private func readBody(length: Int) {
        receiveExact(count: length) { [weak self] body in
            guard let self, !self.closed else { return }
            let engine = self.engine
            let bridgeId = self.bridgeId
            Task.detached { [weak self] in
                do {
                    try await engine.nearbyBridgePush(bridgeId: bridgeId, frame: body)
                    guard let self else { return }
                    self.queue.async {
                        guard !self.closed else { return }
                        self.readNextHeader()
                    }
                } catch {
                    self?.stop()
                }
            }
        }
    }

    func stop() {
        queue.async {
            guard !self.closed else { return }
            self.closed = true
            self.writerTask?.cancel()
            self.writerTask = nil
            self.connection.stateUpdateHandler = nil
            self.connection.cancel()
            self.engine.nearbyBridgeClose(bridgeId: self.bridgeId)
            self.onClose?()
        }
    }
}

/// Foreground AWDL + Bonjour listener advertising `_dmsg-share._tcp` with `includePeerToPeer = true`.
final class NearbyAWDLListener: @unchecked Sendable {
    private let queue = DispatchQueue(label: "net.dmsg.nearby.awdl.listener")
    private let engine: MobileEngine
    private var listener: NWListener?
    private var bridges: [FramedAWDLBridge] = []

    init(receiveId: UInt64, advert: String, alias: String, pkHint: String, engine: MobileEngine, onState: @escaping @Sendable (Bool) -> Void) {
        self.engine = engine
        let params = makePeerToPeerParameters()
        guard let listener = try? NWListener(using: params) else {
            onState(false)
            return
        }
        let txt = NWTXTRecord(["v": "1", "n": alias, "p": pkHint, "pq": "1"])
        var service = NWListener.Service(name: advert, type: nearbyServiceType, domain: nil, txtRecord: txt)
        service.noAutoRename = true
        listener.service = service
        listener.stateUpdateHandler = { state in
            switch state {
            case .ready:
                onState(true)
            case .failed, .waiting:
                onState(false)
            default:
                break
            }
        }
        listener.newConnectionHandler = { [weak self] connection in
            guard let self else {
                connection.cancel()
                return
            }
            guard let bridgeId = try? self.engine.nearbyBridgeOpen(receiveId: receiveId, supportsPq: false) else {
                connection.cancel()
                return
            }
            let bridge = FramedAWDLBridge(connection: connection, engine: self.engine, bridgeId: bridgeId, queue: self.queue) { [weak self] in
                self?.bridges.removeAll { $0.bridgeId == bridgeId }
            }
            self.bridges.append(bridge)
            bridge.start()
        }
        self.listener = listener
        listener.start(queue: queue)
    }

    private func cancelListener() {
        listener?.stateUpdateHandler = nil
        listener?.newConnectionHandler = nil
        listener?.cancel()
        listener = nil
    }

    /// Stop announcing once a sender is accepted. Its bridge continues the transfer.
    func withdraw() {
        queue.async { self.cancelListener() }
    }

    func stop() {
        queue.async {
            self.cancelListener()
            for bridge in self.bridges {
                bridge.stop()
            }
            self.bridges.removeAll()
        }
    }
}

/// Continuous AWDL + Bonjour browser for `_dmsg-share._tcp` peers (`includePeerToPeer = true`).
final class NearbyAWDLBrowser: @unchecked Sendable {
    private let queue = DispatchQueue(label: "net.dmsg.nearby.awdl.browser")
    private var browser: NWBrowser?

    init(onPeers: @escaping @Sendable ([DiscoveredPeer]) -> Void, onDenied: @escaping @Sendable () -> Void) {
        let params = NWParameters()
        params.includePeerToPeer = true
        let descriptor = NWBrowser.Descriptor.bonjourWithTXTRecord(type: nearbyServiceType, domain: nil)
        let browser = NWBrowser(for: descriptor, using: params)
        browser.stateUpdateHandler = { state in
            if case .waiting(let error) = state, case .dns(let code) = error, Int(code) == kDNSServiceErr_PolicyDenied {
                onDenied()
            }
        }
        browser.browseResultsChangedHandler = { results, _ in
            let peers: [DiscoveredPeer] = results.compactMap { result in
                guard case .service(let name, _, _, _) = result.endpoint,
                      case .bonjour(let record) = result.metadata, record["v"] == "1" else { return nil }
                return DiscoveredPeer(advert: name, alias: nearbySanitizeAlias(raw: record["n"] ?? "dMsg Device"),
                                      pkHint: record["p"] ?? "", host: "", port: 0, transport: "awdl",
                                      supportsPq: record["pq"] == "1")
            }
            onPeers(peers)
        }
        self.browser = browser
        browser.start(queue: queue)
    }

    func stop() {
        queue.async {
            self.browser?.stateUpdateHandler = nil
            self.browser?.browseResultsChangedHandler = nil
            self.browser?.cancel()
            self.browser = nil
        }
    }
}

/// Outgoing Apple AWDL + Bonjour `NWConnection` bound to a Rust `BridgeTransport`.
final class NearbyAWDLConnector: @unchecked Sendable {
    private let queue = DispatchQueue(label: "net.dmsg.nearby.awdl.client")
    private let bridge: FramedAWDLBridge
    let bridgeId: UInt64

    init?(advert: String, supportsPQ: Bool, engine: MobileEngine) {
        guard let bridgeId = try? engine.nearbyBridgeOpen(receiveId: nil, supportsPq: supportsPQ) else {
            return nil
        }
        self.bridgeId = bridgeId
        let endpoint = NWEndpoint.service(name: advert, type: nearbyServiceType, domain: "local.", interface: nil)
        let connection = NWConnection(to: endpoint, using: makePeerToPeerParameters())
        self.bridge = FramedAWDLBridge(connection: connection, engine: engine, bridgeId: bridgeId, queue: queue)
        self.bridge.start(outgoing: true)
    }

    func stop() {
        bridge.stop()
    }
}
