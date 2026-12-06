import XCTest
@preconcurrency import DMsgCore
@testable import dMsg

@MainActor final class FeedbackTests: XCTestCase {
    func testCoreReportRestoresPinnedScreenshotAndPendingStatus() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let value = try decoder.decode(FeedbackRecord.self, from: Data("""
        {"id":"original","revision":4,"recipient":"dbrt466u97gecq800000","text":"私密报告","context":"iOS",
        "screenshots":[{"file":"image","version":"pinned-version","name":"screen.png","size":10,"mime":"image/png","sha256":"deadbeef","operation":"original-share","url":null,"expires_at":null}],
        "state":"pending","error":"EXECUTION_UNKNOWN","editable":false,"submitted":true}
        """.utf8))
        XCTAssertEqual(value.text, "私密报告")
        XCTAssertEqual(value.recipient, FeedbackWorkspace.recipient)
        XCTAssertEqual(value.screenshots[0].libraryFile.current, "pinned-version")
        XCTAssertEqual(value.screenshots[0].operation, "original-share")
        XCTAssertEqual(value.state, "pending"); XCTAssertFalse(value.editable)
        XCTAssertNil(value.screenshots[0].url)
    }

    func testFeedbackSendFailureMapsQuotaAndEmailErrors() {
        let quota = feedbackSendFailure(MobileError.Failure(code: "QUOTA_EXCEEDED"))
        XCTAssertFalse(quota.isEmpty)
        XCTAssertNotEqual(quota, InboxLoading.message(MobileError.Failure(code: "QUOTA_EXCEEDED")))
        XCTAssertEqual(
            feedbackSendFailure(MobileError.Failure(code: "NOT_FOUND")),
            InboxLoading.message(MobileError.Failure(code: "NOT_FOUND"))
        )
        XCTAssertEqual(
            feedbackSendFailure(MobileError.Failure(code: "FORBIDDEN")),
            emailSendFailure(MobileError.Failure(code: "FORBIDDEN"))
        )
    }
}
