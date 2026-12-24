import XCTest

@MainActor
final class MessagingUITests: XCTestCase {
    private func start(_ args: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-inbox", "--ui-mail-contacts", "-AppleLanguages", "(en)", "-AppleLocale", "en_US"] + args
        app.launch(); return app
    }
    private func field(_ app: XCUIApplication, _ id: String) -> XCUIElement {
        let view = app.textViews[id]; return view.exists ? view : app.textFields[id]
    }
    private func capture(_ app: XCUIApplication, _ name: String) {
        let attachment = XCTAttachment(screenshot: app.screenshot()); attachment.name = name; attachment.lifetime = .keepAlways; add(attachment)
    }
    func testSelectingAnAttachmentDoesNotSendIt() {
        let app = start(["--ui-channel", "--ui-detail-navigation"])
        let channel = app.buttons["channel.row.fixture-channel"]; XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        app.buttons["Attach"].tap(); app.buttons["Attach file"].tap()
        let file = app.buttons["attachment.choose.fixture-local"]; XCTAssertTrue(file.waitForExistence(timeout: 5)); file.tap()
        XCTAssertTrue(app.descendants(matching: .any)["message.attachment.draft"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["message.send"].isEnabled)
        XCTAssertEqual(app.descendants(matching: .any).matching(NSPredicate(format: "identifier BEGINSWITH %@", "message.pending.")).count, 0)
        let message = app.staticTexts["Hello channel · 频道消息已显示"]
        XCTAssertTrue(message.waitForExistence(timeout: 5))
        message.press(forDuration: 1); app.buttons["Reply"].tap()
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(channel.waitForExistence(timeout: 5)); channel.tap()
        XCTAssertTrue(app.descendants(matching: .any)["message.attachment.draft"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Cancel reply"].exists)
        capture(app, "Reopened conversation keeps its attachment and reply until Send")
        app.buttons["message.send"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["message.attachment.draft"].waitForNonExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Cancel reply"].exists)
    }
    func testSnapshotPickerKeepsResultsScopedToTheCurrentSearch() {
        let app = start(["--ui-channel", "--ui-snapshot-search-offline"])
        let channel = app.buttons["channel.row.fixture-channel"]
        XCTAssertTrue(channel.waitForExistence(timeout: 8)); channel.tap()
        app.buttons["Attach"].tap(); app.buttons["Share secret snapshot"].tap()
        let github = app.buttons["secret.picker.fixture-github"]
        XCTAssertTrue(github.waitForExistence(timeout: 5))
        let field = app.searchFields.firstMatch
        if !field.isHittable { app.swipeDown() }
        field.tap(); field.typeText("x")
        XCTAssertFalse(github.exists, "The old result must disappear while the new read is in flight")
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 5), "A failed search must offer an inline retry")
        XCTAssertFalse(github.exists, "A result from the previous search must no longer be selectable")
        guard retry.exists else { return }
        field.buttons["Clear text"].tap()
        field.typeText("Work"); XCTAssertEqual(field.value as? String, "Work")
        let mail = app.buttons["secret.picker.fixture-mail"]
        XCTAssertTrue(mail.waitForExistence(timeout: 5)); XCTAssertFalse(github.exists)
        mail.tap()
        XCTAssertTrue(app.descendants(matching: .any).matching(identifier: "secret.snapshot.destination").firstMatch.waitForExistence(timeout: 5))
    }

    func testChangingInviteeClearsTheOldShareLink() {
        let app = start(["--ui-channel"])
        let channel = app.buttons["channel.row.fixture-channel"]; XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        app.buttons["conversation.more"].tap(); app.buttons["Invite member"].tap()
        let account = field(app, "message.recipient"); account.tap(); account.typeText("040g2082040g2082040g")
        app.buttons["channel.invitation.share"].tap()
        let ready = app.descendants(matching: .any)["channel.invitation.ready"]; XCTAssertTrue(ready.waitForExistence(timeout: 5))
        account.tap(); account.typeText(XCUIKeyboardKey.delete.rawValue)
        XCTAssertFalse(ready.exists)
    }
    func testReadOnlyConversationKeepsTheComposerDisabled() {
        let app = start(["--ui-channel", "--ui-channel-readonly"])
        let channel = app.buttons["channel.row.fixture-channel"]; XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        XCTAssertTrue(app.staticTexts["You have read-only access to this channel."].waitForExistence(timeout: 5))
        // The send button appears only once there is something to send.
        XCTAssertFalse(app.buttons["message.send"].exists)
        app.buttons["conversation.more"].tap()
        XCTAssertTrue(app.buttons["Channel settings"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Invite member"].exists)
        capture(app, "Read only conversation explains why sending is unavailable")
    }
    func testWorkspaceSearchFindsOlderMessagesAndAttachmentsByChannel() {
        let app = start(["--ui-search-workspace"])
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.waitForExistence(timeout: 5)); search.tap(); search.typeText("roadmap\n")
        let file = app.buttons["messages.hit.fixture-channel.1"], message = app.buttons["messages.hit.fixture-research.1"]
        XCTAssertTrue(file.waitForExistence(timeout: 5)); XCTAssertTrue(message.waitForExistence(timeout: 5))
        for sequence in 2...5 { XCTAssertFalse(app.buttons["messages.hit.fixture-channel.\(sequence)"].exists) }
        capture(app, "Workspace search groups the filename and earlier text")
        message.tap()
        XCTAssertTrue(app.staticTexts["Original roadmap discussion"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["Meeting notes"].exists)
        app.buttons["conversation.latest"].tap()
        XCTAssertTrue(app.staticTexts["Meeting notes"].waitForExistence(timeout: 5))
    }

    func testAttachmentNameSearchKeepsTheMatchingMessage() {
        let app = start(["--ui-channel", "--ui-channel-attachment"])
        let channel = app.buttons["channel.row.fixture-channel"]; XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        app.buttons["conversation.more"].tap(); app.buttons["Search messages"].tap()
        let search = app.textFields["conversation.search"]; XCTAssertTrue(search.waitForExistence(timeout: 5)); search.tap(); search.typeText("plan.pdf")
        XCTAssertTrue(app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "plan.pdf")).firstMatch.waitForExistence(timeout: 5))
        capture(app, "Search matches an attachment filename")
    }

    func testSavedAttachmentRefreshesAfterEvictionAndRestore() {
        let app = start(["--ui-channel", "--ui-channel-attachment", "--ui-channel-saved-attachment", "--ui-files-rich"])
        let channel = app.buttons["channel.row.fixture-channel"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        let attachment = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "plan.pdf"))
        let saved = attachment.matching(NSPredicate(format: "label CONTAINS %@", "On this device")).firstMatch
        XCTAssertTrue(saved.waitForExistence(timeout: 5))
        let done = app.navigationBars.buttons["Done"].firstMatch

        // Tapping an attachment previews it; saving it opens its file over the conversation.
        openFile(app)
        let evict = app.buttons["file.evict"]
        XCTAssertTrue(evict.waitForExistence(timeout: 5)); evict.tap()
        app.answer("Remove local copy", beside: evict.frame)
        XCTAssertTrue(app.buttons["file.restore"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Preview file"].isEnabled)
        done.tap()
        XCTAssertTrue(done.waitForNonExistence(timeout: 5))
        XCTAssertTrue(attachment.firstMatch.waitForExistence(timeout: 5))
        XCTAssertTrue(saved.waitForNonExistence(timeout: 5))
        capture(app, "Conversation attachment without its local copy")

        openFile(app)
        let restore = app.buttons["file.restore"]
        XCTAssertTrue(restore.waitForExistence(timeout: 5)); restore.tap()
        expectation(for: NSPredicate(format: "enabled == true"), evaluatedWith: app.buttons["Preview file"])
        waitForExpectations(timeout: 5)
        done.tap()
        XCTAssertTrue(saved.waitForExistence(timeout: 5))
        capture(app, "Conversation attachment reflects its restored local version")
    }

    private func openFile(_ app: XCUIApplication) {
        app.staticTexts["Hello channel · 频道消息已显示"].press(forDuration: 1)
        let save = app.buttons["Save to Files"].firstMatch
        XCTAssertTrue(save.waitForExistence(timeout: 5)); save.tap()
    }

    func testSavedImageAttachmentFitsAtAccessibilityTextSize() throws {
        let app = start(["--ui-channel", "--ui-channel-attachment", "--ui-channel-saved-attachment", "--ui-files-rich",
                         "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])
        guard app.frame.width < 500 else { throw XCTSkip("Requires a compact-width iPhone") }
        let channel = app.buttons["channel.row.fixture-channel"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        let attachment = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "plan.pdf")).firstMatch
        XCTAssertTrue(attachment.waitForExistence(timeout: 5))
        XCTAssertTrue(attachment.isHittable)
        // The natural button width includes a 220 pt thumbnail and 20 pt padding.
        XCTAssertLessThan(attachment.frame.width, 240)
        XCTAssertGreaterThanOrEqual(attachment.frame.minX, app.frame.minX)
        XCTAssertLessThanOrEqual(attachment.frame.maxX, app.frame.maxX)
        capture(app, "Conversation image attachment at maximum Dynamic Type")
    }

    func testReplyPreviewDoesNotRevealAHiddenMessage() {
        let app = start(["--ui-channel", "--ui-channel-hidden-reply"])
        let channel = app.buttons["channel.row.fixture-channel"]
        XCTAssertTrue(channel.waitForExistence(timeout: 10)); channel.tap()
        let reply = app.buttons["Open original message"]
        XCTAssertTrue(reply.waitForExistence(timeout: 5))
        XCTAssertEqual(app.staticTexts.matching(identifier: "A message you hid").count, 2)
        reply.tap()
        XCTAssertTrue(app.buttons["Show"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["Hidden original text"].exists)
        capture(app, "Reply preview preserves local message hiding")
    }
}

@MainActor
final class MessagingLayoutUITests: XCTestCase {
    private func inspect(language: String, locale: String, dark: Bool, large: Bool = false) {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-inbox", "--ui-mail-contacts", "-AppleLanguages", "(\(language))", "-AppleLocale", locale]
        if dark { app.launchArguments.append("--ui-dark") }
        if large { app.launchArguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"] }
        app.launch()
        if large {
            app.buttons["messages.mode.conversations"].tap()
            app.buttons["messages.mode.email.choice"].firstMatch.tap()
        } else {
            app.buttons["messages.mode.email"].tap()
        }
        let folder = app.buttons["email.folder"]
        XCTAssertTrue(folder.waitForExistence(timeout: 5))
        capture(app, "Mailbox · \(language)")
        folder.tap()
        capture(app, "Mailbox folders · \(language)")
    }
    private func capture(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot()); shot.name = name; shot.lifetime = .keepAlways; add(shot)
    }
    func testChineseDark() { inspect(language: "zh-Hans", locale: "zh_CN", dark: true) }
    func testArabicRTL() { inspect(language: "ar", locale: "ar_SA", dark: false) }
    func testFrenchLargeText() { inspect(language: "fr", locale: "fr_FR", dark: false, large: true) }
}
