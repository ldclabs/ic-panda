import XCTest
@preconcurrency import DMsgCore
@testable import dMsg

@MainActor
final class InboxTests: XCTestCase {
    func testSendFailuresNameTheRecipientActionWithoutChangingGenericConflicts() {
        let pending = CoreErrorMessage.message(MobileError.Failure(code: "VERSION_CONFLICT"), context: .letter)
        let rekey = CoreErrorMessage.message(MobileError.Failure(code: "REKEY_REQUIRED"), context: .letter)
        let stale = CoreErrorMessage.message(MobileError.Failure(code: "POLICY_STALE"), context: .letter)
        XCTAssertFalse(pending.contains("VERSION_CONFLICT"))
        XCTAssertFalse(rekey.contains("REKEY_REQUIRED"))
        XCTAssertFalse(stale.contains("POLICY_STALE"))
        XCTAssertNotEqual(pending, rekey)
        XCTAssertNotEqual(stale, rekey)
        XCTAssertEqual(CoreErrorMessage.message(MobileError.Failure(code: "EXECUTION_UNKNOWN"), context: .letter), CoreErrorMessage.message(MobileError.Failure(code: "EXECUTION_UNKNOWN")))
    }

    func testCoreErrorMessageMapsKnownCodesWithoutExposingRawNSErrorText() {
        let eviction = CoreErrorMessage.message(MobileError.Failure(code: "EMAIL_BODY_EVICTED"))
        let recovery = CoreErrorMessage.message(MobileError.Failure(code: "RECOVERY_INCOMPLETE"))
        let integrity = CoreErrorMessage.message(MobileError.Failure(code: "INTEGRITY_FAILED"))
        let network = CoreErrorMessage.message(MobileError.Failure(code: "NETWORK_UNAVAILABLE"))
        XCTAssertNotEqual(eviction, network)
        XCTAssertNotEqual(recovery, network)
        XCTAssertNotEqual(integrity, network)
        let synthetic = NSError(domain: "internal.secret.domain", code: 42, userInfo: [NSLocalizedDescriptionKey: "raw internal token"])
        XCTAssertFalse(CoreErrorMessage.message(synthetic).contains("raw internal token"))
    }

    func testCoreLetterFieldsDecodeWithoutDependingOnExtraWireFields() throws {
        let rows = try CoreJSON.decode([InboxLetter].self, from: """
        [{"order_id":"one","sender":"sender","state":"visible","text":"来信","created_at":1793534400000,
        "read":false,"archived":false,"signed":"verified-signature","abort_reason":null}]
        """)
        XCTAssertEqual(rows[0].id, "one"); XCTAssertEqual(rows[0].text, "来信")
        XCTAssertEqual(rows[0].createdAt, 1_793_534_400_000)
    }
}
