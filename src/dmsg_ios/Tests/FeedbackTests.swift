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
        XCTAssertNotEqual(quota, CoreErrorMessage.message(MobileError.Failure(code: "QUOTA_EXCEEDED")))
        XCTAssertEqual(
            feedbackSendFailure(MobileError.Failure(code: "NOT_FOUND")),
            CoreErrorMessage.message(MobileError.Failure(code: "NOT_FOUND"))
        )
        XCTAssertEqual(
            feedbackSendFailure(MobileError.Failure(code: "FORBIDDEN")),
            emailSendFailure(MobileError.Failure(code: "FORBIDDEN"))
        )
    }

    func testFeedbackContextIncludesBuildAndRefreshesOnlyDrafts() {
        XCTAssertEqual(
            feedbackContext(version: "2.1.0", build: "49", osVersion: "Version 18.4"),
            "dMsg iOS 2.1.0 (49) · Version 18.4"
        )
        XCTAssertEqual(
            feedbackContext(version: "2.1.0", build: "", osVersion: "Version 18.4"),
            "dMsg iOS 2.1.0 · Version 18.4"
        )
        let current = "dMsg iOS 2.1.0 (50) · Version 18.4"
        let draft = FeedbackRecord(
            id: "draft-1", revision: 1, recipient: FeedbackWorkspace.recipient,
            text: "Saved draft", context: "dMsg iOS 2.0.0 (44) · Version 18.3",
            screenshots: [], state: "draft", error: nil, editable: true
        )
        XCTAssertEqual(resolvedFeedbackContext(nil, currentContext: current), current)
        XCTAssertEqual(resolvedFeedbackContext(draft, currentContext: current), current)
        for state in ["pending", "sent", "expired"] {
            var submitted = draft; submitted.state = state; submitted.editable = false
            XCTAssertEqual(resolvedFeedbackContext(submitted, currentContext: current), draft.context)
        }
    }
}
