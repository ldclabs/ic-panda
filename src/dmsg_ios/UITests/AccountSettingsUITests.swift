import UIKit
import XCTest

@MainActor final class AccountSettingsUITests: XCTestCase {
    private func open(_ extra: [String] = []) -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "-AppleLanguages", "(en)", "-AppleLocale", "en_US"] + extra
        app.launch()
        let account = app.buttons["Account"].firstMatch
        XCTAssertTrue(account.waitForExistence(timeout: 8))
        account.tap()
        return app
    }

    /// XCTest can wait longer than the confirmation is shown. Check the clipboard write.
    private func assertCopies(_ label: String, in app: XCUIApplication) {
        let clipboard = UIPasteboard.general
        let before = clipboard.changeCount
        tap(label, in: app)
        XCTAssertGreaterThan(clipboard.changeCount, before, label)
    }

    private func tap(_ label: String, in app: XCUIApplication) {
        let button = app.buttons[label].firstMatch
        _ = button.waitForExistence(timeout: 1)
        for _ in 0..<12 where !button.isHittable { app.swipeUp() }
        XCTAssertTrue(button.isHittable, label); button.tap()
    }

    private func capture(_ app: XCUIApplication, _ name: String) {
        let shot = XCTAttachment(screenshot: app.screenshot()); shot.name = name; shot.lifetime = .keepAlways; add(shot)
    }

    func testLocalAccountActions() {
        let app = open(["--ui-local-files"])
        let switchAccount = app.buttons["account.switch"]
        let lock = app.buttons["account.lock"]
        let remove = app.buttons["account.local-data"]
        XCTAssertEqual(switchAccount.label, "Switch account")
        XCTAssertLessThan(switchAccount.frame.midY, lock.frame.midY)
        XCTAssertLessThan(lock.frame.midY, remove.frame.midY)

        switchAccount.tap()
        XCTAssertTrue(app.buttons["accounts.sign-in"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.firstMatch.tap()
        remove.tap()
        XCTAssertTrue(app.buttons["account.remove-local"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.firstMatch.tap()
        lock.tap()
        XCTAssertTrue(app.buttons["login.start"].waitForExistence(timeout: 5))
    }

    func testDefaultWelcomeOffersPasskeyAndInternetIdentity() {
        for (language, label) in [("en", "Open an existing account"), ("zh-Hans", "打开已有账号"), ("ar", "فتح حساب موجود")] {
            let app = XCUIApplication()
            // No --ui-passkey: the default preview must match the normal welcome screen.
            app.launchArguments = ["--ui-testing", "--ui-welcome", "-AppleLanguages", "(\(language))"] + (language == "ar" ? ["--ui-dark"] : [])
            app.launch()
            let login = app.buttons["login.start"]
            XCTAssertTrue(login.waitForExistence(timeout: 8))
            XCTAssertTrue(app.buttons["login.local"].exists)
            XCTAssertEqual(app.buttons["login.join"].label, label)
            XCTAssertTrue(login.isEnabled)
            XCTAssertTrue(app.buttons["login.ii"].exists)
            XCTAssertFalse(app.alerts.firstMatch.exists)
            capture(app, "Default welcome with both login methods · \(language)")
            login.tap()
            XCTAssertTrue(app.buttons["passkey.login"].waitForExistence(timeout: 3))
            XCTAssertFalse(app.buttons["login.create-passkey"].exists)
            app.navigationBars.buttons.element(boundBy: 0).tap()
            app.buttons["login.new-workspace"].tap()
            let create = app.buttons["login.create-passkey"]
            XCTAssertTrue(create.waitForExistence(timeout: 3))
            XCTAssertFalse(app.buttons["passkey.login"].exists)
            XCTAssertTrue(create.isHittable)
            capture(app, "Default preview passkey choices · \(language)")
            app.terminate()
        }
    }

    func testWelcomeWithoutPasskeyCapabilityKeepsInternetIdentity() {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-welcome", "--ui-no-passkey", "-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        let login = app.buttons["login.start"]
        XCTAssertTrue(login.waitForExistence(timeout: 8))
        XCTAssertEqual(login.label, "Continue with Internet Identity")
        XCTAssertTrue(login.isEnabled)
        XCTAssertFalse(app.buttons["login.ii"].exists)
        XCTAssertFalse(app.buttons["passkey.login"].exists)
        XCTAssertFalse(app.buttons["login.create-passkey"].exists)
        capture(app, "Explicit Internet Identity-only preview")
        app.terminate()
    }

    func testExpiredLoginKeepsLocalPasswordCopyAvailable() {
        for (language, accountTab, vaultTab) in [("en", "Account", "Vault"), ("zh-Hans", "账户", "保险库"), ("ar", "الحساب", "الخزنة")] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-login-expired", "-AppleLanguages", "(\(language))"] + (language == "en" ? [] : ["--ui-dark"])
            app.launch()
            XCTAssertTrue(app.buttons[accountTab].waitForExistence(timeout: 8))
            app.buttons[accountTab].tap()
            XCTAssertTrue(app.buttons["account.login"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.buttons["account.login"].isEnabled)
            XCTAssertFalse(app.alerts.firstMatch.exists)
            XCTAssertFalse(app.sheets.firstMatch.exists)
            capture(app, "Local access without II login · \(language)")
            app.buttons[vaultTab].tap()
            XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 5))
            app.buttons["vault.item.fixture-github"].tap()
            let copy = app.buttons["vault.copy.password"]
            XCTAssertTrue(copy.waitForExistence(timeout: 5)); copy.tap()
            XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
            XCTAssertFalse(app.alerts.firstMatch.exists)
            XCTAssertFalse(app.sheets.firstMatch.exists)
            capture(app, "Password copy without II login · \(language)")
            app.terminate()
        }
    }

    func testPasskeyWelcomeAndRenewableExpiry() {
        for language in ["en", "zh-Hans", "fr", "ar"] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-welcome", "--ui-passkey-full", "-AppleLanguages", "(\(language))"] + (language == "en" ? [] : ["--ui-dark"])
            app.launch()
            XCTAssertTrue(app.buttons["login.start"].waitForExistence(timeout: 8))
            XCTAssertFalse(app.buttons["login.create-passkey"].exists)
            XCTAssertTrue(app.buttons["login.ii"].exists)
            capture(app, "Passkey welcome · \(language)")
            XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 5))
            app.alerts.firstMatch.buttons.firstMatch.tap()
            app.buttons["login.start"].tap()
            XCTAssertTrue(app.buttons["passkey.login"].waitForExistence(timeout: 3))
            XCTAssertFalse(app.buttons["login.create-passkey"].exists)
            let reset = app.buttons["login.reset-devices"]
            for _ in 0..<4 where !reset.isHittable { app.swipeUp() }
            XCTAssertTrue(reset.isHittable)
            capture(app, "Passkey session limit action · \(language)")
            app.terminate()
        }
        let app = open(["--ui-passkey", "--ui-login-expired"])
        XCTAssertTrue(app.buttons["account.lock"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["account.login"].exists)
        app.buttons["Vault"].tap()
        app.buttons["vault.item.fixture-github"].tap()
        let copy = app.buttons["vault.copy.password"]
        XCTAssertTrue(copy.waitForExistence(timeout: 5)); copy.tap()
        XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(app.sheets.firstMatch.exists)
        capture(app, "Expired renewable login keeps local copy available")
        app.terminate()
    }

    func testPasskeyRateLimitDoesNotOfferSigningOutDevices() {
        for language in ["en", "zh-Hans", "fr", "ar"] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-welcome", "--ui-passkey-quota", "-AppleLanguages", "(\(language))"] + (language == "en" ? [] : ["--ui-dark"])
            app.launch()
            XCTAssertTrue(app.buttons["login.start"].waitForExistence(timeout: 8))
            XCTAssertTrue(app.buttons["login.start"].isEnabled)
            XCTAssertFalse(app.buttons["login.reset-devices"].exists)
            XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 5))
            capture(app, "Passkey rate limit error · \(language)")
            app.alerts.firstMatch.buttons.firstMatch.tap()
            app.buttons["login.start"].tap()
            XCTAssertTrue(app.buttons["passkey.login"].waitForExistence(timeout: 3))
            XCTAssertFalse(app.buttons["login.reset-devices"].exists)
            XCTAssertTrue(app.buttons["passkey.login"].isHittable)
            capture(app, "Passkey rate limit keeps login retry · \(language)")
            app.terminate()
        }
    }

    func testOtherAccountUsesOnePasskeyEntryAndCanReturnToLocalUnlock() {
        for language in ["en", "zh-Hans", "fr", "ar"] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-access", "--ui-sign-in-another", "-AppleLanguages", "(\(language))"] + (language == "en" ? [] : ["--ui-dark"])
            app.launch()
            let login = app.buttons["login.start"]
            XCTAssertTrue(login.waitForExistence(timeout: 8))
            XCTAssertFalse(app.buttons["login.unlock"].exists)
            XCTAssertFalse(app.buttons["login.authorize"].exists)
            XCTAssertFalse(app.buttons["login.create-passkey"].exists)
            XCTAssertTrue(app.buttons["login.ii"].exists)
            capture(app, "Other account login · \(language)")
            login.tap()
            XCTAssertTrue(app.buttons["passkey.login"].waitForExistence(timeout: 3))
            let create = app.buttons["login.create-passkey"]
            for _ in 0..<5 where !create.isHittable { app.swipeUp() }
            XCTAssertTrue(create.isHittable)
            capture(app, "Passkey login and new identity explanation · \(language)")
            app.navigationBars.buttons.element(boundBy: 0).tap()
            let cancel = app.buttons["login.cancel-account"]
            XCTAssertTrue(cancel.waitForExistence(timeout: 3)); cancel.tap()
            XCTAssertTrue(app.buttons["login.unlock"].waitForExistence(timeout: 3))
            app.terminate()
        }
    }

    func testUnregisteredPasskeyHasAnActionableError() {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-welcome", "--ui-passkey-missing", "-AppleLanguages", "(zh-Hans)"]
        app.launch()
        XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 8))
        XCTAssertFalse(app.alerts.staticTexts["NOT_FOUND"].exists)
        capture(app, "Unregistered passkey guidance · zh-Hans")
        app.alerts.firstMatch.buttons.firstMatch.tap()
        app.buttons["login.start"].tap()
        XCTAssertTrue(app.buttons["passkey.login"].waitForExistence(timeout: 3))
        app.terminate()
    }

    func testPasskeyBindingShowsButtonProgressAndContinuesTheSavedAttempt() {
        for (language, dark) in [("en", false), ("zh-Hans", false), ("zh-Hans", true), ("fr", true), ("ar", true)] {
            let app = XCUIApplication()
            let appearance = dark ? "dark" : "light"
            app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-passkey-binding", "-AppleLanguages", "(\(language))"] + (dark ? ["--ui-dark"] : [])
            app.launch()
            let account = app.buttons["account.tab"]
            if account.waitForExistence(timeout: 2) { account.tap() }
            else { app.tabBars.buttons.element(boundBy: 3).tap() }
            tap("account.security", in: app)
            tap("security.logins", in: app)
            let add = app.buttons["security.bind-passkey"]
            XCTAssertTrue(add.waitForExistence(timeout: 5)); add.tap()
            let create = app.buttons.matching(identifier: "security.create-passkey").firstMatch
            XCTAssertTrue(create.waitForExistence(timeout: 3)); create.tap()
            let busy = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == false"), object: add)
            XCTAssertEqual(XCTWaiter.wait(for: [busy], timeout: 2), .completed)
            XCTAssertFalse((add.value as? String ?? "").isEmpty)
            capture(app, "Passkey binding progress on action · \(language) · \(appearance)")
            XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 6))
            let dismiss = app.alerts.firstMatch.buttons.firstMatch
            let dismissReady = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: dismiss)
            XCTAssertEqual(XCTWaiter.wait(for: [dismissReady], timeout: 3), .completed)
            dismiss.tap()
            XCTAssertTrue(app.alerts.firstMatch.waitForNonExistence(timeout: 3))
            XCTAssertTrue(app.staticTexts["security.passkey-pending"].exists || app.otherElements["security.passkey-pending"].exists)
            capture(app, "Passkey binding retry kept · \(language) · \(appearance)")
            add.tap()
            XCTAssertTrue(app.staticTexts["approval.source"].waitForExistence(timeout: 7), "Retry proceeds to the approval without creating another credential")
            XCTAssertTrue(add.waitForNonExistence(timeout: 3))
            capture(app, "Passkey binding approval after retry · \(language) · \(appearance)")
            app.terminate()
        }
    }

    func testFullPasskeyCanBeResetAndBoundFromAnInternetIdentityAccount() {
        for (language, dark) in [("en", false), ("zh-Hans", false), ("zh-Hans", true), ("fr", true), ("ar", true)] {
            let app = XCUIApplication()
            let appearance = dark ? "dark" : "light"
            app.launchArguments = ["--ui-testing", "--ui-passkey", "--ui-passkey-binding", "--ui-passkey-capacity", "-AppleLanguages", "(\(language))"] + (dark ? ["--ui-dark"] : [])
            app.launch()
            XCTAssertTrue(app.tabBars.buttons.element(boundBy: 3).waitForExistence(timeout: 8))
            app.tabBars.buttons.element(boundBy: 3).tap()
            tap("account.security", in: app); tap("security.logins", in: app)
            tap("security.bind-passkey", in: app); tap("security.use-passkey", in: app)
            XCTAssertTrue(app.alerts.firstMatch.waitForExistence(timeout: 7))
            XCTAssertFalse(app.alerts.firstMatch.staticTexts.allElementsBoundByIndex.contains { $0.label.contains("SESSION_LIMIT_EXCEEDED") })
            let dismiss = app.alerts.firstMatch.buttons.firstMatch
            let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: dismiss)
            XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 3), .completed); dismiss.tap()
            XCTAssertTrue(app.alerts.firstMatch.waitForNonExistence(timeout: 3))
            XCTAssertFalse(app.buttons["security.logout-all"].exists, "The current account uses Internet Identity")
            let reset = app.buttons["security.reset-passkey"]
            XCTAssertTrue(reset.waitForExistence(timeout: 3))
            for _ in 0..<4 where !reset.isHittable { app.swipeUp() }
            capture(app, "Reset full passkey before binding · \(language) · \(appearance)")
            reset.tap()
            let busy = XCTNSPredicateExpectation(predicate: NSPredicate(format: "enabled == false"), object: reset)
            XCTAssertEqual(XCTWaiter.wait(for: [busy], timeout: 2), .completed)
            capture(app, "Reset selected passkey progress · \(language) · \(appearance)")
            XCTAssertTrue(app.staticTexts["approval.source"].waitForExistence(timeout: 8))
            XCTAssertTrue(app.buttons["security.bind-passkey"].waitForNonExistence(timeout: 3))
            capture(app, "Same passkey binding approval after reset · \(language) · \(appearance)")
            app.terminate()
        }
    }

    func testLoginExpiryOnlyAddsAnAccountAction() {
        let app = open(["--ui-login-expiring"])
        // The account page shows well before the fixture login expires.
        XCTAssertTrue(app.buttons["account.lock"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["account.login"].exists)
        XCTAssertTrue(app.buttons["account.login"].waitForExistence(timeout: 40))
        XCTAssertTrue(app.buttons["account.lock"].exists)
        XCTAssertFalse(app.buttons["login.start"].exists)
        XCTAssertFalse(app.alerts.firstMatch.exists)
        capture(app, "II expiry leaves the workspace unlocked")
    }

    func testAccountSwitcherShowsNamesAndIDs() {
        checkAccountNames(language: "en", locale: "en_US", tab: "Account", personal: "Personal", dark: false)
    }

    func testAccountSwitcherShowsNamesInDarkChinese() {
        checkAccountNames(language: "zh-Hans", locale: "zh_CN", tab: "账户", personal: "个人账号", dark: true)
    }

    func testSlowDeviceApprovalReturnsFromPrivacyShieldWhileStillWaiting() {
        for (language, tab, confirm, waiting) in [
            ("en", "Account", "Approve this request", "Waiting for confirmation"),
            ("zh-Hans", "账户", "批准本次请求", "等待确认"),
            ("ar", "الحساب", "الموافقة على هذا الطلب", "في انتظار التأكيد")
        ] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-approval", "--ui-slow-approval", "-AppleLanguages", "(\(language))"] + (language == "en" ? [] : ["--ui-dark"])
            app.launch()
            XCTAssertTrue(app.buttons[tab].waitForExistence(timeout: 8)); app.buttons[tab].tap()
            tap("account.approvals", in: app)
            let request = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Studio iPhone")).firstMatch
            XCTAssertTrue(request.waitForExistence(timeout: 5)); request.tap()
            let approve = app.buttons["approval.approve"]
            XCTAssertTrue(approve.waitForExistence(timeout: 5))
            let buttonWidth = approve.frame.width
            approve.tap()
            app.alerts.buttons[confirm].tap()
            let hint = app.staticTexts["approval.decision-hint"]
            let visible = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@ AND hittable == true", waiting), object: hint)
            XCTAssertEqual(XCTWaiter.wait(for: [visible], timeout: 3), .completed)
            XCTAssertFalse(approve.isEnabled)
            XCTAssertEqual(approve.frame.width, buttonWidth, accuracy: 1)
            XCTAssertFalse(app.images["workspace.privacy-shield"].exists)
            capture(app, "Slow device approval remains visible · \(language)")
            let finished = XCTNSPredicateExpectation(predicate: NSPredicate(format: "exists == false"), object: approve)
            XCTAssertEqual(XCTWaiter.wait(for: [finished], timeout: 12), .completed)
            let result = app.staticTexts["approval.status"]
            XCTAssertTrue(result.waitForExistence(timeout: 5))
            XCTAssertEqual(result.label, ["en": "Completed", "zh-Hans": "已完成", "ar": "مكتمل"][language])
            XCTAssertTrue(result.isHittable)
            XCTAssertFalse(app.images["workspace.privacy-shield"].exists)
            capture(app, "Device approval completed · \(language)")
            app.terminate()
        }
    }

    func testUnconfirmedDeviceApprovalShowsErrorInsteadOfPrivacyShield() {
        let app = open(["--ui-approval", "--ui-slow-approval", "--ui-approval-failure"])
        tap("account.approvals", in: app)
        let request = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Studio iPhone")).firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 5)); request.tap()
        XCTAssertTrue(app.buttons["approval.approve"].waitForExistence(timeout: 5)); app.buttons["approval.approve"].tap()
        app.alerts.buttons["Approve this request"].tap()
        let error = app.alerts.staticTexts["The result is not confirmed. Reconcile this request before retrying."]
        XCTAssertTrue(error.waitForExistence(timeout: 12))
        XCTAssertFalse(app.images["workspace.privacy-shield"].exists)
        XCTAssertFalse(app.staticTexts["done"].exists)
        capture(app, "Unconfirmed device approval stays accessible")
        app.alerts.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["Refresh"].waitForExistence(timeout: 5))
        app.terminate()
    }

    func testCompletedApprovalRemainsVisibleAfterDetailRefreshFails() {
        let app = open(["--ui-approval", "--ui-approval-result-reread-failure"])
        tap("account.approvals", in: app)
        let request = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Studio iPhone")).firstMatch
        XCTAssertTrue(request.waitForExistence(timeout: 5)); request.tap()
        let approve = app.buttons["approval.approve"]
        XCTAssertTrue(approve.waitForExistence(timeout: 5)); approve.tap()
        app.alerts.buttons["Approve this request"].tap()
        let retry = app.buttons["approval.detail-retry"]
        for _ in 0..<6 where !retry.isHittable { app.swipeUp() }
        XCTAssertTrue(retry.exists)
        let status = app.staticTexts["approval.status"]
        for _ in 0..<6 where !status.isHittable { app.swipeDown() }
        XCTAssertEqual(status.label, "Completed")
        XCTAssertFalse(approve.exists)
    }

    func testFailedApprovalRefreshDoesNotClaimThereAreNoRequests() {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-approval-refresh-failure", "-AppleLanguages", "(en)"]
        app.launch()
        app.buttons["Account"].firstMatch.tap()
        tap("account.approvals", in: app)
        let retry = app.buttons["approvals.retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 5))
        let empty = app.descendants(matching: .any)["approvals.empty"].firstMatch
        XCTAssertFalse(empty.exists)
        retry.tap()
        XCTAssertTrue(empty.waitForExistence(timeout: 5))
        XCTAssertFalse(retry.exists)
    }

    func testApprovalLayoutAndConfirmations() {
        for (language, dark) in [("en", false), ("zh-Hans", true), ("de", false), ("ar", true)] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-approval", "-AppleLanguages", "(\(language))"] + (dark ? ["--ui-dark"] : [])
            app.launch()
            let tab = app.buttons[["en": "Account", "zh-Hans": "账户", "de": "Konto", "ar": "الحساب"][language]!].firstMatch
            XCTAssertTrue(tab.waitForExistence(timeout: 8)); tab.tap()
            tap("account.approvals", in: app)
            let request = app.buttons.matching(NSPredicate(format: "label CONTAINS %@", "Studio iPhone")).firstMatch
            XCTAssertTrue(request.waitForExistence(timeout: 5)); request.tap()
            let approve = app.buttons["approval.approve"], reject = app.buttons["approval.reject"]
            let hint = app.staticTexts["approval.decision-hint"]
            XCTAssertTrue(approve.waitForExistence(timeout: 5))
            XCTAssertLessThanOrEqual(hint.frame.maxY, approve.frame.minY)
            XCTAssertFalse(approve.frame.intersects(reject.frame))
            capture(app, "Approval actions do not overlap · \(language)")
            for button in [approve, reject] {
                button.tap()
                let alert = app.alerts.firstMatch
                XCTAssertTrue(alert.waitForExistence(timeout: 3))
                let confirmed = alert.staticTexts.matching(NSPredicate(format: "label CONTAINS %@ AND label CONTAINS %@", "Studio iPhone", "aaaaaaaa…aaaaaaaa"))
                XCTAssertTrue(confirmed.firstMatch.exists)
                capture(app, "Centered decision confirmation · \(language)")
                alert.buttons[["en": "Cancel", "zh-Hans": "取消", "de": "Abbrechen", "ar": "إلغاء"][language]!].tap()
                XCTAssertTrue(approve.isEnabled)
            }
            app.terminate()
        }
    }

    func testSignOutUsesCenteredConfirmation() {
        let app = open()
        tap("account.sign-out", in: app)
        XCTAssertTrue(app.alerts["Sign out of this account?"].waitForExistence(timeout: 3))
        capture(app, "Centered sign-out confirmation")
        app.alerts.buttons["Cancel"].tap()
        XCTAssertTrue(app.buttons["account.sign-out"].exists)
        app.terminate()
    }

    func testAccountReminderBadges() {
        for (language, dark) in [("en", false), ("zh-Hans", true), ("de", false), ("ar", true)] {
            let app = XCUIApplication()
            app.launchArguments = ["--ui-testing", "--ui-account-reminders", "-AppleLanguages", "(\(language))"] + (dark ? ["--ui-dark"] : [])
            app.launch()
            let accountTab = app.buttons[["en": "Account", "zh-Hans": "账户", "de": "Konto", "ar": "الحساب"][language]!]
            XCTAssertTrue(accountTab.waitForExistence(timeout: 8)); accountTab.tap()
            tap("account.switch", in: app)
            let other = app.buttons["accounts.040g2082040g2082040g"]
            XCTAssertTrue(other.waitForExistence(timeout: 5))
            XCTAssertTrue(other.label.contains("122") || (other.value as? String)?.contains("122") == true)
            XCTAssertTrue(other.isEnabled)
            let current = app.descendants(matching: .any).matching(identifier: "accounts.040g2081040g2081040g").firstMatch
            XCTAssertFalse(current.label.contains("122"))
            capture(app, "Account reminder badges · \(language)")
            app.terminate()
        }
    }

    private func checkAccountNames(language: String, locale: String, tab: String, personal: String, dark: Bool) {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "-AppleLanguages", "(\(language))", "-AppleLocale", locale] + (dark ? ["--ui-dark"] : [])
        app.launch()
        XCTAssertTrue(app.buttons[tab].waitForExistence(timeout: 8)); app.buttons[tab].tap()
        tap("account.switch", in: app)
        let current = app.descendants(matching: .any).matching(identifier: "accounts.040g2081040g2081040g").firstMatch
        let other = app.buttons["accounts.040g2082040g2082040g"]
        let unnamed = app.buttons["accounts.040g2083040g2083040g"]
        XCTAssertTrue(current.waitForExistence(timeout: 5))
        XCTAssertTrue(current.label.contains("Studio")); XCTAssertTrue(current.label.contains("040g2081040g2081040g"))
        XCTAssertTrue(other.label.contains(personal)); XCTAssertTrue(other.label.contains("040g2082040g2082040g"))
        XCTAssertTrue(unnamed.label.contains("040g2083040g2083040g"))
        XCTAssertFalse(app.buttons["accounts.040g2081040g2081040g"].exists); XCTAssertTrue(other.isEnabled)
        capture(app, "Named account switcher · \(language)")
    }

    func testMemberDeviceCanCancelRecoveryWithoutEditingPolicy() {
        let app = open(["--ui-member-security"])
        tap("account.security", in: app)
        XCTAssertFalse(app.buttons["On-chain recovery"].exists)
        XCTAssertFalse(app.buttons["recovery.cancel"].exists)
        tap("security.recovery", in: app)
        XCTAssertTrue(app.navigationBars["Account recovery"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.collectionViews.buttons["Account security"].exists)
        let cancel = app.buttons["recovery.cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 5)); XCTAssertTrue(cancel.isEnabled)
        XCTAssertTrue(app.staticTexts["Waiting period ends"].exists)
        capture(app, "Pending recovery and cancellation belong to account recovery")
        tap("recovery.policy", in: app)
        let toggle = app.switches["Allow delayed login takeover"]
        XCTAssertTrue(toggle.waitForExistence(timeout: 5)); XCTAssertFalse(toggle.isEnabled)
        XCTAssertTrue(app.buttons["recovery.cancel"].waitForNonExistence(timeout: 5))
        capture(app, "Member recovery policy remains read-only")
    }

    func testExpiredRecoveryOffersANewRequestInsteadOfCompletingTheExpiredOne() {
        let app = open(["--ui-recovery-expired"])
        tap("account.security", in: app)
        tap("security.recovery", in: app)
        XCTAssertTrue(app.buttons["recovery.request"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["recovery.request"].isEnabled)
        XCTAssertFalse(app.buttons["recovery.complete"].exists)
        XCTAssertFalse(app.buttons["recovery.cancel"].exists)
        XCTAssertTrue(app.staticTexts["Expired"].exists)
        capture(app, "Expired recovery can be requested again")
        // The page redraws each second; the question stays beside its button.
        tap("recovery.request", in: app)
        XCTAssertTrue(app.buttons["Request recovery"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Request recovery"].waitForNonExistence(timeout: 2.5))
        app.answer(nil, beside: app.buttons["recovery.request"].frame)
        XCTAssertTrue(app.buttons["Request recovery"].waitForNonExistence(timeout: 5))
    }

    func testGlobalNotificationSettingsAreReadableBeforeLogin() {
        let app = XCUIApplication()
        app.launchArguments = ["-AppleLanguages", "(en)", "-AppleLocale", "en_US"]
        app.launch()
        XCTAssertTrue(app.buttons["login.start"].waitForExistence(timeout: 10))
        XCTAssertFalse(app.buttons["reminders.open"].exists, "Nothing can wait for an account that is not here")
        tap("access.notifications", in: app)
        XCTAssertTrue(app.switches["notifications.enabled"].waitForExistence(timeout: 10))
        capture(app, "Global notification settings before login")
    }

    func testAccountMenuHasNoDemoOrSafetySupportAndKeepsAccountManagement() {
        let app = open()
        XCTAssertFalse(app.buttons["Try the local demo"].exists)
        XCTAssertFalse(app.buttons["Safety and support"].exists)
        tap("account.security", in: app)
        tap("account.local-data", in: app)
        XCTAssertTrue(app.buttons["account.remove-local"].waitForExistence(timeout: 5))
        // An unknown local inventory cannot authorize removing data.
        XCTAssertFalse(app.buttons["account.remove-local"].isEnabled)
        capture(app, "Independent local removal requires a known inventory")
    }

    func testPublicProfileKeepsDraftWhenLeavingAndLabelsRemainVisible() {
        let app = open()
        tap("account.profile", in: app)
        let name = app.textFields["profile.name"]
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        for _ in 0..<8 where !name.isHittable { app.swipeUp() }
        name.tap(); name.typeText(" Draft")
        XCTAssertTrue(app.staticTexts["Name"].exists)
        XCUIDevice.shared.press(.home)
        app.returnToForeground(showing: app.textFields.matching(identifier: "profile.name"))
        XCTAssertTrue((name.value as? String ?? "").contains("Draft"))
        app.buttons["Back"].firstMatch.tap()
        tap("Keep draft and leave", in: app)
        tap("account.profile", in: app)
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        XCTAssertTrue((name.value as? String ?? "").contains("Draft"))
        capture(app, "Public profile keeps the unsaved draft")
    }

    func testNotificationDraftSurvivesReturningToTheForeground() {
        let app = open()
        tap("Notifications", in: app)
        let enabled = app.switches["notifications.enabled"]
        XCTAssertTrue(enabled.waitForExistence(timeout: 5))
        let original = enabled.value as? String ?? ""
        XCTAssertEqual(original, "1")
        app.tapSwitch("notifications.enabled")
        let changed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value != %@", original), object: enabled)
        XCTAssertEqual(XCTWaiter.wait(for: [changed], timeout: 5), .completed)
        XCUIDevice.shared.press(.home)
        app.returnToForeground(showing: app.switches.matching(identifier: "notifications.enabled"))
        XCTAssertNotEqual(enabled.value as? String, original)
        capture(app, "Notification draft survives a foreground refresh")
    }

    func testRetryingPublicationPreservesTheUnsubmittedDraftAndItsVersionConflict() {
        let app = open(["--ui-profile-pending"])
        tap("account.profile", in: app)
        let name = app.textFields["profile.name"]
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        XCTAssertEqual(name.value as? String, "Local draft")
        tap("Retry publication", in: app)
        XCTAssertEqual(name.value as? String, "Local draft")
        XCTAssertTrue(app.staticTexts["Saved profile published. Your draft has not been submitted."].exists)
        XCTAssertTrue(app.buttons["Reload saved profile"].exists)
        XCTAssertFalse(app.buttons["profile.publish"].isEnabled)
        tap("Reload saved profile", in: app)
        XCTAssertEqual(name.value as? String, "Local draft")
        XCTAssertTrue(app.buttons["profile.publish"].isEnabled)
        capture(app, "Republishing saved data retains the unsubmitted draft")
    }

    func testAccountIDCopyIsAvailableInProfile() {
        let app = open()
        XCTAssertFalse(app.buttons["account.copy-id"].exists)
        XCTAssertFalse(app.staticTexts["040g2081040g2081040g"].exists)
        XCTAssertFalse(app.textFields["profile.name"].exists)
        XCTAssertTrue(app.buttons["account.profile"].exists)
        capture(app, "Account header links to the profile without an ID copy action")
        tap("account.profile", in: app)
        XCTAssertTrue(app.textFields["profile.name"].waitForExistence(timeout: 5))
        assertCopies("profile.copy-id", in: app)
        XCTAssertTrue(app.textFields["profile.name"].exists)
    }

    func testMemberDeviceCanCopyLoginIdentitiesWithoutManagingThem() {
        let app = open(["--ui-member-security"])
        tap("account.security", in: app)
        tap("security.logins", in: app)
        for principal in ["rrkah-fqaaa-aaaaa-aaaaq-cai", "ryjl3-tyaaa-aaaaa-aaaba-cai"] {
            let copy = app.buttons["security.copy-login.\(principal)"]
            XCTAssertTrue(copy.waitForExistence(timeout: 5))
            XCTAssertTrue(copy.isEnabled)
            XCTAssertEqual(copy.value as? String, principal)
            assertCopies("security.copy-login.\(principal)", in: app)
        }
        let removals = app.buttons.matching(identifier: "Review removing this login")
        XCTAssertEqual(removals.count, 2)
        for removal in removals.allElementsBoundByIndex { XCTAssertFalse(removal.isEnabled) }
        XCTAssertFalse(app.buttons["Bind another Internet Identity"].isEnabled)
        capture(app, "Login IDs can be copied while account management stays read-only")
    }

    func testAutoFillSettingsExplainPickingAtLogin() {
        let app = open()
        tap("System integrations", in: app)
        tap("system.autofill", in: app)
        XCTAssertTrue(app.staticTexts["Choose a login when an app or website asks for a password."].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["Select login items"].exists)
        XCTAssertTrue(app.buttons["Update AutoFill"].exists)
    }

    func testSystemExportBiometryChoiceSurvivesReturningToTheForeground() {
        let app = open()
        tap("System integrations", in: app)
        tap("system.autofill", in: app)
        let biometry = app.switches["Biometrics only for exported copies"]
        for _ in 0..<8 where !biometry.isHittable { app.swipeUp() }
        XCTAssertTrue(biometry.isHittable)
        biometry.coordinate(withNormalizedOffset: CGVector(dx: 0.92, dy: 0.5)).tap()
        XCTAssertEqual(biometry.value as? String, "1")
        XCUIDevice.shared.press(.home)
        app.returnToForeground(showing: app.switches.matching(identifier: "Biometrics only for exported copies"))
        let relaxed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "0"), object: biometry)
        relaxed.isInverted = true
        XCTAssertEqual(XCTWaiter.wait(for: [relaxed], timeout: 2), .completed)
        capture(app, "Biometrics-only export choice survives a foreground policy refresh")
    }

    func testMessagingOwnsBlockingAndReportHistory() {
        let app = open()
        app.buttons["Messages"].tap()
        tap("messages.settings", in: app)
        tap("messages.blocked", in: app)
        XCTAssertTrue(app.staticTexts["No blocked accounts"].waitForExistence(timeout: 5))
        app.navigationBars.buttons.element(boundBy: 0).tap()
        tap("messages.reports", in: app)
        XCTAssertTrue(app.staticTexts["No reports"].waitForExistence(timeout: 5))
        capture(app, "Report history remains accessible in message settings")
    }

    func testAgentGrantSelectsOneFolderAndReviewsItsDuration() {
        let app = open(["--ui-agent-grants"])
        tap("account.advanced", in: app); tap("Agents", in: app); tap("Studio assistant", in: app)
        let review = app.buttons["agent.permission.review"]
        XCTAssertFalse(review.isEnabled)
        tap("agent.permission.picker", in: app)
        let option = app.buttons["Files · Read"]; XCTAssertTrue(option.waitForExistence(timeout: 4)); option.tap()
        let target = app.textFields["agent.permission.target"]
        XCTAssertTrue(target.exists); XCTAssertFalse(app.buttons["agent.permission.add"].isEnabled)
        tap("agent.permission.folder", in: app)
        tap("files.folder.fixture-projects", in: app)
        tap("files.folder.fixture-folder", in: app)
        tap("files.folder.choose", in: app)
        XCTAssertEqual(target.value as? String, "fixture-folder")
        tap("agent.permission.add", in: app); tap("agent.permission.review", in: app)
        let summary = app.staticTexts["approval.summary"]
        XCTAssertTrue(summary.waitForExistence(timeout: 5))
        XCTAssertTrue(summary.label.contains("fixture-folder")); XCTAssertTrue(summary.label.contains("7 days"))
        XCTAssertTrue(summary.label.contains("did:agent:studio.test"))
        capture(app, "Folder-scoped agent grant with its lifetime")
    }

    func testStorageBreakdownReopensDuringSlowReadAndRetriesAfterFailure() {
        let app = open(["--ui-storage-breakdown-retry"])
        tap("account.plan", in: app)
        let items = app.descendants(matching: .any)
        let toggle = items["plan.storage-breakdown.toggle"].firstMatch
        for _ in 0..<5 where !toggle.isHittable { app.swipeUp() }
        XCTAssertTrue(toggle.isHittable)
        toggle.tap()
        let loading = items["plan.storage-breakdown.loading"].firstMatch
        capture(app, "Plan breakdown loading")
        XCTAssertTrue(loading.waitForExistence(timeout: 3), app.debugDescription)
        toggle.tap()
        XCTAssertTrue(loading.waitForNonExistence(timeout: 2))
        toggle.tap()
        let error = items["plan.storage-breakdown.error"].firstMatch
        XCTAssertTrue(error.waitForExistence(timeout: 5), app.debugDescription)
        let retry = items["plan.storage-breakdown.retry"].firstMatch
        for _ in 0..<2 where !retry.isHittable { app.swipeUp() }
        capture(app, "Plan breakdown retry")
        XCTAssertTrue(retry.isHittable, app.debugDescription)
        retry.tap()
        XCTAssertTrue(items["plan.storage-breakdown.row.links"].firstMatch.waitForExistence(timeout: 5))
        XCTAssertFalse(error.exists)
    }

    func testUsageShowsConsumptionSeparatelyFromLimits() {
        let app = open()
        tap("account.plan", in: app)
        XCTAssertTrue(app.staticTexts["Storage limit"].waitForExistence(timeout: 5))
        // The row's merged element covers this label, so it is never hittable.
        for _ in 0..<5 where !app.staticTexts["Used"].exists { app.swipeUp() }
        let used = app.descendants(matching: .any)["plan.storage-highlight.used"].firstMatch
        XCTAssertTrue(used.exists)
        XCTAssertTrue(used.label.contains("11 MiB"), used.label)
        XCTAssertTrue(app.descendants(matching: .any)["plan.storage-highlight.available"].firstMatch.exists)
        XCTAssertTrue(app.staticTexts["Used"].exists)
        XCTAssertTrue(app.staticTexts["Reserved for uploads"].exists)
        XCTAssertTrue(app.staticTexts["Remaining"].firstMatch.exists)
        XCTAssertFalse(app.descendants(matching: .any)["plan.storage-breakdown.row.links"].firstMatch.exists)
        let toggle = app.descendants(matching: .any)["plan.storage-breakdown.toggle"].firstMatch
        for _ in 0..<5 where !toggle.isHittable { app.swipeUp() }
        XCTAssertTrue(toggle.isHittable)
        toggle.tap()
        let linksRow = app.descendants(matching: .any)["plan.storage-breakdown.row.links"].firstMatch
        let emailRow = app.descendants(matching: .any)["plan.storage-breakdown.row.email"].firstMatch
        XCTAssertTrue(linksRow.waitForExistence(timeout: 5))
        // The ledger fixture is newer than the cached usage shown on entry.
        XCTAssertTrue(used.label.contains("5.1 MiB"), used.label)
        XCTAssertTrue(app.descendants(matching: .any)["plan.storage-highlight.available"].firstMatch.label.contains("250.9 MiB"))
        for _ in 0..<3 where !emailRow.isHittable { app.swipeUp() }
        XCTAssertTrue(emailRow.exists)
        capture(app, "Current usage with highlighted room and storage breakdown")
    }
}
