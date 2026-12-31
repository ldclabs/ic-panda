import XCTest
import UIKit

@MainActor
final class MailContactUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    private func launch(_ language: String = "en", extra: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-inbox", "--ui-mail-contacts", "-AppleLanguages", "(\(language))",
                               "-AppleLocale", ["zh-Hans": "zh_CN", "zh-Hant": "zh_TW", "ar": "ar_SA"][language] ?? "en_US"] + extra
        app.launch()
        XCTAssertFalse(app.buttons["messages.mode.letters"].exists)
        let mail = app.buttons["messages.mode.email"]
        if extra.contains("UICTContentSizeCategoryAccessibilityL") {
            let menu = app.buttons["messages.mode.conversations"]
            XCTAssertTrue(menu.waitForExistence(timeout: 12))
            menu.tap()
            let title = ["ar": "البريد الإلكتروني", "zh-Hans": "邮箱"][language] ?? "Email"
            let choice = app.buttons["messages.mode.email.choice"].firstMatch
            if choice.waitForExistence(timeout: 2) { choice.tap() }
            else { app.buttons.matching(NSPredicate(format: "label CONTAINS %@", title)).firstMatch.tap() }
        } else {
            XCTAssertTrue(mail.waitForExistence(timeout: 15))
            mail.tap()
        }
        return app
    }

    private func openContacts(_ app: XCUIApplication, language: String = "en") {
        let label = ["zh-Hans": "账户", "zh-Hant": "帳戶", "ar": "الحساب"][language] ?? "Account"
        let account = app.tabBars.buttons[label].exists ? app.tabBars.buttons[label] : app.buttons[label].firstMatch
        account.tap()
        let contacts = app.buttons["account.contacts"]
        for _ in 0..<3 where !contacts.isHittable { app.swipeUp() }
        XCTAssertTrue(contacts.isHittable)
        contacts.tap()
    }

    private func capture(_ app: XCUIApplication, _ name: String) {
        Thread.sleep(forTimeInterval: 0.55)
        let screenshot = UIDevice.current.userInterfaceIdiom == .pad ? XCUIScreen.main.screenshot() : app.screenshot()
        let shot = XCTAttachment(screenshot: screenshot)
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
    }

    func testMailboxNavigationAndAccountContacts() {
        for (language, inbox, sent, edit, extra) in [
            ("en", "Inbox", "Sent", "Edit", [String]()),
            ("zh-Hans", "收件箱", "已发送", "编辑", ["--ui-dark"]),
            ("zh-Hant", "收件匣", "已傳送", "編輯", []),
            ("ar", "صندوق الوارد", "تم الإرسال", "تعديل", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"])
        ] {
            let app = launch(language, extra: extra)
            let folder = app.buttons["email.folder"]
            XCTAssertTrue(folder.waitForExistence(timeout: 5))
            XCTAssertEqual(folder.value as? String, inbox)
            XCTAssertFalse(app.navigationBars.staticTexts[inbox].exists)
            let mail = app.buttons["messages.mode.email"]
            XCTAssertEqual(folder.frame.midY, mail.frame.midY, accuracy: 3)
            capture(app, "mailbox-bar-\(language)")
            folder.tap()
            XCTAssertTrue(app.buttons[inbox].firstMatch.waitForExistence(timeout: 5))
            capture(app, "mailbox-folders-\(language)")
            app.buttons[sent].firstMatch.tap()
            XCTAssertTrue(app.buttons["email.row.mail-out"].waitForExistence(timeout: 5))
            XCTAssertEqual(folder.value as? String, sent)
            XCTAssertFalse(app.navigationBars.staticTexts[sent].exists)
            openContacts(app, language: language)
            let row = app.buttons["contacts.row.ada"]
            XCTAssertTrue(row.waitForExistence(timeout: 5), app.debugDescription)
            capture(app, "account-contacts-\(language)")
            row.tap()
            XCTAssertTrue(app.buttons[edit].firstMatch.waitForExistence(timeout: 5))
            app.terminate()
        }
    }

    func testPendingWorkOffersDecisionsInMailAndReminders() {
        for (language, extra) in [
            ("en", [String]()),
            ("zh-Hans", ["--ui-dark"]),
            ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"])
        ] {
            let app = launch(language, extra: ["--ui-mail-pending"] + extra)
            let mail = app.descendants(matching: .any).matching(identifier: "pending.mail")
            XCTAssertTrue(mail.firstMatch.waitForExistence(timeout: 8))
            XCTAssertFalse(app.descendants(matching: .any)["pending.channel"].exists, "Mail lists its own work only")
            capture(app, "Pending mail · \(language)")
            guard language == "en" else { app.terminate(); continue }
            XCTAssertTrue(app.staticTexts["The recipient’s name now points to another account. Check the recipient and send again."].exists)
            app.buttons["pending.dismiss"].firstMatch.tap()
            XCTAssertTrue(app.staticTexts["The message may already have been delivered. Removing it here does not recall it."].waitForExistence(timeout: 5))
            capture(app, "Stop and remove a message without a confirmed outcome")
            app.buttons["Stop and remove"].firstMatch.tap()
            XCTAssertTrue(app.staticTexts["Quarterly notes"].waitForNonExistence(timeout: 5))
            app.openActivity("reminders.open")
            let channel = app.descendants(matching: .any)["pending.channel"].firstMatch
            for _ in 0..<4 where !channel.exists { app.swipeUp() }
            XCTAssertTrue(channel.waitForExistence(timeout: 5))
            capture(app, "Pending work in Reminders")
            app.terminate()
        }
    }

    func testSendingSwitchesAreMailSettings() {
        let app = launch()
        app.buttons["email.settings.link"].tap()
        let send = app.switches["email.automation.send"]
        for _ in 0..<8 where !send.isHittable { app.swipeUp() }
        XCTAssertEqual(send.value as? String, "0")
        XCTAssertEqual(app.switches["email.automation.replay"].value as? String, "1")
        send.switches.firstMatch.tap()
        wait(for: [expectation(for: NSPredicate(format: "value == '1'"), evaluatedWith: send)], timeout: 5)
        capture(app, "Sending and mailbox changes in mail settings")
    }

    func testRetryShowsCommittedMailEvenWhenALaterPageFails() {
        let app = launch(extra: ["--ui-mail-partial-sync"])
        let retry = app.buttons["Retry"].firstMatch
        XCTAssertTrue(retry.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["email.row.mail-in"].waitForExistence(timeout: 5))
        let arrived = app.buttons["email.row.mail-screen"]
        XCTAssertFalse(arrived.exists)
        retry.tap()
        XCTAssertTrue(arrived.waitForExistence(timeout: 5))
        XCTAssertTrue(retry.exists)
    }

    func testSwitchMessageWithinThreadAndReplyToThatMessage() {
        let app = launch(extra: ["--ui-mail-thread"])
        app.buttons["email.row.mail-in"].tap()
        XCTAssertTrue(app.buttons["email.next"].waitForExistence(timeout: 6))
        XCTAssertFalse(app.buttons["email.next"].isEnabled)
        XCTAssertFalse(app.buttons["email.previous"].isEnabled)
        let sent = app.buttons["email.thread.mail-out"]
        XCTAssertTrue(sent.waitForExistence(timeout: 8))
        XCTAssertTrue(app.webViews.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "revised notes")).firstMatch.waitForExistence(timeout: 8))
        capture(app, "thread-reader")
        app.buttons["email.thread.more"].tap()
        XCTAssertTrue(app.buttons["email.thread.mail-history-2"].exists)
        for _ in 0..<4 where !sent.isHittable { app.swipeUp() }
        sent.tap()
        XCTAssertTrue(app.buttons["email.thread.mail-in"].waitForExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["Latest notes"].waitForExistence(timeout: 5))
        capture(app, "thread-selected-message")
        app.buttons["email.reply"].tap()
        XCTAssertEqual(app.textFields["email.compose.to"].firstMatch.value as? String, "ada@studio.example")
        XCTAssertEqual(app.textFields["email.compose.subject"].firstMatch.value as? String, "Re: Latest notes")
    }

    func testAdjacentEmailsFollowFolderOrderAndBackReturnsToList() {
        let app = launch("zh-Hans")
        app.buttons["email.folder"].tap()
        app.buttons["已发送"].firstMatch.tap()
        app.buttons["email.row.mail-out"].tap()
        let previous = app.buttons["email.previous"]
        let next = app.buttons["email.next"]
        XCTAssertTrue(app.buttons["email.reply"].waitForExistence(timeout: 8))
        XCTAssertFalse(previous.isEnabled)
        XCTAssertTrue(next.isEnabled)
        XCTAssertEqual(next.label, "下一封邮件")
        capture(app, "reader-toolbar-zh-Hans")
        next.tap()
        XCTAssertTrue(app.staticTexts["Latest notes"].waitForNonExistence(timeout: 5))
        XCTAssertTrue(previous.isEnabled)
        XCTAssertFalse(next.isEnabled)
        previous.tap()
        XCTAssertTrue(app.staticTexts["Latest notes"].waitForExistence(timeout: 8))
        XCTAssertFalse(previous.isEnabled)
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["email.row.mail-out"].waitForExistence(timeout: 6))
    }

    func testReaderSkipsCollapsedSpamWhenReadingAhead() {
        let app = launch(extra: ["--ui-mail-categories", "--ui-mail-folded"])
        XCTAssertTrue(app.buttons["email.row.mail-purchases"].waitForExistence(timeout: 6))
        XCTAssertFalse(app.buttons["email.row.mail-updates"].exists)
        app.buttons["email.row.mail-in"].tap()
        XCTAssertTrue(app.buttons["email.reply"].waitForExistence(timeout: 8))
        app.buttons["email.next"].tap()
        XCTAssertTrue(app.staticTexts["Order #4821 shipped"].waitForExistence(timeout: 5))
    }

    func testNextEmailIsReadBeforeItIsOpened() {
        let app = launch(extra: ["--ui-mail-batch", "--ui-mail-downloads"])
        app.buttons["email.row.mail-in"].tap()
        let loading = app.descendants(matching: .any)["email.reader.loading"].firstMatch
        XCTAssertTrue(loading.waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["email.reply"].waitForExistence(timeout: 10))
        // The next one downloads while this one is read.
        XCTAssertFalse(app.staticTexts["Release checklist"].waitForExistence(timeout: 5))
        app.buttons["email.next"].tap()
        XCTAssertTrue(app.staticTexts["Release checklist"].waitForExistence(timeout: 2.5))
        XCTAssertFalse(loading.exists)
    }

    func testThreadInDarkModeAndAtAccessibilitySize() {
        for (language, options, name) in [("zh-Hans", ["--ui-dark"], "thread-zh-dark"),
                                          ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "thread-ar-ax")] {
            let app = launch(language, extra: options + ["--ui-mail-thread"])
            app.buttons["email.row.mail-in"].tap()
            XCTAssertTrue(app.buttons["email.thread.more"].waitForExistence(timeout: 8))
            capture(app, name)
            app.terminate()
        }
    }

    func testArchiveFromListAndRestoreFromReader() {
        let app = launch()
        let row = app.buttons["email.row.mail-in"]
        XCTAssertTrue(row.waitForExistence(timeout: 6))
        row.swipeLeft()
        app.buttons["Archive"].firstMatch.tap()
        XCTAssertTrue(row.waitForNonExistence(timeout: 6))
        app.buttons["email.folder"].tap()
        app.buttons["Archive"].firstMatch.tap()
        XCTAssertTrue(row.waitForExistence(timeout: 6))
        row.tap()
        let restore = app.buttons["Move to Inbox"]
        XCTAssertTrue(restore.waitForExistence(timeout: 6))
        restore.tap()
        XCTAssertTrue(app.buttons["email.folder"].waitForExistence(timeout: 6))
        XCTAssertTrue(row.waitForNonExistence(timeout: 6))
        app.buttons["email.folder"].tap()
        app.buttons["Inbox"].firstMatch.tap()
        XCTAssertTrue(row.waitForExistence(timeout: 6))
    }

    func testNewEmailHeaderRowsAndContactPicker() {
        let app = launch("zh-Hans")
        app.buttons["email.compose"].tap()
        XCTAssertTrue(app.navigationBars["新邮件"].waitForExistence(timeout: 5))
        capture(app, "new-email-header-zh-Hans")
        let to = app.cells.containing(.textField, identifier: "email.compose.to").firstMatch
        let subject = app.cells.containing(.textField, identifier: "email.compose.subject").firstMatch
        for row in [to, subject] {
            XCTAssertTrue(row.exists)
            XCTAssertEqual(row.frame.height, 48, accuracy: 2)
        }
        XCTAssertEqual(subject.staticTexts["主题"].frame.midY, subject.frame.midY, accuracy: 3)
        let picker = app.buttons["email.compose.pick.to"]
        XCTAssertGreaterThanOrEqual(picker.frame.height, 44)
        picker.tap()
        XCTAssertTrue(app.searchFields.firstMatch.waitForExistence(timeout: 5))
        let ada = app.staticTexts["Ada Chen"].firstMatch
        XCTAssertTrue(ada.waitForExistence(timeout: 5))
        ada.tap()
        let handle = app.buttons["@ada"].firstMatch
        XCTAssertTrue(handle.waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["040g2081040g2081040g"].exists)
        capture(app, "new-email-picker-zh-Hans")
        handle.tap()
        let toField = app.textFields["email.compose.to"].firstMatch
        XCTAssertTrue(toField.waitForExistence(timeout: 5))
        XCTAssertEqual(toField.value as? String, "@ada")
        capture(app, "new-email-picked-handle-zh-Hans")
        picker.tap()
        XCTAssertTrue(ada.waitForExistence(timeout: 5))
        ada.tap()
        let external = app.buttons["design@studio.example"].firstMatch
        XCTAssertTrue(external.waitForExistence(timeout: 5))
        external.tap()
        XCTAssertEqual(toField.value as? String, "@ada, design@studio.example")
        let input = app.textFields["email.compose.subject"].firstMatch
        input.tap()
        input.typeText(String(repeating: "design review ", count: 10))
        XCTAssertGreaterThan(subject.frame.height, to.frame.height)
        app.buttons["取消"].firstMatch.tap()
        let discard = app.buttons["丢弃"].firstMatch
        XCTAssertTrue(discard.waitForExistence(timeout: 5))
        discard.tap()
        XCTAssertTrue(toField.waitForNonExistence(timeout: 5))
        openContacts(app, language: "zh-Hans")
        let contactRow = app.buttons["contacts.row.ada"]
        XCTAssertTrue(contactRow.waitForExistence(timeout: 5))
        contactRow.tap()
        let quickCompose = app.buttons["contacts.quick.compose"]
        XCTAssertTrue(quickCompose.waitForExistence(timeout: 5))
        quickCompose.tap()
        XCTAssertTrue(app.buttons["@ada"].firstMatch.waitForExistence(timeout: 5))
        let chosen = app.buttons["design@studio.example"].firstMatch
        XCTAssertTrue(chosen.waitForExistence(timeout: 5))
        capture(app, "contact-quick-compose-menu-zh-Hans")
        chosen.tap()
        XCTAssertTrue(toField.waitForExistence(timeout: 5))
        XCTAssertEqual(toField.value as? String, "design@studio.example")
    }

    func testComposeReturnsWithAddressesSubjectAndBody() {
        for (lang, extra) in [("en", [String]()), ("zh-Hans", ["--ui-dark"]),
                              ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"])] {
            let app = launch(lang, extra: extra)
            app.buttons["email.compose"].tap()
            let to = app.textFields["email.compose.to"].firstMatch
            XCTAssertTrue(to.waitForExistence(timeout: 5))
            to.tap(); to.typeText("peer@example.test")
            let subject = app.textFields["email.compose.subject"].firstMatch
            subject.tap(); subject.typeText("Unsent subject")
            let body = app.textViews["email.compose.body"].firstMatch
            body.tap(); body.typeText("Keep this paragraph.")
            capture(app, "compose-\(lang)")
            XCUIDevice.shared.press(.home)
            app.activate()
            XCTAssertTrue(body.waitForExistence(timeout: 10))
            XCTAssertEqual(body.value as? String, "Keep this paragraph.")
            XCTAssertEqual(to.value as? String, "peer@example.test")
            XCTAssertEqual(subject.value as? String, "Unsent subject")
            body.tap(); body.typeText(" More.")
            XCTAssertTrue((body.value as? String)?.contains("More.") == true)
            app.terminate()
        }
    }

    func testReturningToAnInterruptedEmailReadShowsTheSameMessage() {
        let app = launch(extra: ["--ui-mail-slow-first-read"])
        app.buttons["email.row.mail-in"].tap()
        XCTAssertTrue(app.descendants(matching: .any)["email.reader.loading"].firstMatch.waitForExistence(timeout: 5), app.debugDescription)
        XCUIDevice.shared.press(.home)
        app.activate()
        let subject = app.staticTexts["Friday design review"]
        XCTAssertTrue(subject.waitForExistence(timeout: 10), app.debugDescription)
        XCTAssertTrue(app.buttons["email.reply"].waitForExistence(timeout: 5))
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(subject.waitForExistence(timeout: 10))
        XCTAssertTrue(app.buttons["email.reply"].waitForExistence(timeout: 5))
    }

    func testContactSearchOpensInAccount() {
        let app = launch()
        app.searchFields.firstMatch.tap()
        app.searchFields.firstMatch.typeText("Ada")
        app.segmentedControls.buttons["All"].firstMatch.tap()
        let result = app.buttons["global.contact.ada"]
        XCTAssertTrue(result.waitForExistence(timeout: 5))
        result.tap()
        XCTAssertTrue(app.buttons["Verify identity"].waitForExistence(timeout: 8), app.debugDescription)
        XCTAssertTrue(app.tabBars.buttons["Account"].isSelected)
    }

    func testMailAndContactScreens() {
        for (language, extras, suffix) in [("en", [String](), "en"), ("zh-Hans", ["--ui-dark"], "zh-dark"),
                                          ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "ar-ax")] {
            let app = launch(language, extra: extras)
            let row = app.buttons["email.row.mail-in"]
            XCTAssertTrue(row.waitForExistence(timeout: 6))
            capture(app, "01-mailbox-\(suffix)")
            row.tap()
            XCTAssertTrue(app.staticTexts["Friday design review"].waitForExistence(timeout: 5))
            capture(app, "02-reader-\(suffix)")
            app.navigationBars.buttons.firstMatch.tap()
            app.buttons["email.compose"].tap()
            XCTAssertTrue(app.buttons["email.compose.send"].waitForExistence(timeout: 5))
            capture(app, "03-compose-\(suffix)")
            app.buttons[["zh-Hans": "取消", "ar": "إلغاء"][language] ?? "Cancel"].firstMatch.tap()
            app.buttons["email.settings.link"].tap()
            XCTAssertTrue(app.navigationBars.buttons.firstMatch.waitForExistence(timeout: 5))
            capture(app, "04-settings-\(suffix)")
            app.navigationBars.buttons.firstMatch.tap()
            openContacts(app, language: language)
            let person = app.buttons["contacts.row.ada"]
            XCTAssertTrue(person.waitForExistence(timeout: 5), app.debugDescription)
            capture(app, "05-contacts-\(suffix)")
            person.tap()
            XCTAssertTrue(app.buttons[["zh-Hans": "编辑", "ar": "تعديل"][language] ?? "Edit"].firstMatch.waitForExistence(timeout: 5))
            capture(app, "06-contact-\(suffix)")
            app.navigationBars.buttons.firstMatch.tap()
            app.buttons["contacts.new"].tap()
            XCTAssertTrue(app.navigationBars.count > 0)
            capture(app, "07-editor-\(suffix)")
            app.buttons[["zh-Hans": "取消", "ar": "إلغاء"][language] ?? "Cancel"].firstMatch.tap()
            app.buttons["contacts.vcard"].tap()
            XCTAssertTrue(app.navigationBars.buttons.count > 0)
            capture(app, "08-vcard-\(suffix)")
            app.terminate()
        }
    }

    func testReplyIdentityDraftAndUnavailableDelivery() {
        let app = launch()
        app.buttons["email.row.mail-in"].tap()
        let reply = app.buttons["email.reply"]
        for _ in 0..<4 where !reply.isHittable { app.swipeUp() }
        reply.tap()
        XCTAssertTrue(app.buttons.matching(NSPredicate(format: "value == %@ OR label CONTAINS %@", "studio-7c@dmsg.net", "studio-7c@dmsg.net")).firstMatch.exists)
        let body = app.textViews["email.compose.body"].firstMatch
        body.tap()
        body.typeText("Keep the review notes")
        app.buttons["Cancel"].firstMatch.tap()
        app.buttons["Keep draft and leave"].tap()
        let send = app.buttons["email.compose.send"]
        XCTAssertTrue(send.waitForNonExistence(timeout: 8))
        wait(for: [expectation(for: NSPredicate(format: "isHittable == true"), evaluatedWith: reply)], timeout: 8)
        reply.tap()
        XCTAssertTrue(send.waitForExistence(timeout: 8))
        for _ in 0..<3 where !body.isHittable { app.swipeUp() }
        XCTAssertTrue(body.waitForExistence(timeout: 5))
        XCTAssertEqual(body.value as? String, "Keep the review notes")
        app.buttons["email.compose.send"].tap()
        XCTAssertTrue(app.buttons["email.compose.send"].waitForExistence(timeout: 5))
        XCTAssertEqual(body.value as? String, "Keep the review notes")
        XCTAssertFalse(app.switches["Confirm recipient identity warning"].exists)
    }

    func testReviewIdentityRequiresAnExplicitComparison() {
        let app = launch()
        openContacts(app)
        app.buttons["contacts.row.ada"].tap()
        app.buttons["Verify identity"].tap()
        let confirm = app.buttons["Mark as verified"]
        XCTAssertTrue(confirm.waitForExistence(timeout: 5))
        XCTAssertFalse(confirm.isEnabled)
        app.tapSwitch("contacts.identity.acknowledge")
        XCTAssertTrue(confirm.isEnabled)
        capture(app, "09-verify-contact-en")
    }

    func testScreenerCancelAndAllowReturnToTheFolder() {
        let app = launch()
        app.buttons["email.folder"].tap()
        app.buttons["Screener"].firstMatch.tap()
        let screened = app.buttons["email.row.mail-screen"]
        XCTAssertTrue(screened.waitForExistence(timeout: 5))
        screened.tap()
        let block = app.buttons["Block globally"].firstMatch
        for _ in 0..<4 where !block.isHittable || block.frame.midY > app.frame.maxY - 120 { app.swipeUp() }
        block.tap()
        let cancel = app.buttons["Cancel"].firstMatch
        let popover = app.popovers.firstMatch
        if popover.waitForExistence(timeout: 2) {
            let outside = popover.frame.midY < app.frame.midY ? 0.85 : 0.15
            app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: outside)).tap()
        } else {
            XCTAssertTrue(cancel.waitForExistence(timeout: 5))
            cancel.tap()
        }
        capture(app, "10-screener-en")
        app.buttons["Allow once"].tap()
        XCTAssertTrue(app.buttons["email.folder"].waitForExistence(timeout: 5))
        XCTAssertTrue(screened.waitForNonExistence(timeout: 5))
        capture(app, "10-screener-empty-en")
    }

    func testScreenerDeleteAsksBesideItsButtonAndLeavesTheMessage() {
        let app = launch()
        app.buttons["email.folder"].tap()
        app.buttons["Screener"].firstMatch.tap()
        let screened = app.buttons["email.row.mail-screen"]
        XCTAssertTrue(screened.waitForExistence(timeout: 5))
        screened.tap()
        let delete = app.buttons["Delete"].firstMatch
        XCTAssertTrue(delete.waitForExistence(timeout: 5))
        let row = delete.frame
        XCTAssertEqual(row.midX, app.frame.midX, accuracy: 2)
        delete.tap()
        app.answer("Delete", beside: row)
        XCTAssertTrue(app.buttons["email.folder"].waitForExistence(timeout: 5))
        XCTAssertTrue(screened.waitForNonExistence(timeout: 5))
    }

    func testHiddenCopyAsksBesideItsControls() {
        let app = launch(extra: ["--ui-mail-hidden-copy"])
        app.buttons["email.row.mail-in"].tap()
        let security = app.buttons.matching(NSPredicate(format: "label CONTAINS 'External SMTP'")).firstMatch
        XCTAssertTrue(security.waitForExistence(timeout: 5))
        security.tap()
        let forget = app.buttons["email.pqmail.forgetKey"]
        for _ in 0..<3 where !forget.isHittable { app.swipeUp() }
        let row = forget.frame
        forget.tap()
        app.answer(nil, beside: row)

        let actions = app.buttons["Actions"].firstMatch
        XCTAssertTrue(actions.waitForExistence(timeout: 5))
        let menu = actions.frame
        actions.tap()
        app.buttons["Reply all"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Reply all to a Bcc message?"].waitForExistence(timeout: 5))
        app.answer("Reply all", beside: menu)
        XCTAssertTrue(app.staticTexts["Reply all to a Bcc message?"].waitForNonExistence(timeout: 5))
    }

    func testEmptyMailboxFoldersRenderAcrossLooks() {
        let looks: [(lang: String, archive: String, empty: String, extra: [String], tag: String)] = [
            ("zh-Hans", "归档", "暂无邮件", [], "empty-mail-zh-light"),
            ("zh-Hans", "归档", "暂无邮件", ["--ui-dark"], "empty-mail-zh-dark"),
            ("ar", "أرشفة", "لا توجد رسائل هنا", [], "empty-mail-ar-light"),
            ("en", "Archive", "No emails here", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "empty-mail-en-ax"),
        ]
        for look in looks {
            let app = launch(look.lang, extra: look.extra)
            let folder = app.buttons["email.folder"]
            XCTAssertTrue(folder.waitForExistence(timeout: 8), look.tag)
            folder.tap()
            let target = app.buttons[look.archive].firstMatch
            XCTAssertTrue(target.waitForExistence(timeout: 5), look.tag)
            target.tap()
            let emptyLabel = app.staticTexts[look.empty].firstMatch
            XCTAssertTrue(emptyLabel.waitForExistence(timeout: 5), look.tag)
            capture(app, look.tag)
            app.terminate()
        }
    }

    func testAddressIsSavedWithoutAnExtraAddAndComposesMail() {
        let app = launch()
        openContacts(app)
        app.buttons["contacts.new"].tap()
        let save = app.buttons["contacts.editor.save"]
        XCTAssertFalse(save.isEnabled)
        let email = app.textFields["contacts.editor.pendingEmail"]
        for _ in 0..<5 where !email.isHittable { app.swipeUp() }
        email.tap()
        email.typeText("mira@studio.example")
        wait(for: [expectation(for: NSPredicate(format: "enabled == true"), evaluatedWith: save)], timeout: 5)
        save.tap()
        let address = app.buttons["contacts.address.mira@studio.example"]
        XCTAssertTrue(address.waitForExistence(timeout: 8), app.debugDescription)
        address.tap()
        let to = app.textFields["email.compose.to"].firstMatch
        XCTAssertTrue(to.waitForExistence(timeout: 5))
        XCTAssertEqual(to.value as? String, "mira@studio.example")
        app.buttons["Cancel"].firstMatch.tap()
        app.buttons["contacts.quick.compose"].tap()
        XCTAssertTrue(to.waitForExistence(timeout: 5))
        XCTAssertEqual(to.value as? String, "mira@studio.example")
    }

    func testInvitationLayout() {
        for (language, options, name) in [
            ("en", [String](), "invite-en"),
            ("zh-Hans", ["--ui-dark"], "invite-zh-dark"),
            ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "invite-ar-ax")
        ] {
            let app = launch(language, extra: options + ["--ui-mail-invitation"])
            app.buttons["email.row.mail-in"].tap()
            let join = app.webViews.links["Join with Google Meet"].firstMatch
            XCTAssertTrue(join.waitForExistence(timeout: 10))
            XCTAssertFalse(app.staticTexts["Plain invitation fallback"].exists)
            for _ in 0..<3 where !join.isHittable { app.swipeUp() }
            capture(app, name + "-inline")
            if language == "en" {
                join.tap()
                let dialog = app.alerts["meet.example.test"]
                XCTAssertTrue(dialog.waitForExistence(timeout: 4))
                XCTAssertTrue(dialog.staticTexts["https://meet.example.test/weekly"].exists)
                capture(app, "invite-link-confirmation")
                dialog.buttons["Cancel"].tap()
                XCTAssertTrue(join.isHittable)
            }
            let formatted = app.buttons["email.formatted"]
            for _ in 0..<4 where !formatted.isHittable { app.swipeUp() }
            XCTAssertTrue(formatted.isHittable)
            formatted.tap()
            // The same link is also in the underlying list. Wait for the sheet's document.
            let full = app.descendants(matching: .any)["email.formatted.body"].firstMatch
            let fullJoin = full.links["Join with Google Meet"].firstMatch
            XCTAssertTrue(fullJoin.waitForExistence(timeout: 12), app.debugDescription)
            XCTAssertTrue(fullJoin.isHittable)
            capture(app, name + "-full")
            app.terminate()
        }
    }

    func testFormattedMailAndNativeAttachmentExport() {
        let app = launch()
        app.buttons["email.row.mail-in"].tap()
        let formatted = app.buttons["email.formatted"]
        for _ in 0..<3 where !formatted.isHittable { app.swipeUp() }
        formatted.tap()
        XCTAssertTrue(app.buttons["email.formatted.close"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.webViews.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "revised notes")).firstMatch.waitForExistence(timeout: 7))
        capture(app, "11-formatted-en")
        app.buttons["email.formatted.close"].tap()
        XCTAssertTrue(app.buttons["email.formatted.close"].waitForNonExistence(timeout: 5))
        let file = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "notes.txt")).firstMatch
        for _ in 0..<4 where !file.isHittable { app.swipeUp() }
        file.tap()
        let picker = app.otherElements["Browse View (Picker)"]
        XCTAssertTrue(picker.waitForExistence(timeout: 20))
        let filename = app.textFields.matching(NSPredicate(format: "value BEGINSWITH %@", "notes")).firstMatch
        // Files can restore the last folder before installing its Save As bar.
        // Re-select the local location and still require the proposed file name.
        if !filename.waitForExistence(timeout: 5), picker.buttons["Browse"].isHittable {
            picker.buttons["Browse"].tap()
            let local = app.staticTexts["On My iPhone"].firstMatch
            XCTAssertTrue(local.waitForExistence(timeout: 5))
            local.tap()
        }
        XCTAssertTrue(filename.waitForExistence(timeout: 10), app.debugDescription)
        capture(app, "12-save-attachment-en")
        picker.swipeDown()
    }

    func testKeyPublicationAndAliasCreationLimit() {
        let app = launch("zh-Hans", extra: ["--ui-mail-key-missing"])
        app.buttons["email.settings.link"].tap()
        let publish = app.buttons["email.key.publish"].firstMatch
        for _ in 0..<8 where !publish.isHittable { app.swipeUp() }
        XCTAssertFalse(app.descendants(matching: .any)["email.alias.annual-limit"].exists)
        XCTAssertTrue(publish.isHittable)
        publish.tap()
        let rotate = app.buttons["email.key.rotate"].firstMatch
        XCTAssertTrue(rotate.waitForExistence(timeout: 5))
        XCTAssertFalse(publish.exists)
        XCTAssertTrue(app.descendants(matching: .any)["email.key.generation"].firstMatch.exists)
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["email.settings.link"].tap()
        for _ in 0..<8 where !rotate.isHittable { app.swipeUp() }
        XCTAssertTrue(rotate.isHittable)
        capture(app, "key-published-zh")
        app.terminate()

        let limited = launch("zh-Hans", extra: ["--ui-dark", "--ui-alias-cap", "--ui-mail-key-offline"])
        limited.buttons["email.settings.link"].tap()
        let add = limited.buttons["email.settings.add-alias"].firstMatch
        for _ in 0..<8 where !add.exists || !limited.descendants(matching: .any)["email.alias.annual-limit"].exists { limited.swipeUp() }
        XCTAssertFalse(add.isEnabled)
        XCTAssertTrue(limited.descendants(matching: .any)["email.alias.annual-limit"].exists)
        let retry = limited.buttons["email.key.retry"].firstMatch
        for _ in 0..<3 where !retry.isHittable { limited.swipeUp() }
        XCTAssertTrue(retry.isHittable)
        capture(limited, "alias-limit-key-offline-zh")
    }

    func testDomainRecordsCanBeCopiedAfterReopeningSettings() {
        let app = launch()
        app.buttons["email.settings.link"].tap()
        let dns = app.buttons["Verify DNS"]
        for _ in 0..<4 where !dns.isHittable { app.swipeUp() }
        dns.tap()
        XCTAssertTrue(app.staticTexts["fixture-verification"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["mx1.example"].exists)
        capture(app, "13-dns-en")
    }

    func testAllScopeFindsMailAndOpensItsFolder() {
        let app = launch()
        let search = app.searchFields.firstMatch
        search.tap()
        search.typeText("Latest notes")
        app.segmentedControls.buttons["All"].firstMatch.tap()
        let result = app.buttons["global.email.mail-out"]
        XCTAssertTrue(result.waitForExistence(timeout: 5))
        result.tap()
        XCTAssertTrue(app.staticTexts["Latest notes"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["email.previous"].isEnabled)
        XCTAssertFalse(app.buttons["email.next"].isEnabled)
        app.buttons["email.reply"].tap()
        let to = app.textFields["email.compose.to"].firstMatch
        XCTAssertTrue(to.waitForExistence(timeout: 5))
        XCTAssertEqual(to.value as? String, "ada@studio.example")
    }

    func testTabletMailAndContactSelection() throws {
        try XCTSkipUnless(UIDevice.current.userInterfaceIdiom == .pad)
        XCUIDevice.shared.orientation = .landscapeLeft
        defer { XCUIDevice.shared.orientation = .portrait }
        let app = launch()
        let mail = app.descendants(matching: .any)["email.row.mail-in"].firstMatch
        XCTAssertTrue(mail.waitForExistence(timeout: 8))
        mail.tap()
        let readerVisible = app.buttons["email.reply"].waitForExistence(timeout: 8)
        capture(app, "14-ipad-reader")
        XCTAssertTrue(readerVisible, app.debugDescription)
        app.buttons["email.select"].tap()
        app.buttons["email.select.row.mail-in"].tap()
        XCTAssertEqual(app.staticTexts["email.selection.count"].label, "1 selected")
        XCTAssertFalse(app.buttons["email.reply"].exists)
        app.buttons["email.selection.done"].tap()
        openContacts(app)
        let person = app.descendants(matching: .any)["contacts.row.ada"].firstMatch
        XCTAssertTrue(person.waitForExistence(timeout: 8))
        person.tap()
        let contactVisible = app.buttons["Verify identity"].waitForExistence(timeout: 8)
        capture(app, "15-ipad-contact")
        XCTAssertTrue(contactVisible, app.debugDescription)
    }

    func testVcardImportNamesEachCountAndExportOpensFiles() {
        let app = launch()
        openContacts(app)
        app.buttons["contacts.vcard"].tap()
        let input = app.textFields["Paste vCard 3.0 / 4.0 (.vcf) content"]
        let paste = input.exists ? input : app.textViews["Paste vCard 3.0 / 4.0 (.vcf) content"]
        paste.tap()
        paste.typeText("BEGIN:VCARD\nVERSION:4.0\nFN:Ada\nEND:VCARD")
        app.buttons["Import vCard"].tap()
        XCTAssertTrue(app.staticTexts["Imported"].waitForExistence(timeout: 6))
        XCTAssertTrue(app.staticTexts["Updated"].exists)
        XCTAssertTrue(app.staticTexts["Skipped"].exists)
        app.buttons["Export vCard (.vcf)"].tap()
        XCTAssertTrue(app.otherElements["Browse View (Picker)"].waitForExistence(timeout: 8))
        capture(app, "16-vcard-files")
    }

    func testLegacyLetterAndBatchSelectionActions() {
        for (language, extra, tag) in [
            ("en", ["--ui-mail-batch"], "en-light"),
            ("zh-Hans", ["--ui-mail-batch", "--ui-dark"], "zh-dark"),
            ("ar", ["--ui-mail-batch", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "ar-ax")
        ] {
            let app = launch(language, extra: extra)
            let legacyRow = app.buttons["email.row.legacy:1111"]
            XCTAssertTrue(legacyRow.waitForExistence(timeout: 8), app.debugDescription)
            let selectBtn = app.buttons["email.select"]
            XCTAssertTrue(selectBtn.waitForExistence(timeout: 5))
            selectBtn.tap()
            let selectAll = app.buttons["email.selection.all"]
            XCTAssertTrue(selectAll.waitForExistence(timeout: 5))
            selectAll.tap()
            XCTAssertTrue(app.buttons["email.batch.archive"].waitForExistence(timeout: 5))
            let count = app.staticTexts["email.selection.count"]
            XCTAssertTrue(count.isHittable)
            if language == "en" { XCTAssertEqual(count.label, "3 selected") }
            capture(app, "17-batch-\(tag)")
            if language == "en" {
                app.buttons["email.batch.archive"].tap()
                XCTAssertTrue(legacyRow.waitForNonExistence(timeout: 6))
                app.buttons["email.folder"].tap()
                app.buttons["Archive"].firstMatch.tap()
                XCTAssertTrue(legacyRow.waitForExistence(timeout: 6))
            } else {
                app.buttons["email.selection.done"].tap()
            }
            app.terminate()
        }
    }

    func testRichTextComposeFormattingAndPreview() {
        for (language, extra, tag) in [
            ("en", [String](), "en-light"),
            ("zh-Hans", ["--ui-dark"], "zh-dark"),
            ("ar", ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"], "ar-ax")
        ] {
            let app = launch(language, extra: extra)
            app.buttons["email.compose"].tap()
            let formatToggle = app.buttons["email.compose.format"]
            XCTAssertTrue(formatToggle.waitForExistence(timeout: 5), app.debugDescription)
            formatToggle.tap()
            let modeControl = app.segmentedControls["email.compose.mode"]
            XCTAssertTrue(modeControl.waitForExistence(timeout: 5), app.debugDescription)
            let boldBtn = app.buttons["email.compose.format.bold"]
            XCTAssertTrue(boldBtn.waitForExistence(timeout: 5), app.debugDescription)
            let body = app.textViews["email.compose.body"].firstMatch
            XCTAssertTrue(body.waitForExistence(timeout: 5))
            body.tap()
            body.typeText("## Summary\n\nShip v2.2: ")
            boldBtn.tap()
            body.typeText("ready")
            XCTAssertEqual(body.value as? String, "## Summary\n\nShip v2.2: **ready**")
            capture(app, "18-richtext-write-\(tag)")
            let previewLabel = ["ar": "معاينة", "zh-Hans": "预览"][language] ?? "Preview"
            modeControl.buttons[previewLabel].tap()
            let preview = app.descendants(matching: .any)["email.compose.preview"].firstMatch
            XCTAssertTrue(preview.waitForExistence(timeout: 5), app.debugDescription)
            XCTAssertTrue(app.webViews.firstMatch.staticTexts["Summary"].waitForExistence(timeout: 8), app.debugDescription)
            capture(app, "18-richtext-preview-\(tag)")
            app.terminate()
        }
    }
}
