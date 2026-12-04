import XCTest

@MainActor
final class InboxUITests: XCTestCase {
    func testReceivingModesRevealOnlyRelevantAccountControls() {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-inbox", "-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        app.buttons["messages.settings"].tap()
        app.buttons["Inbox settings"].tap()
        let policy = app.buttons["inbox.policy.mode"], addAccount = app.buttons["Add account"]
        XCTAssertTrue(policy.waitForExistence(timeout: 5))
        XCTAssertFalse(addAccount.exists)
        policy.tap(); app.buttons["Selected accounts"].tap()
        XCTAssertTrue(addAccount.waitForExistence(timeout: 3)); addAccount.tap()
        let account = app.textFields["inbox.account.0"]
        XCTAssertTrue(account.waitForExistence(timeout: 3))
        XCTAssertTrue(app.staticTexts["Enter a valid account ID."].exists)
        policy.tap(); app.buttons["Anyone, free of charge"].tap()
        XCTAssertFalse(app.textFields["inbox.account.0"].exists)
        XCTAssertTrue(app.staticTexts["Anyone you haven’t blocked can write for free."].exists)
        policy.tap(); app.buttons["Selected accounts"].tap()
        XCTAssertTrue(account.waitForExistence(timeout: 3))
    }
}
