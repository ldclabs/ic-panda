import XCTest
import Observation
import UIKit
@preconcurrency import DMsgCore
@testable import dMsg

@MainActor
final class FileLibraryTests: XCTestCase {
    func testFileFailuresPreserveSessionRevocationAndIgnoreCancellation() async throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: base, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: base) }
        let engine = try await MobileEngine.open(directory: base.appending(path: "account").path,
            staging: base.appending(path: "imports").path, platform: CoreBridgeTests.NoHardware())
        let model = SessionModel()
        try await model.installEngineFixture(engine)
        // Model a view still showing its old account when the native session has ended.
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: "test-account", deviceId: "test-device",
            pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [], engine: engine)
        XCTAssertNil(model.fileFailureMessage(CocoaError(.userCancelled)))
        XCTAssertNil(model.fileFailureMessage(MobileError.Failure(code: "CANCELLED")))
        XCTAssertTrue(model.unlocked)
        XCTAssertNotNil(model.fileFailureMessage(MobileError.Failure(code: "UNAVAILABLE")))
        let epoch = model.epoch
        model.fileOperations.insert("restore:test")
        let adopted = expectation(description: "Adopt the current native session")
        withObservationTracking { _ = model.epoch } onChange: { adopted.fulfill() }
        XCTAssertNil(model.fileFailureMessage(MobileError.Failure(code: "DEVICE_NOT_APPROVED")))
        XCTAssertTrue(model.unlocked)
        await fulfillment(of: [adopted], timeout: 5)
        XCTAssertFalse(model.unlocked)
        XCTAssertGreaterThan(model.epoch, epoch)
        XCTAssertTrue(model.cloudBackups.isEmpty)
        XCTAssertTrue(model.fileOperations.isEmpty)
    }

    func testBackupAdmissionDoesNotReportSkippedWorkAsQueued() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let queued = try decoder.decode(BackupAdmission.self, from: Data(#"{"started":[{"upload_id":"new"}],"skipped":[]}"#.utf8))
        XCTAssertTrue(queued.accepted)
        for (reason, accepted) in [("backed_up", true), ("in_progress", true), ("too_large", false), ("not_local", false), ("future_reason", false)] {
            let result = try decoder.decode(BackupAdmission.self, from: Data("{\"started\":[],\"skipped\":[{\"reason\":\"\(reason)\"}]}".utf8))
            XCTAssertEqual(result.accepted, accepted)
            XCTAssertNotEqual(result.message, queued.message, "\(reason) must not claim that a new transfer was queued")
        }
        XCTAssertFalse(BackupAdmission(started: [], skipped: []).accepted)
    }

    func testHistoricalAvailabilityUsesTheSelectedVersion() {
        let file = LibraryFile(id: "file", name: "report.pdf", mime: "application/pdf", size: 200,
            current: "new", sha256: "new-hash", status: "backed_up", versions: 2, local: true, folder: "folder")
        let version = LibraryVersion(id: "old", size: 100, sha256: "old-hash", createdAt: 20,
            current: false, local: false, status: "backed_up")
        let historical = version.file(in: file)
        XCTAssertFalse(historical.canOpen)
        XCTAssertEqual(historical.current, "old")
        XCTAssertEqual(historical.sha256, "old-hash")
        XCTAssertEqual(historical.folder, "folder")
        XCTAssertEqual(historical.size, 100)
    }

    func testCloudSearchFiltersBothNamesAndOriginalFolders() {
        let a = CloudBackup(uploadId: "a", name: "Notes.pdf", size: 20, bytes: 40, needsRoot: false, local: false, path: ["Projects"], committedAt: 10)
        let b = CloudBackup(uploadId: "b", name: "Notes.pdf", size: 10, bytes: 20, needsRoot: false, local: true, path: ["Personal"], committedAt: 20)
        XCTAssertEqual(FileSort.name.backups([a,b], query: " PROJECTS ").map(\.id), ["a"])
        XCTAssertEqual(FileSort.date.backups([a,b], query: "NOTES").map(\.id), ["b","a"])
        XCTAssertEqual(FileSort.size.backups([a,b], query: "").map(\.id), ["a","b"])
        XCTAssertTrue(FileSort.name.backups([a,b], query: "not found").isEmpty)
    }

    func testMissingDatesStillUseAStableNameOrder() {
        let a = LibraryFile(id: "a", name: "a.txt", mime: "text/plain", size: 1, current: "v", sha256: "", status: "local", versions: 1)
        let b = LibraryFile(id: "b", name: "b.txt", mime: "text/plain", size: 1, current: "v", sha256: "", status: "local", versions: 1, updatedAt: 0)
        XCTAssertEqual(FileSort.date.files([b,a]).map(\.id), ["a","b"])
    }

    func testUnknownAndZeroBackupSizesUseTheSameNameTieBreak() {
        let unknown = CloudBackup(uploadId: "z", name: "Z.txt", size: nil, bytes: 12, needsRoot: true, local: false)
        let empty = CloudBackup(uploadId: "a", name: "A.txt", size: 0, bytes: 16, needsRoot: false, local: true)
        XCTAssertEqual(FileSort.size.backups([unknown, empty], query: "").map(\.id), ["a", "z"])
        XCTAssertEqual(FileSort.size.backups([empty, unknown], query: "").map(\.id), ["a", "z"])
    }

    func testCapacityNeverUnderflowsWhenReservationsExceedSpace() {
        XCTAssertNil(FileBackupCapacity(backupMaxFileBytes: nil, storageLimit: nil, committed: 10, reserved: 10).remaining)
        XCTAssertEqual(FileBackupCapacity(backupMaxFileBytes: 100, storageLimit: 100, committed: 80, reserved: 30).remaining, 0)
        XCTAssertEqual(FileBackupCapacity(backupMaxFileBytes: 100, storageLimit: 100, committed: 60, reserved: 10).remaining, 30)
    }

    func testFileErrorsDoNotReferToSecretSnapshotLimits() {
        let failure = fileFailure(MobileError.Failure(code: "QUOTA_EXCEEDED"))
        XCTAssertFalse(failure.contains("8 MiB"))
        XCTAssertNotEqual(fileFailureCode("INTEGRITY_FAILED"), fileFailureCode("NETWORK_UNAVAILABLE"))
    }

    func testNamesRejectPathsControlsAndOverlongUnicode() {
        for name in ["", "  ", ".", "..", "a/b", "a\\b", "a\nb", "a\u{7f}", String(repeating: "文", count: 256)] {
            XCTAssertFalse(FileNameEditor.valid(name), name)
        }
        XCTAssertTrue(FileNameEditor.valid(" 项目 notes.txt "))
        XCTAssertTrue(FileNameEditor.valid(String(repeating: "文", count: 255)))
    }

    func testFileRequestsDecodeWhatTheCoreSends() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let link = try decoder.decode(FileRequest.self, from: Data("""
        {"request_id":"r1","url":"https://dmsg.net/r/a/r1#k","title":"Tax","instructions":"","label":"Ada","expires_at":5,"max_total_bytes":6,
         "created_at":1,"revoked_at":null,"status":"full","files":2,"bytes":3,"last_stored_at":4,"unread":true,"last_checked_at":null}
        """.utf8))
        XCTAssertEqual(link.id, "r1"); XCTAssertEqual(link.label, "Ada"); XCTAssertTrue(link.active); XCTAssertTrue(link.unread)
        XCTAssertEqual(link.stateTitle, String(localized: "Full"))
        let blind = try decoder.decode(FileRequest.self, from: Data("""
        {"request_id":"r2","url":null,"title":null,"instructions":null,"label":null,"expires_at":5,"max_total_bytes":6,
         "created_at":1,"revoked_at":2,"status":"revoked","files":0,"bytes":0,"last_stored_at":null,"unread":false,"last_checked_at":null}
        """.utf8))
        XCTAssertNil(blind.url); XCTAssertNil(blind.title); XCTAssertFalse(blind.active)
        XCTAssertEqual(blind.stateTitle, String(localized: "Link closed"))

        let file = try decoder.decode(ReceivedFile.self, from: Data("""
        {"request_id":"r1","upload_id":"u1","state":"saved","name":"a.pdf","mime":"application/pdf","size":9,"sender":{"name":"Ada","note":"Hi"},
         "replaces":"u0","sent_at":1,"stored_at":2,"bytes":10,"received_at":3,"withdrawn_at":null,"saved_file":"f1"}
        """.utf8))
        XCTAssertEqual(file.id, "u1"); XCTAssertEqual(file.sender?.name, "Ada"); XCTAssertEqual(file.replaces, "u0"); XCTAssertEqual(file.savedFile, "f1")
        let unreadable = try decoder.decode(ReceivedFile.self, from: Data("""
        {"request_id":"r1","upload_id":"u2","state":"unreadable","name":null,"mime":null,"size":null,"sender":null,
         "replaces":null,"sent_at":null,"stored_at":2,"bytes":10,"received_at":null,"withdrawn_at":null,"saved_file":null}
        """.utf8))
        XCTAssertNil(unreadable.name); XCTAssertNil(unreadable.sender)

        let capacity = try decoder.decode(FileBackupCapacity.self, from: Data(#"{"backup_max_file_bytes":1,"storage_limit":2,"committed":0,"reserved":0,"file_request_limit":10}"#.utf8))
        XCTAssertEqual(capacity.fileRequestLimit, 10)
        let unknown = try decoder.decode(FileBackupCapacity.self, from: Data(#"{"backup_max_file_bytes":null,"storage_limit":null,"committed":0,"reserved":0,"file_request_limit":null}"#.utf8))
        XCTAssertNil(unknown.fileRequestLimit)
        XCTAssertEqual(fileLimit(100 * 1024 * 1024), "100 MiB")
        XCTAssertEqual(fileLimit(1000 * 1024 * 1024), "1000 MiB")
        XCTAssertEqual(fileLimit(2048 * 1024 * 1024), "2 GiB")
        XCTAssertEqual(fileLimit(1), "1 B")
        XCTAssertEqual(fileLimit(512 * 1024), "512 KiB")
    }

    func testSnapshotImportDisplaysRolesAndCustomNamesButKeepsTheSelectionID() throws {
        typealias Field = SecretPackagePreview.Preview.Field
        let decoder = JSONDecoder()
        let fields = try decoder.decode([Field].self, from: Data(#"""
        [{"id":"f0_credential","type":"concealed","label":"","role":"credential"},
         {"id":"f1","type":"text","label":"Region"},
         {"id":"f2","type":"concealed","label":""}]
        """#.utf8))
        XCTAssertEqual(fields.map(\.title), [vaultFieldName("credential"), "Region", vaultFieldKindTitle("concealed")])
        XCTAssertEqual(fields.first?.id, "f0_credential")
    }

    func testFileLinksDecodeAsTheCoreWritesThemAndExplainTheirState() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let made = try decoder.decode(FileLink.self, from: Data(#"""
        {"source":{"type":"file_version"},"share_id":"share","file":"file","version":"version","name":"a.png","size":2048,
         "url":"https://dmsg.net/s/share#key","expires_at":1794000000000,"max_downloads":5,"password":false,"show_profile":true,
         "created_at":1,"last_checked_at":null,"revoked_at":null,"state":"active","downloads":2}
        """#.utf8))
        XCTAssertEqual(made.id, "share")
        XCTAssertEqual(made.showProfile, true)
        XCTAssertTrue(made.active)
        XCTAssertFalse(made.isSecretSnapshot)
        XCTAssertEqual(made.url, "https://dmsg.net/s/share#key")
        XCTAssertEqual(made.downloadsText, "2 / 5")
        // A link made on another device carries no file, name or URL.
        let elsewhere = try decoder.decode(FileLink.self, from: Data(#"""
        {"source":null,"share_id":"other","file":null,"version":null,"name":null,"size":null,"url":null,
         "expires_at":1,"max_downloads":0,"password":true,"created_at":1,"state":"expired","downloads":9}
        """#.utf8))
        XCTAssertNil(elsewhere.url)
        XCTAssertNil(elsewhere.showProfile)
        XCTAssertFalse(elsewhere.active)
        XCTAssertEqual(elsewhere.downloadsText, 9.formatted())
        let snapshot = try decoder.decode(FileLink.self, from: Data(#"""
        {"source":{"type":"vault_snapshot"},"share_id":"secret","expires_at":1,"max_downloads":1,"password":false,"state":"active","downloads":0}
        """#.utf8))
        XCTAssertTrue(snapshot.isSecretSnapshot)
        let titles = ["active", "revoked", "expired", "exhausted"].map { state in
            FileLink(shareId: "s", expiresAt: 1, maxDownloads: 0, password: false, state: state, downloads: 0).stateTitle
        }
        XCTAssertEqual(Set(titles).count, 4)
    }

    func testFileLinkTargetsNameTheirSourceAndTheSizeLimit() {
        func file(size: UInt64) -> LibraryFile {
            LibraryFile(id: "file", name: "a.png", mime: "image/png", size: size, current: "version", sha256: "", status: "local", versions: 1)
        }
        let local = FileLinkTarget(file: file(size: FileLinkTarget.maxBytes), remote: false)
        XCTAssertFalse(local.tooLarge)
        XCTAssertFalse(local.remote)
        XCTAssertEqual(local.id, "version:file:version")
        XCTAssertTrue(FileLinkTarget(file: file(size: FileLinkTarget.maxBytes + 1), remote: true).tooLarge)
        let backup = CloudBackup(uploadId: "upload", name: "b.png", size: 10, bytes: 20, needsRoot: false, local: false)
        let remote = FileLinkTarget(backup: backup)
        XCTAssertTrue(remote.remote)
        XCTAssertEqual(remote.id, "backup:upload")
        XCTAssertFalse(remote.tooLarge)
    }

    func testTransferAtFullBytesRetainsVerificationAndCommitMeaning() {
        XCTAssertNotEqual(FileTransferProgressView.title(stage: "verifying", failed: false), FileTransferProgressView.title(stage: "done", failed: false))
        XCTAssertNotEqual(FileTransferProgressView.title(stage: "committing", failed: false), FileTransferProgressView.title(stage: "done", failed: false))
        XCTAssertNotEqual(FileTransferProgressView.title(stage: "downloading", failed: false), FileTransferProgressView.title(stage: "downloading", failed: true))
    }

    func testThumbnailWaiterDoesNotRetryOrRecacheAfterReset() async throws {
        let imageURL = FileManager.default.temporaryDirectory.appending(path: "thumb-\(UUID().uuidString).png")
        let png = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).pngData { context in
            UIColor.systemGreen.setFill(); context.fill(context.format.bounds)
        }
        try png.write(to: imageURL)
        defer { try? FileManager.default.removeItem(at: imageURL) }

        let engine = ThumbnailTestEngine(noHandle: .init())
        await engine.configure(imagePath: imageURL.path, holdFirstOpen: true)
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked",
            account: "040g2081040g2081040g", deviceId: "fixture-device", pendingSync: 0, conflicts: 0,
            approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false,
            passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [], engine: engine)
        model.lifecycle = .active
        let file = LibraryFile(id: "img", name: "photo.png", mime: "image/png", size: UInt64(png.count),
            current: "v1", sha256: "hash", status: "local", versions: 1, local: true)

        let first = Task { await model.thumbnails.image(for: file, model: model) }
        await engine.waitForFirstOpen()
        let second = Task { await model.thumbnails.image(for: file, model: model) }
        try await Task.sleep(for: .milliseconds(30))

        // Lock clears the store while the engine is still alive for draft flush/lock.
        model.clearContent(clearClipboard: false)
        await engine.releaseFirstOpen()

        let firstImage = await first.value
        let secondImage = await second.value
        XCTAssertNil(firstImage)
        XCTAssertNil(secondImage)
        XCTAssertNil(model.thumbnails.cached(file))
        let opens = await engine.openCount()
        let closes = await engine.closeCount()
        XCTAssertEqual(opens, 1, "A waiter woken by reset() must not start another open")
        XCTAssertEqual(closes, 1, "An opened file returned after reset() must still be closed")
    }

    func testThumbnailWaiterRetriesWhenFirstViewerLeaves() async throws {
        let imageURL = FileManager.default.temporaryDirectory.appending(path: "thumb-\(UUID().uuidString).png")
        let png = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).pngData { context in
            UIColor.systemGreen.setFill(); context.fill(context.format.bounds)
        }
        try png.write(to: imageURL)
        defer { try? FileManager.default.removeItem(at: imageURL) }

        let engine = ThumbnailTestEngine(noHandle: .init())
        await engine.configure(imagePath: imageURL.path, holdFirstOpen: true)
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked",
            account: "040g2081040g2081040g", deviceId: "fixture-device", pendingSync: 0, conflicts: 0,
            approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false,
            passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [], engine: engine)
        model.lifecycle = .active
        let file = LibraryFile(id: "img", name: "photo.png", mime: "image/png", size: UInt64(png.count),
            current: "v1", sha256: "hash", status: "local", versions: 1, local: true)

        let first = Task { await model.thumbnails.image(for: file, model: model) }
        await engine.waitForFirstOpen()
        let second = Task { await model.thumbnails.image(for: file, model: model) }
        try await Task.sleep(for: .milliseconds(30))

        first.cancel()
        await engine.releaseFirstOpen()

        let firstImage = await first.value
        let secondImage = await second.value
        XCTAssertNil(firstImage)
        XCTAssertNotNil(secondImage)
        XCTAssertNotNil(model.thumbnails.cached(file))
        let opens = await engine.openCount()
        let closes = await engine.closeCount()
        XCTAssertEqual(opens, 2)
        XCTAssertEqual(closes, 2)
    }
}

private final class ThumbnailTestEngine: MobileEngine, @unchecked Sendable {
    private actor State {
        var imagePath = ""
        var opens = 0
        var closes = 0
        var holdFirst = false
        var openedWaiter: CheckedContinuation<Void, Never>?
        var releaseWaiter: CheckedContinuation<Void, Never>?
        var released = false

        func configure(imagePath: String, holdFirst: Bool) {
            self.imagePath = imagePath
            self.holdFirst = holdFirst
        }

        func beginOpen() async -> (Int, String) {
            opens += 1
            let n = opens
            let path = imagePath
            if n == 1 {
                openedWaiter?.resume()
                openedWaiter = nil
                if holdFirst && !released {
                    await withCheckedContinuation { releaseWaiter = $0 }
                }
            }
            return (n, path)
        }

        func waitForFirstOpen() async {
            if opens >= 1 { return }
            await withCheckedContinuation { openedWaiter = $0 }
        }

        func releaseFirstOpen() {
            released = true
            releaseWaiter?.resume()
            releaseWaiter = nil
        }

        func recordClose() { closes += 1 }
    }

    private let state = State()

    func configure(imagePath: String, holdFirstOpen: Bool) async {
        await state.configure(imagePath: imagePath, holdFirst: holdFirstOpen)
    }

    func waitForFirstOpen() async { await state.waitForFirstOpen() }
    func releaseFirstOpen() async { await state.releaseFirstOpen() }
    func openCount() async -> Int { await state.opens }
    func closeCount() async -> Int { await state.closes }

    override func openFile(id: String, version: String, operation: OperationToken) async throws -> ObjectSnapshot {
        let (index, path) = await state.beginOpen()
        struct Payload: Encodable { let path: String; let nonce: String }
        let json = String(decoding: try JSONEncoder().encode(Payload(path: path, nonce: "n-\(index)")), as: UTF8.self)
        return ObjectSnapshot(generation: 1, json: json)
    }

    override func closeFile(nonce: String) async throws {
        await state.recordClose()
    }
}
