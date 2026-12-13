import XCTest

/// Before-and-after screenshots for visual changes (DESIGN.md, "Checking a change"):
/// the main screens in light and dark, English and Simplified Chinese, plus one
/// accessibility text size and Arabic. `scripts/ios/export-screenshots.sh` copies the
/// attachments out of the result bundle.
@MainActor
final class VisualBaselineTests: XCTestCase {
    private struct Look {
        let language: String, locale: String, dark: Bool, large: Bool
        /// The Account tab title: iPad shows the tabs as a top bar of plain buttons, not a TabBar.
        var account: String { ["zh-Hans": "账户", "ar": "الحساب"][language] ?? "Account" }
        var name: String { "\(language)-\(dark ? "dark" : "light")\(large ? "-ax" : "")" }
        var arguments: [String] {
            ["--ui-testing", "-AppleLanguages", "(\(language))", "-AppleLocale", locale]
                + (dark ? ["--ui-dark"] : [])
                + (large ? ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityL"] : [])
        }
    }

    private let looks = [
        Look(language: "en", locale: "en_US", dark: false, large: false),
        Look(language: "en", locale: "en_US", dark: true, large: false),
        Look(language: "zh-Hans", locale: "zh_CN", dark: false, large: false),
        Look(language: "zh-Hans", locale: "zh_CN", dark: true, large: false),
        Look(language: "en", locale: "en_US", dark: false, large: true),
        Look(language: "ar", locale: "ar_SA", dark: false, large: false),
    ]

    override func setUp() { continueAfterFailure = false }

    func testVaultAndAccount() {
        for look in looks {
            let app = launch(look)
            let item = app.buttons["vault.item.fixture-github"]
            XCTAssertTrue(item.waitForExistence(timeout: 10), look.name)
            shot(app, look, "vault")
            item.tap()
            XCTAssertTrue(app.staticTexts["vault.detail.title"].waitForExistence(timeout: 5), look.name)
            shot(app, look, "vault-detail")
            app.buttons[look.account].firstMatch.tap()
            XCTAssertTrue(app.buttons["account.profile"].waitForExistence(timeout: 5), look.name)
            shot(app, look, "account")
            let advanced = app.buttons["account.advanced"]
            for _ in 0..<7 where !advanced.isHittable { app.swipeUp() }
            XCTAssertTrue(advanced.isHittable, look.name)
            advanced.tap()
            XCTAssertTrue(app.buttons["account.hardware"].waitForExistence(timeout: 5), look.name)
            let walletLabel = ["zh-Hans": "多签钱包", "ar": "محافظ متعددة التوقيعات"][look.language] ?? "Multisig wallets"
            XCTAssertFalse(app.buttons[walletLabel].exists, look.name)
            shot(app, look, "advanced")
            app.terminate()
        }
    }

    func testMessages() {
        for look in looks {
            let app = launch(look, ["--ui-channel", "--ui-channel-thread"])
            let channel = app.buttons["channel.row.fixture-channel"]
            XCTAssertTrue(channel.waitForExistence(timeout: 10), look.name)
            shot(app, look, "messages")
            channel.tap()
            XCTAssertTrue(app.buttons["conversation.title"].waitForExistence(timeout: 5), look.name)
            shot(app, look, "conversation")
            app.terminate()
        }
    }

    func testLocalAccount() {
        for look in looks {
            let app = launch(look, ["--ui-local-files"])
            app.buttons[look.account].firstMatch.tap()
            let title = ["zh-Hans": "本地账户", "ar": "حساب محلي"][look.language] ?? "Local account"
            XCTAssertTrue(app.navigationBars[title].waitForExistence(timeout: 5), look.name)
            shot(app, look, "local-account")
            app.terminate()
        }
    }

    func testNearbyVaultSelection() {
        for look in looks {
            let app = launch(look, ["--ui-vault-rich", "--ui-vault-detail"])
            let item = app.buttons["vault.item.fixture-api"]
            XCTAssertTrue(item.waitForExistence(timeout: 10), look.name)
            item.tap()
            app.buttons["vault.detail.more"].tap()
            app.buttons["vault.share"].tap()
            let destination = app.buttons["secret.snapshot.destination"]
            XCTAssertTrue(destination.waitForExistence(timeout: 5), look.name)
            destination.tap()
            let nearbyLabel = ["zh-Hans": "近场分享", "ar": "مشاركة قريبة"][look.language] ?? "Share nearby"
            let nearbyChoice = app.buttons[nearbyLabel].firstMatch
            XCTAssertTrue(nearbyChoice.waitForExistence(timeout: 5), look.name)
            nearbyChoice.tap()
            let credential = app.switches["secret.snapshot.field.credential"]
            for _ in 0..<4 where !credential.exists { app.swipeUp() }
            XCTAssertTrue(credential.waitForExistence(timeout: 5), look.name)
            XCTAssertEqual(credential.value as? String, "1")
            shot(app, look, "nearby-vault")
            app.terminate()
        }
    }

    func testReturningAccount() {
        for look in looks {
            let app = launch(look, ["--ui-access"])
            XCTAssertTrue(app.buttons["login.unlock"].waitForExistence(timeout: 10), look.name)
            shot(app, look, "returning")
            app.terminate()
        }
    }

    func testVaultEditorMenus() {
        for look in looks {
            let app = launch(look)
            let add = app.buttons["vault.add"]
            XCTAssertTrue(add.waitForExistence(timeout: 10), look.name)
            add.tap()
            let form = app.collectionViews["vault.edit.form"]
            XCTAssertTrue(form.waitForExistence(timeout: 5), look.name)
            let typeButton = app.buttons["vault.edit.type"]
            for _ in 0..<4 where !typeButton.isHittable { form.swipeUp() }
            XCTAssertTrue(typeButton.waitForExistence(timeout: 5), look.name)
            typeButton.tap()
            let loginLabel = ["zh-Hans": "登录信息", "ar": "بيانات دخول"][look.language] ?? "Login"
            let loginButton = app.buttons[loginLabel].firstMatch
            XCTAssertTrue(loginButton.waitForExistence(timeout: 5), look.name)
            shot(app, look, "vault-item-types")
            loginButton.tap()
            let addField = app.descendants(matching: .any).matching(identifier: "vault.edit.add-field").firstMatch
            for _ in 0..<8 where !addField.exists || !addField.isHittable { form.swipeUp() }
            XCTAssertTrue(addField.isHittable, look.name)
            addField.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
            let hidden = app.buttons["vault.edit.add-field.concealed"]
            XCTAssertTrue(hidden.waitForExistence(timeout: 5), look.name)
            XCTAssertEqual(hidden.label, ["zh-Hans": "隐藏", "ar": "مخفي"][look.language] ?? "Hidden", look.name)
            XCTAssertEqual(app.buttons["vault.edit.add-field.url"].label,
                           ["zh-Hans": "网址", "ar": "عنوان ويب"][look.language] ?? "Web address", look.name)
            shot(app, look, "vault-field-types")
            app.terminate()
        }
    }

    private func launch(_ look: Look, _ extra: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = look.arguments + extra
        app.launch()
        return app
    }

    private func shot(_ app: XCUIApplication, _ look: Look, _ screen: String) {
        // Let navigation and tab transitions settle before capturing the final layout.
        Thread.sleep(forTimeInterval: 1)
        let attachment = XCTAttachment(screenshot: app.screenshot())
        attachment.name = "\(screen)-\(look.name)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
