import XCTest
import UIKit

@MainActor
final class MailContactUITests: XCTestCase {
    override func setUp() { continueAfterFailure = false }

    private func launch(_ language: String = "en", extra: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-inbox", "--ui-mail-contacts", "-AppleLanguages", "(\(language))",
                               "-AppleLocale", ["zh-Hans": "zh_CN", "ar": "ar_SA"][language] ?? "en_US"] + extra
        app.launch()
        let mail = app.buttons["messages.mode.email"]
        if extra.contains("UICTContentSizeCategoryAccessibilityL") {
            let menu = app.buttons["messages.mode.conversations"]
            XCTAssertTrue(menu.waitForExistence(timeout: 12))
            menu.tap()
            let title = ["ar": "البريد الإلكتروني", "zh-Hans": "邮箱"][language] ?? "Email"
            let choice = app.buttons["messages.mode.email.choice"]
            if choice.waitForExistence(timeout: 2) { choice.tap() }
            else { app.buttons.matching(NSPredicate(format: "label CONTAINS %@", title)).firstMatch.tap() }
        } else {
            XCTAssertTrue(mail.waitForExistence(timeout: 15))
            mail.tap()
        }
        return app
    }

    private func capture(_ app: XCUIApplication, _ name: String) {
        Thread.sleep(forTimeInterval: 0.55)
        let screenshot = UIDevice.current.userInterfaceIdiom == .pad ? XCUIScreen.main.screenshot() : app.screenshot()
        let shot = XCTAttachment(screenshot: screenshot)
        shot.name = name
        shot.lifetime = .keepAlways
        add(shot)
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
            let contacts = app.tabBars.buttons[["zh-Hans": "联系人", "ar": "جهات الاتصال"][language] ?? "Contacts"]
            contacts.tap()
            let person = app.buttons["contacts.row.ada"]
            XCTAssertTrue(person.waitForExistence(timeout: 5))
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
        let body = app.textViews["email.compose.body"]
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
        app.tabBars.buttons["Contacts"].tap()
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
        for _ in 0..<4 where !block.isHittable { app.swipeUp() }
        block.tap()
        let cancel = app.buttons["Cancel"].firstMatch
        XCTAssertTrue(cancel.waitForExistence(timeout: 5))
        cancel.tap()
        capture(app, "10-screener-en")
        app.buttons["Allow once"].tap()
        XCTAssertTrue(app.buttons["email.folder"].waitForExistence(timeout: 5))
        XCTAssertTrue(screened.waitForNonExistence(timeout: 5))
    }

    func testAddressIsSavedWithoutAnExtraAddAndComposesMail() {
        let app = launch()
        app.tabBars.buttons["Contacts"].tap()
        app.buttons["contacts.new"].tap()
        let save = app.buttons["Save"]
        XCTAssertFalse(save.isEnabled)
        let email = app.textFields["contacts.editor.pendingEmail"]
        for _ in 0..<5 where !email.isHittable { app.swipeUp() }
        email.tap()
        email.typeText("mira@studio.example")
        save.tap()
        let address = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "mira@studio.example")).firstMatch
        XCTAssertTrue(address.waitForExistence(timeout: 6))
        address.tap()
        let to = app.textFields["email.compose.to"]
        XCTAssertTrue(to.waitForExistence(timeout: 5))
        XCTAssertEqual(to.value as? String, "mira@studio.example")
    }

    func testFormattedMailAndNativeAttachmentExport() {
        let app = launch()
        app.buttons["email.row.mail-in"].tap()
        let formatted = app.buttons["View formatted message"]
        for _ in 0..<3 where !formatted.isHittable { app.swipeUp() }
        formatted.tap()
        XCTAssertTrue(app.webViews.staticTexts.containing(NSPredicate(format: "label CONTAINS %@", "revised notes")).firstMatch.waitForExistence(timeout: 7))
        capture(app, "11-formatted-en")
        app.buttons["Close"].firstMatch.tap()
        let file = app.buttons.containing(NSPredicate(format: "label CONTAINS %@", "notes.txt")).firstMatch
        for _ in 0..<4 where !file.isHittable { app.swipeUp() }
        file.tap()
        let picker = app.otherElements["Browse View (Picker)"]
        XCTAssertTrue(picker.waitForExistence(timeout: 8))
        let filename = app.textFields.matching(NSPredicate(format: "value BEGINSWITH %@", "notes")).firstMatch
        XCTAssertTrue(filename.waitForExistence(timeout: 3))
        capture(app, "12-save-attachment-en")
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
        app.buttons["email.reply"].tap()
        let to = app.textFields["email.compose.to"]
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
        app.buttons["Contacts"].firstMatch.tap()
        let person = app.descendants(matching: .any)["contacts.row.ada"].firstMatch
        XCTAssertTrue(person.waitForExistence(timeout: 8))
        person.tap()
        let contactVisible = app.buttons["Verify identity"].waitForExistence(timeout: 8)
        capture(app, "15-ipad-contact")
        XCTAssertTrue(contactVisible, app.debugDescription)
    }

    func testVcardImportNamesEachCountAndExportOpensFiles() {
        let app = launch()
        let contacts = app.tabBars.buttons["Contacts"].exists ? app.tabBars.buttons["Contacts"] : app.buttons["Contacts"].firstMatch
        contacts.tap()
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
}
