import XCTest
@testable import dMsg

final class CipherTransferTests: XCTestCase {
    private func fixture() throws -> (CipherTransferStore, CipherTransfer, URL, Data) {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let store = try CipherTransferStore(root: root)
        addTeardownBlock { try? FileManager.default.removeItem(at: root) }
        let bytes = Data("immutable encrypted sample".utf8), id = String(repeating: "a", count: 64)
        let transfer = CipherTransfer(id: id, account: "040g2081040g2081040g", device: String(repeating: "b", count: 64), method: "GET", uploadId: String(repeating: "c", count: 64), expiresAt: UInt64(Date.now.timeIntervalSince1970 * 1000) + 60_000, parts: [.init(slot: "0", size: UInt64(bytes.count), digest: CipherTransferStore.digest(bytes), url: URL(string: "https://core.example.test/mobile-transfer/v1/test/\(id)/0?token=\(id)")!)])
        let input = root.appending(path: "download"); try bytes.write(to: input)
        return (store,transfer,input,bytes)
    }
    func testThousandChunkTransferMetadataSurvivesRestart() throws {
        let (store, sample, _, _) = try fixture()
        var parts = (0..<1000).map { index in
            CipherTransfer.Part(slot: String(index), size: 1024 * 1024 + 64,
                digest: sample.parts[0].digest, url: sample.parts[0].url)
        }
        parts.append(.init(slot: "manifest", size: 512 * 1024, digest: sample.parts[0].digest, url: sample.parts[0].url))
        let transfer = CipherTransfer(id: sample.id, account: sample.account, device: sample.device,
            method: "PUT", uploadId: sample.uploadId, expiresAt: sample.expiresAt, parts: parts)
        try store.start(transfer)
        XCTAssertEqual(try CipherTransferStore(root: store.root).snapshot()?.transfer.parts.count, 1001)
        parts.append(.init(slot: "1000", size: 1, digest: sample.parts[0].digest, url: sample.parts[0].url))
        XCTAssertThrowsError(try store.validate(CipherTransfer(id: sample.id, account: sample.account,
            device: sample.device, method: "PUT", uploadId: sample.uploadId,
            expiresAt: sample.expiresAt, parts: parts)))
    }
    func testTransferValidationRequiresWholeSlotAndDigestValues() throws {
        let (store, sample, _, _) = try fixture()
        let part = sample.parts[0]
        for (slot, digest) in [("0\n", part.digest), ("00", part.digest), ("0", part.digest + "\n")] {
            let invalid = CipherTransfer(id: sample.id, account: sample.account, device: sample.device,
                method: sample.method, uploadId: sample.uploadId, expiresAt: sample.expiresAt,
                parts: [.init(slot: slot, size: part.size, digest: digest, url: part.url)])
            XCTAssertThrowsError(try store.validate(invalid))
        }
    }

    func testRestartRetainsOnlyBoundedCiphertextAndTaskProgress() throws {
        let (store,transfer,input,bytes) = try fixture()
        try store.start(transfer); try store.receive(transfer.id, attempt: 0, slot: "0", temporary: input)
        let reopened = try CipherTransferStore(root: store.root), state = try XCTUnwrap(reopened.snapshot())
        XCTAssertTrue(state.ready); XCTAssertEqual(state.transfer.account, transfer.account)
        XCTAssertEqual(try Data(contentsOf: reopened.path(transfer,"0")), bytes)
        XCTAssertThrowsError(try reopened.start(transfer))
        XCTAssertThrowsError(try reopened.path(transfer,"../../workspace"))
        try reopened.discard(transfer); XCTAssertNil(try reopened.snapshot())
        XCTAssertNil(reopened.expectedPartSize(transferID: transfer.id, attempt: 0, slot: "0"))
    }
    func testTamperingAndOldAttemptCannotCompleteARetriedTask() throws {
        let (store,transfer,input,bytes) = try fixture(); try store.start(transfer)
        try Data(repeating: 0, count: bytes.count).write(to: input)
        XCTAssertThrowsError(try store.receive(transfer.id, attempt: 0, slot: "0", temporary: input))
        XCTAssertFalse(try XCTUnwrap(store.snapshot()).ready)
        try bytes.write(to: input); try store.update(transfer.id) { $0.pause(); try $0.retry() }
        XCTAssertThrowsError(try store.receive(transfer.id, attempt: 0, slot: "0", temporary: input))
        try store.receive(transfer.id, attempt: 1, slot: "0", temporary: input)
        XCTAssertTrue(try XCTUnwrap(store.snapshot()).ready)
    }
    func testTransientBlockRetriesAreBoundedAndSurviveRestart() throws {
        let (store, transfer, _, _) = try fixture()
        try store.start(transfer)
        let now = Date.now
        for n in 1...3 {
            try store.update(transfer.id) { $0.failed(slot: "0", status: 503, transient: true, now: now) }
            let state = try XCTUnwrap(CipherTransferStore(root: store.root).snapshot())
            XCTAssertNil(state.failure)
            XCTAssertEqual(state.failures?["0"], n)
            XCTAssertGreaterThan(try XCTUnwrap(state.retryAfter?["0"]), now)
            XCTAssertFalse(state.ready)
        }
        try store.update(transfer.id) { $0.failed(slot: "0", status: 503, transient: true, now: now) }
        XCTAssertEqual(try store.snapshot()?.failure, "transfer_failed")
        try store.update(transfer.id) { try $0.retry(); $0.failed(slot: "0", status: 403, transient: false) }
        XCTAssertEqual(try store.snapshot()?.failure, "expired")
    }

    func testInstalledTransferRecordsKeepTheirProgressAndWireFormat() throws {
        let (_, transfer, _, _) = try fixture()
        // The format written by installed versions, including a paused failure.
        let legacy: [String: Any] = [
            "transfer": try JSONSerialization.jsonObject(with: JSONEncoder().encode(transfer)),
            "completed": [], "paused": true, "failure": "transfer_failed", "attempt": 2,
            "failures": ["0": 4]
        ]
        let value = try JSONDecoder().decode(CipherTransferState.self, from: JSONSerialization.data(withJSONObject: legacy))
        XCTAssertEqual(value.phase, .failed("transfer_failed"))
        XCTAssertEqual(value.attempt, 2)
        XCTAssertEqual(value.failures?["0"], 4)
        let encoded = try XCTUnwrap(JSONSerialization.jsonObject(with: JSONEncoder().encode(value)) as? [String: Any])
        XCTAssertNil(encoded["phase"])
        XCTAssertEqual(encoded["failure"] as? String, "transfer_failed")
        XCTAssertNotNil(encoded["paused"])
        XCTAssertEqual(try JSONDecoder().decode(CipherTransferState.self, from: JSONEncoder().encode(value)).phase, value.phase)
    }

    func testPauseSurvivesRestartAndRejectsCallbacksUntilExplicitRetry() throws {
        let (store, transfer, input, _) = try fixture()
        try store.start(transfer)
        try store.update(transfer.id) { $0.pause() }
        let reopened = try CipherTransferStore(root: store.root)
        XCTAssertEqual(try reopened.snapshot()?.phase, .paused)
        XCTAssertThrowsError(try reopened.receive(transfer.id, attempt: 0, slot: "0", temporary: input))
        try reopened.update(transfer.id) { try $0.retry() }
        XCTAssertThrowsError(try reopened.receive(transfer.id, attempt: 0, slot: "0", temporary: input))
        try reopened.receive(transfer.id, attempt: 1, slot: "0", temporary: input)
        XCTAssertEqual(try reopened.snapshot()?.phase, .awaitingVerification)
    }

    func testCompletedCiphertextStillNeedsVerificationAndIgnoresLateFailure() throws {
        let (store, transfer, input, _) = try fixture()
        try store.start(transfer)
        try store.receive(transfer.id, attempt: 0, slot: "0", temporary: input)
        try store.update(transfer.id) { $0.pause(); $0.failed(slot: "0", status: 503, transient: true) }
        let value = try XCTUnwrap(store.snapshot())
        XCTAssertEqual(value.phase, .awaitingVerification)
        XCTAssertFalse(value.accepts(0))
        XCTAssertNil(value.failure)
        XCTAssertNotNil(try CipherTransferStore(root: store.root).snapshot(), "OS completion must not delete a transfer before foreground verification")
    }

    func testBearerTokenStripsQueryFromRequestAndValidatesBothForms() throws {
        let (store, legacy, _, _) = try fixture()
        let legacyRequest = try CipherTransferStore.request(for: legacy, part: legacy.parts[0])
        XCTAssertEqual(legacyRequest.url, legacy.parts[0].url)
        XCTAssertNil(legacyRequest.value(forHTTPHeaderField: "Authorization"))
        let dual = CipherTransfer(id: legacy.id, account: legacy.account, device: legacy.device, method: "GET", uploadId: legacy.uploadId, expiresAt: legacy.expiresAt, parts: legacy.parts, token: legacy.id)
        let dualRequest = try CipherTransferStore.request(for: dual, part: dual.parts[0])
        XCTAssertNil(dualRequest.url?.query)
        XCTAssertEqual(dualRequest.value(forHTTPHeaderField: "Authorization"), "Bearer \(legacy.id)")

        let bareUrl = URL(string: "https://core.example.test/mobile-transfer/v1/test/\(legacy.id)/0")!
        let barePart = CipherTransfer.Part(slot: "0", size: legacy.parts[0].size, digest: legacy.parts[0].digest, url: bareUrl)
        let clean = CipherTransfer(id: legacy.id, account: legacy.account, device: legacy.device, method: "GET", uploadId: legacy.uploadId, expiresAt: legacy.expiresAt, parts: [barePart], token: legacy.id)
        try store.validate(clean)
        let cleanRequest = try CipherTransferStore.request(for: clean, part: barePart)
        XCTAssertEqual(cleanRequest.url, bareUrl)
        XCTAssertEqual(cleanRequest.value(forHTTPHeaderField: "Authorization"), "Bearer \(legacy.id)")
        try store.start(clean)
        XCTAssertEqual(try CipherTransferStore(root: store.root).snapshot()?.transfer.token, legacy.id)

        let missingToken = CipherTransfer(id: legacy.id, account: legacy.account, device: legacy.device, method: "GET", uploadId: legacy.uploadId, expiresAt: legacy.expiresAt, parts: [barePart])
        XCTAssertThrowsError(try store.validate(missingToken))
        let mismatched = CipherTransfer(id: legacy.id, account: legacy.account, device: legacy.device, method: "GET", uploadId: legacy.uploadId, expiresAt: legacy.expiresAt, parts: legacy.parts, token: String(repeating: "d", count: 64))
        XCTAssertThrowsError(try store.validate(mismatched))
    }
}
