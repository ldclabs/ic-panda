import XCTest
import CoreImage
import SwiftUI
import CryptoKit
import UniformTypeIdentifiers
@preconcurrency import DMsgCore
@testable import dMsg

final class CoreBridgeTests: XCTestCase {
    func testPostQuantumPairingCodeFitsInOneQRCode() throws {
        let token = String(repeating: "aY2_j-zT", count: 330)
        let cgImage = try XCTUnwrap(QRCode.image(token)?.cgImage)
        let detector = try XCTUnwrap(CIDetector(ofType: CIDetectorTypeQRCode, context: nil, options: nil))
        let feature = detector.features(in: CIImage(cgImage: cgImage)).first as? CIQRCodeFeature
        XCTAssertEqual(feature?.messageString, token)
    }

    class NoHardware: Platform, @unchecked Sendable {
        func get(name: String) throws -> Data? { nil }
        func set(name: String, secret: Data) throws { throw MobileError.Failure(code: "UNAVAILABLE") }
        func delete(name: String) throws {}
        func presence() -> UInt8 { 0 }
        func hardwareTier() -> String? { nil }
        func createSecret(biometryOnly: Bool) throws -> HardwareSecret { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func openSecret(handle: Data, context: Data, biometryOnly: Bool) throws -> Data { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func supportsBiometryOnly() -> Bool { false }
        func authorizeKeys(reason: String, biometryOnly: Bool, handles: [Data]) throws -> UInt64 { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func prepareSignature(reason: String, biometryOnly: Bool, handle: Data, message: Data) throws -> UInt64 { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func signPrepared(preparation: UInt64) throws -> Data { throw MobileError.Failure(code: "CANCELLED") }
        func releasePrepared(preparation: UInt64) {}
        func biometryState() -> Data? { nil }
        func createSigning(biometryOnly: Bool) throws -> SigningKey { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func deleteSigning(handle: Data) throws {}
        func authorize(reason: String, biometryOnly: Bool) throws -> UInt64 { throw MobileError.Failure(code: "CANCELLED") }
        func signAuthorized(authorization: UInt64, handle: Data, message: Data) throws -> Data { throw MobileError.Failure(code: "CANCELLED") }
        func releaseAuthorization(authorization: UInt64) {}
        func createAnchor() throws -> SigningKey { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func signAnchor(handle: Data, message: Data) throws -> Data { throw MobileError.Failure(code: "HARDWARE_UNAVAILABLE") }
        func confirm(requestId: String, digest: String, reason: String) throws { throw MobileError.Failure(code: "CANCELLED") }
        func cancelPresence() {}
    }

    /// The simulator fixture supplies only the platform callbacks. Rust owns real keys, storage and session transitions.
    final class FixtureHardware: NoHardware, @unchecked Sendable {
        private let lock = NSLock()
        private var slots: [String: Data] = [:]
        private let anchor = P256.Signing.PrivateKey()
        private let secret = SymmetricKey(size: .bits256).withUnsafeBytes { Data($0) }
        override func presence() -> UInt8 { 1 }
        override func hardwareTier() -> String? { "se-p256-v1" }
        override func get(name: String) throws -> Data? { lock.withLock { slots[name] } }
        override func set(name: String, secret: Data) throws { lock.withLock { slots[name] = secret } }
        override func delete(name: String) throws { _ = lock.withLock { slots.removeValue(forKey: name) } }
        override func createSecret(biometryOnly: Bool) throws -> HardwareSecret {
            HardwareSecret(handle: Data([1]), context: Data([2]), secret: secret)
        }
        override func openSecret(handle: Data, context: Data, biometryOnly: Bool) throws -> Data {
            guard handle == Data([1]), context == Data([2]) else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
            return secret
        }
        override func createAnchor() throws -> SigningKey { SigningKey(publicKey: anchor.publicKey.x963Representation, handle: Data([3])) }
        override func signAnchor(handle: Data, message: Data) throws -> Data {
            guard handle == Data([3]) else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
            return try anchor.signature(for: message).rawRepresentation
        }
    }

    @MainActor
    func testSystemShareKeepsTheURLWhenTheProviderAlsoOffersATitle() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let store = try IncomingShares(root: base)
        let url = try XCTUnwrap(URL(string: "https://example.test/article"))
        let provider = NSItemProvider(item: url as NSURL, typeIdentifier: UTType.url.identifier)
        provider.suggestedName = "Article title"
        provider.registerDataRepresentation(forTypeIdentifier: UTType.plainText.identifier, visibility: .all) { complete in
            complete(Data("Article title".utf8), nil); return nil
        }

        try await IncomingAttachment(provider: provider).stage(in: store)

        let entry = try XCTUnwrap(store.list().first)
        XCTAssertEqual(try String(contentsOf: store.file(entry), encoding: .utf8), url.absoluteString)
    }

    @MainActor
    func testSystemSharesKeepTheirNamesAndImportOnceIntoTheSelectedFolder() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base.appending(path: "app"))
        let store = try IncomingShares(root: base.appending(path: "shared"))
        let engine = try await MobileEngine.open(directory: paths.workspace.path, staging: paths.staging.path, platform: FixtureHardware())
        let session = try await engine.createLocalAccount()
        let account = try XCTUnwrap(session.account)
        let core = try engine.scoped(generation: session.generation)
        _ = try await core.createFolder(parent: "root", name: "Receipts")
        let root = try await core.files(folder: "root")
        let folder = try XCTUnwrap(JSONDecoder().decode(LibraryListing.self, from: Data(root.json.utf8)).folders.first?.id)

        let png = UIGraphicsImageRenderer(size: CGSize(width: 16, height: 16)).pngData { context in
            context.fill(CGRect(x: 0, y: 0, width: 16, height: 16))
        }
        let photo = NSItemProvider()
        photo.suggestedName = "Receipt"
        photo.registerDataRepresentation(forTypeIdentifier: UTType.png.identifier, visibility: .all) { complete in
            complete(png, nil); return nil
        }
        let image = IncomingAttachment(provider: photo)
        let first = try await image.stage(in: store)
        let details = try IncomingAttachment.fileDetails(store.file(first), first.name)
        XCTAssertEqual(details.name, "Receipt.png")
        XCTAssertNotNil(details.image)
        photo.suggestedName = "Another export"
        try await image.stage(in: store)
        let repeated = try XCTUnwrap(store.list().first)
        XCTAssertEqual(repeated.id, first.id)
        XCTAssertNotNil(repeated.lastDeliveryID)
        let source = base.appending(path: "Notes.txt")
        try Data("From Files".utf8).write(to: source)
        let document = NSItemProvider(item: source as NSURL, typeIdentifier: UTType.fileURL.identifier)
        try await IncomingAttachment(provider: document).stage(in: store)
        let entries = try store.list()
        XCTAssertEqual(entries.count, 2)
        XCTAssertEqual(Set(entries.map(\.name)), ["Receipt.png", "Notes.txt"])
        for entry in entries {
            let reader = IncomingNearbyReader(storage: store, entry: entry, account: account)
            let end = UInt64(entry.size) - 3
            XCTAssertEqual(try reader.read(offset: end, length: 3), try Data(contentsOf: store.file(entry)).suffix(3))
            XCTAssertNil(try store.list().first { $0.id == entry.id }?.accountHash)
            let record = try paths.prepareSharedImport(entry, from: store, account: account, folder: folder)
            XCTAssertThrowsError(try store.claim(entry, account: "another-account", folder: "root"))
            XCTAssertThrowsError(try IncomingNearbyReader(storage: store, entry: entry, account: "another-account").read(offset: 0, length: 1))
            for _ in 0..<2 {
                let retry = try paths.prepareSharedImport(entry, from: store, account: account, folder: "root")
                XCTAssertEqual(retry.handle, record.handle)
                XCTAssertEqual(retry.folder, folder)
                _ = try await core.importFile(name: retry.handle, folder: retry.folder, sharedId: entry.id, operation: OperationToken())
            }
            try paths.finishImport(paths.staging.appending(path: record.handle))
            try store.remove(entry)
        }
        let imported = try await core.files(folder: folder)
        let files = try JSONDecoder().decode(LibraryListing.self, from: Data(imported.json.utf8)).files
        XCTAssertEqual(files.count, entries.count)
        for entry in entries { XCTAssertEqual(files.first { $0.name == entry.name }?.sha256, entry.sha256) }
        XCTAssertTrue(try store.list().isEmpty)
        try await engine.shutdown()
    }

    @MainActor
    func testNearbyReceiveUsesTheRememberedWorkspaceChoice() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        let root = try await MobileEngine.open(directory: base.appending(path: "account").path,
            staging: base.appending(path: "staging").path, platform: FixtureHardware())
        let session = try await root.createLocalAccount()
        let model = SessionModel()
        model.installFixtures(session, items: [], engine: try root.scoped(generation: session.generation))
        let share = model.nearbyShare
        XCTAssertFalse(model.nearbyDiscoveryEnabled)
        await share.startReceive(model, discoverable: model.nearbyDiscoveryEnabled)
        let first = try XCTUnwrap(share.status?.receive)
        XCTAssertFalse(first.discoverable)
        model.setNearbyDiscovery(true)
        await share.startReceive(model, discoverable: model.nearbyDiscoveryEnabled)
        let enabled = try XCTUnwrap(share.status?.receive)
        XCTAssertTrue(enabled.active && enabled.discoverable)
        XCTAssertNotEqual(first.advert, enabled.advert)
        await share.closeReceive(model)?.value
        XCTAssertEqual(share.status?.receive?.active, false)
        await share.startReceive(model, discoverable: model.nearbyDiscoveryEnabled)
        XCTAssertEqual(share.status?.receive?.discoverable, true)
        try await captureNearbyReceive(model)
        model.setNearbyDiscovery(false)
        await share.closeReceive(model)?.value
        await share.startReceive(model, discoverable: model.nearbyDiscoveryEnabled)
        XCTAssertEqual(share.status?.receive?.discoverable, false)
        await share.closeReceive(model)?.value
        try await root.shutdown()
    }

    @MainActor
    func testBonjourPublishesOneServiceAndWithdrawsItOnClose() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        let root = try await MobileEngine.open(directory: base.appending(path: "account").path,
            staging: base.appending(path: "staging").path, platform: FixtureHardware())
        let session = try await root.createLocalAccount()
        let model = SessionModel()
        model.installFixtures(session, items: [], engine: try root.scoped(generation: session.generation))
        let share = model.nearbyShare
        await share.startReceive(model, discoverable: true)
        let receive = try XCTUnwrap(share.status?.receive)
        let (updates, continuation) = AsyncStream<[DiscoveredPeer]>.makeStream()
        let browser = NearbyAWDLBrowser(onPeers: { continuation.yield($0) }, onDenied: { continuation.finish() })
        defer { browser.stop(); continuation.finish() }
        let appeared = expectation(description: "Bonjour publishes one receiver")
        let withdrawn = expectation(description: "Bonjour withdraws the receiver")
        let observer = Task {
            var seen = false
            for await routes in updates {
                let names = Set(routes.filter { $0.pkHint == receive.pkHint }.map(\.advert))
                if !names.isEmpty {
                    XCTAssertEqual(names, [receive.advert])
                    if !seen { seen = true; appeared.fulfill() }
                } else if seen { withdrawn.fulfill(); return }
            }
        }
        defer { observer.cancel() }
        await fulfillment(of: [appeared], timeout: 12)
        await share.closeReceive(model)?.value
        await fulfillment(of: [withdrawn], timeout: 12)
        try await root.shutdown()
    }

    @MainActor
    private func captureNearbyReceive(_ model: SessionModel) async throws {
        let scene = try XCTUnwrap(UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }.first)
        let window = UIWindow(windowScene: scene)
        let hosting = UIHostingController(rootView: AnyView(EmptyView()))
        window.rootViewController = hosting
        window.isHidden = false
        defer { window.isHidden = true }
        let looks: [(String, ColorScheme, DynamicTypeSize)] = [
            ("en", .light, .large), ("zh-Hans", .dark, .large), ("ar", .light, .accessibility2)
        ]
        for (language, scheme, size) in looks {
            hosting.rootView = AnyView(NavigationStack { NearbyReceiveSheet() }
                .environment(model).environment(\.locale, Locale(identifier: language))
                .environment(\.layoutDirection, language == "ar" ? .rightToLeft : .leftToRight)
                .environment(\.colorScheme, scheme).environment(\.dynamicTypeSize, size))
            window.overrideUserInterfaceStyle = scheme == .dark ? .dark : .light
            hosting.view.setNeedsLayout()
            hosting.view.layoutIfNeeded()
            try await Task.sleep(for: .milliseconds(250))
            let image = UIGraphicsImageRenderer(bounds: window.bounds).image { _ in
                window.drawHierarchy(in: window.bounds, afterScreenUpdates: true)
            }
            let shot = XCTAttachment(image: image)
            shot.name = "nearby-receive-" + language
            shot.lifetime = .keepAlways
            add(shot)
        }
    }

    @MainActor
    func testEncryptedMailDraftRestoresAfterReopeningAndUnlocking() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        let hardware = FixtureHardware()
        let directory = base.appending(path: "account").path, staging = base.appending(path: "staging").path
        let composition = EmailComposition(initialTo: "peer@example.test", initialSubject: "Re: Agenda",
                                           replyDraftID: "original", inReplyTo: "message-id", threadId: "thread")
        let draft = EmailDraft(fromAddress: "sender@example.test", toText: "peer@example.test", ccText: "cc@example.test",
                               bccText: "private@example.test", subject: "Unsaved agenda", bodyText: "Last line before locking",
                               attachments: [.init(file: "file-id", version: "v1", name: "notes.txt", size: 54)])
        do {
            let root = try await MobileEngine.open(directory: directory, staging: staging, platform: hardware)
            let session = try await root.createLocalAccount()
            let model = SessionModel()
            model.installFixtures(session, items: [], engine: try root.scoped(generation: session.generation))
            model.lifecycle = .active
            await model.mailEditor.load(model)
            model.mailEditor.open(composition, model: model)
            model.mailEditor.edit(draft, id: composition.id, model: model)
            model.immediateBackgroundLock = true
            model.background()
            XCTAssertNil(model.mailEditor.active)
            XCTAssertNil(model.mailEditor.draft(composition.id))
            try await root.shutdown()
            let files = FileManager.default.enumerator(atPath: directory)
            while let path = files?.nextObject() as? String {
                if let bytes = FileManager.default.contents(atPath: directory + "/" + path) {
                    XCTAssertNil(bytes.range(of: Data(draft.bodyText.utf8)))
                    XCTAssertNil(bytes.range(of: Data(draft.bccText.utf8)))
                }
            }
        }
        let root = try await MobileEngine.open(directory: directory, staging: staging, platform: hardware)
        let locked = try await root.sessionState()
        XCTAssertEqual(locked.state, "locked")
        let unlocked = try await root.unlockFast()
        let model = SessionModel()
        model.installFixtures(unlocked, items: [], engine: try root.scoped(generation: unlocked.generation))
        model.lifecycle = .active
        await model.mailEditor.load(model)
        XCTAssertEqual(model.mailEditor.active, composition)
        XCTAssertEqual(model.mailEditor.draft(composition.id), draft)
        model.mailEditor.edit(nil, id: composition.id, model: model)
        model.mailEditor.close(model)
        try await model.mailEditor.flush(model)
        model.mailEditor.reset()
        await model.mailEditor.load(model)
        XCTAssertNil(model.mailEditor.active)
        XCTAssertNil(model.mailEditor.draft(composition.id))
    }

    func testOfflineAccountRestartsWithItsOwnVault() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let hardware = FixtureHardware()
        let directory = base.appending(path: "account").path, staging = base.appending(path: "staging").path
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        let itemID: String
        do {
            let root = try await MobileEngine.open(directory: directory, staging: staging, platform: hardware)
            let created = try await root.createLocalAccount()
            XCTAssertEqual(created.accountKind, "local"); XCTAssertEqual(created.account, "00000000000000000000")
            let engine = try root.scoped(generation: created.generation)
            let detail = try await engine.saveItem(id: nil, revision: nil, edit: VaultEdit(title: "Local fixture", kind: "note", notes: "Device only", favorite: false, tags: [], fields: [], files: nil))
            let name = "00000000000000000000/dmsg-import-fixture/sample.txt"
            let file = URL(fileURLWithPath: staging).appending(path: name)
            try FileManager.default.createDirectory(at: file.deletingLastPathComponent(), withIntermediateDirectories: true)
            try Data("offline file".utf8).write(to: file)
            _ = try await engine.importFile(name: name, folder: "root", sharedId: nil, operation: OperationToken())
            itemID = detail.item.id
            XCTAssertEqual(detail.item.saveState, "local_only"); XCTAssertFalse(detail.item.synced)
            _ = try await engine.lock()
        }
        let root = try await MobileEngine.open(directory: directory, staging: staging, platform: hardware)
        let locked = try await root.sessionState()
        XCTAssertEqual(locked.state, "locked")
        let reopened = try await root.unlockFast()
        let engine = try root.scoped(generation: reopened.generation)
        let item = try await engine.vaultItem(id: itemID, revision: nil)
        XCTAssertEqual(item.item.notes, "Device only"); XCTAssertEqual(reopened.pendingSync, 0)
        let listing = try await engine.files(folder: "root")
        let result = try XCTUnwrap(JSONSerialization.jsonObject(with: Data(listing.json.utf8)) as? [String: Any])
        let files = try XCTUnwrap(result["files"] as? [[String: Any]])
        XCTAssertEqual(files.first?["name"] as? String, "sample.txt")
        XCTAssertEqual(files.first?["size"] as? Int, 12)
        let fileID = try XCTUnwrap(files.first?["id"] as? String)
        _ = try await engine.updateFileMetadata(id: fileID, before: FileMetadata(tags: [], note: "", starred: false),
                                                after: FileMetadata(tags: ["财务"], note: "", starred: false))
        let tags = try await engine.fileTags()
        XCTAssertEqual(try JSONDecoder().decode([FileTagCount].self, from: Data(tags.json.utf8)),
                       [FileTagCount(tag: "财务", files: 1)])
    }

    func testRealRustBridgeStartsLockedAndRejectsContentAndForeignCallbacks() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        var engine = try await MobileEngine.open(directory: base.appending(path: "account").path,
            staging: base.appending(path: "imports").path, platform: NoHardware())
        let initial = try await engine.sessionState()
        XCTAssertNotEqual(initial.state, "unlocked")
        XCTAssertFalse(initial.passkeyAvailable)
        XCTAssertFalse(initial.loginRenewable)
        XCTAssertEqual(initial.accountKind, "none")
        do { _ = try await engine.createLocalAccount(); XCTFail("Created a hardware workspace without hardware") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCAL_HARDWARE_UNAVAILABLE") }
        let denied = try await engine.sessionState()
        XCTAssertEqual(denied.state, "logged_out"); XCTAssertNil(denied.account)
        engine = try engine.scoped(generation: denied.generation)
        do { _ = try await engine.beginPasskey(operation: .login, credentialId: nil); XCTFail("Passkey without hardware/configuration") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "UNSUPPORTED_PROTOCOL") }
        do { _ = try await engine.beginPasskey(operation: .resetSessions, credentialId: nil); XCTFail("A capacity reset needs its failed credential") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "INVALID_INPUT") }
        let recovery = try await engine.recoveryWarning()
        XCTAssertEqual(recovery.json, "null")
        do { _ = try await engine.hardwareSecurity(); XCTFail("Locked hardware management") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        do { _ = try await engine.secretHealth(); XCTFail("Locked secret health read") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        do { _ = try await engine.vaultPage(query: "", kind: nil, favoritesOnly: false, offset: 0, limit: 20); XCTFail("Locked content read") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        do { _ = try await engine.completeLogin(callback: "https://evil.example/#abc"); XCTFail("Foreign callback") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "INVALID_INPUT") }
        let locked = try await engine.lock()
        XCTAssertGreaterThan(locked.generation, initial.generation)
        let operation = OperationToken()
        operation.cancel()
        do { _ = try await engine.sync(automatic: false, operation: operation); XCTFail("Cancelled operation ran") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "CANCELLED") }
        let oldForeground = engine.controlGeneration()
        engine.suspend()
        do { _ = try await engine.resume(expectedGeneration: oldForeground); XCTFail("Late foreground resumed background work") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        do { _ = try await engine.configureInbox(mode: "paid", allow: [], operation: OperationToken()); XCTFail("Paid policy enabled through the free iOS API") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "INVALID_INPUT") }
        engine.lockNow()
        do { _ = try await engine.sessionState(); XCTFail("Suspended operation") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        let resumed = try await engine.resume(expectedGeneration: engine.controlGeneration())
        XCTAssertNotEqual(resumed.state, "unlocked")
        do { _ = try await engine.initializeAccount(); XCTFail("Stale UI handle started a mutation") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        let current = try engine.scoped(generation: resumed.generation)
        let currentState = try await current.sessionState()
        XCTAssertEqual(currentState.generation, resumed.generation)
        do { _ = try await engine.recoveryWarning(); XCTFail("Stale security observation") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        do { _ = try await engine.profileAvatar(url: "https://assets.dmsg.net/avatar.png"); XCTFail("Stale avatar fetch") }
        catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        try await engine.shutdown()
    }

    func testSeHybridCodecRoundTripAndTamperRejection() throws {
        let p256Handle = Data(repeating: 0x31, count: 427)
        let kemHandle = Data(repeating: 0x72, count: 1592)
        let encodedHandle = try SeHybridCodec.encodeHandle(p256: p256Handle, mlkem: kemHandle)
        let decodedHandle = try SeHybridCodec.decodeHandle(encodedHandle)
        XCTAssertEqual(decodedHandle.p256, p256Handle)
        XCTAssertEqual(decodedHandle.mlkem, kemHandle)

        var badHandle = encodedHandle
        badHandle[0] ^= 0xff
        XCTAssertThrowsError(try SeHybridCodec.decodeHandle(badHandle))
        XCTAssertThrowsError(try SeHybridCodec.decodeHandle(encodedHandle.dropLast()))

        if #available(iOS 26.0, *) {
            let staticP256 = P256.KeyAgreement.PrivateKey()
            let ephemeralP256 = P256.KeyAgreement.PrivateKey()
            let staticKem = try MLKEM768.PrivateKey()

            let encP256Secret = try ephemeralP256.sharedSecretFromKeyAgreement(with: staticP256.publicKey)
            let kemResult = try staticKem.publicKey.encapsulate()
            let peerPub = ephemeralP256.publicKey.x963Representation
            let context = try SeHybridCodec.encodeContext(p256Public: peerPub, mlkemCiphertext: kemResult.encapsulated)
            XCTAssertEqual(context.count, SeHybridCodec.hybridContextBytes)
            XCTAssertEqual(context.first, 2)

            let createdSecret = SeHybridCodec.combine(
                mlkemSecret: kemResult.sharedSecret,
                p256Secret: encP256Secret,
                p256Public: peerPub,
                mlkemCiphertext: kemResult.encapsulated
            )

            let parsed = try SeHybridCodec.decodeContext(context)
            let decP256Secret = try staticP256.sharedSecretFromKeyAgreement(with: P256.KeyAgreement.PublicKey(x963Representation: parsed.p256Public))
            let decKemSecret = try staticKem.decapsulate(parsed.mlkemCiphertext)
            let openedSecret = SeHybridCodec.combine(
                mlkemSecret: decKemSecret,
                p256Secret: decP256Secret,
                p256Public: parsed.p256Public,
                mlkemCiphertext: parsed.mlkemCiphertext
            )
            XCTAssertEqual(openedSecret.count, 32)
            XCTAssertEqual(createdSecret, openedSecret)

            var tampered = context
            tampered[tampered.count - 1] ^= 0x01
            let parsedTampered = try SeHybridCodec.decodeContext(tampered)
            let badKemSecret = try staticKem.decapsulate(parsedTampered.mlkemCiphertext)
            let badOpened = SeHybridCodec.combine(
                mlkemSecret: badKemSecret,
                p256Secret: decP256Secret,
                p256Public: parsedTampered.p256Public,
                mlkemCiphertext: parsedTampered.mlkemCiphertext
            )
            XCTAssertNotEqual(createdSecret, badOpened)

            var wrongVersion = context
            wrongVersion[0] = 4
            XCTAssertThrowsError(try SeHybridCodec.decodeContext(wrongVersion))
        }
    }
}
