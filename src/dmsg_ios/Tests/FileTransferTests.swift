import XCTest
@preconcurrency import DMsgCore
@testable import dMsg

@MainActor
final class FileTransferTests: XCTestCase {
    func testTransferWatchWaitsForForegroundToUncoverTheWorkspace() async throws {
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked",
            account: "040g2081040g2081040g", deviceId: "fixture-device", pendingSync: 0, conflicts: 0,
            approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [])
        model.lifecycle = .resuming
        var exited = false
        let watch = Task {
            await model.fileTransfers.watch(model)
            exited = true
        }
        defer { watch.cancel() }
        try await Task.sleep(for: .milliseconds(50))
        XCTAssertFalse(exited, "Scene activation can precede the asynchronous foreground resume")
        model.lifecycle = .active
        // With no engine installed, reaching the uncovered iteration finishes.
        await watch.value
        XCTAssertTrue(exited)
    }

    func testWatchWaitsWhileOnlyABlockedFailureRemains() async throws {
        let engine = TransferStatusEngine(noHandle: .init())
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked",
            account: "040g2081040g2081040g", deviceId: "fixture-device", pendingSync: 0, conflicts: 0,
            approvalsWaiting: 0, fastUnlock: false, loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil), items: [], engine: engine)
        model.lifecycle = .active
        let watch = Task { await model.fileTransfers.watch(model) }
        try await Task.sleep(for: .milliseconds(300))
        XCTAssertEqual(model.fileTransfers.backups.count, 1)
        let reads = await engine.reads()
        XCTAssertLessThanOrEqual(reads, 2, "A failure without a retry time gives the watcher nothing to do until something wakes it")
        watch.cancel()
        await watch.value
    }

    func testRetryDeadlinesAndBlockedFailures() {
        XCTAssertTrue(FileTransfers.due(error: nil, retryAt: nil, now: 0))
        XCTAssertFalse(FileTransfers.due(error: "UNAVAILABLE", retryAt: 2_000, now: 1_999))
        XCTAssertTrue(FileTransfers.due(error: "UNAVAILABLE", retryAt: 2_000, now: 2_000))
        XCTAssertFalse(FileTransfers.due(error: "INTEGRITY_FAILED", retryAt: nil, now: .max))
    }

    func testCompletedBytesRetainTheCoreVerificationStage() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let json = #"{"upload_id":"one","stage":"verifying","done":100,"total":100,"bytes":104857600,"total_bytes":104857600,"error":null,"retry_at":null}"#
        let job = try decoder.decode(FileTransfers.Download.self, from: Data(json.utf8))
        XCTAssertEqual(job.bytes, job.totalBytes)
        XCTAssertEqual(job.stage, "verifying")
        XCTAssertNotEqual(job.stage, "done")
    }
}

/// Reports one backup that failed for good and no downloads.
private final class TransferStatusEngine: MobileEngine, @unchecked Sendable {
    private actor Counter {
        var count = 0
        func next() { count += 1 }
    }
    private let counter = Counter()

    func reads() async -> Int { await counter.count }

    override func backupStatus() async throws -> ObjectSnapshot {
        await counter.next()
        return ObjectSnapshot(generation: 1, json: #"[{"file":"file","version":"one","upload_id":"blocked","sent":0,"chunks":1,"stage":"uploading","bytes":0,"total_bytes":1,"error":"INTEGRITY_FAILED","retry_at":null}]"#)
    }

    override func downloadStatus() async throws -> ObjectSnapshot {
        ObjectSnapshot(generation: 1, json: "[]")
    }
}
