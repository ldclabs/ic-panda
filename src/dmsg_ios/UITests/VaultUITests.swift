import XCTest

@MainActor
final class VaultUITests: XCTestCase {
    func testSnapshotStartsFromTheItemAndOnlyListsItsLinksAndPopulatedFields() {
        let app = launch(["--ui-vault-detail", "--ui-files-links"])
        app.buttons["vault.item.fixture-api"].tap()
        app.buttons["vault.detail.more"].tap()
        app.buttons["vault.share.links"].tap()
        XCTAssertTrue(app.buttons["file.link.item.fixture-snapshot"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["file.link.item.fixture-other-snapshot"].exists)
        XCTAssertFalse(app.buttons["file.link.item.fixture-link-active"].exists)
        capture(app, "Links for the selected vault item")
        app.navigationBars.buttons.firstMatch.tap()
        app.buttons["vault.detail.more"].tap()
        app.buttons["vault.share"].tap()
        let credential = app.switches["secret.snapshot.field.credential"]
        XCTAssertTrue(credential.waitForExistence(timeout: 5))
        XCTAssertFalse(app.descendants(matching: .any).matching(identifier: "secret.snapshot.field.username").firstMatch.exists)
        XCTAssertFalse(app.descendants(matching: .any).matching(identifier: "secret.snapshot.field.expires").firstMatch.exists)
        let review = app.buttons["secret.snapshot.prepare"]
        XCTAssertTrue(review.isEnabled)
        for field in [credential, app.switches["secret.snapshot.field.url"], app.switches["secret.snapshot.field.region"]] {
            for _ in 0..<3 where !field.isHittable || field.frame.midY >= review.frame.minY {
                app.swipeUp(velocity: .slow)
            }
            XCTAssertEqual(field.value as? String, "1")
            field.tap()
            XCTAssertEqual(field.value as? String, "0")
        }
        XCTAssertFalse(review.isEnabled)
        credential.tap()
        XCTAssertTrue(review.isEnabled)
        capture(app, "Selected fields for snapshot sharing")
    }

    func testBackupAndRestoreIsReachableFromVaultTools() {
        let app = launch()
        app.buttons["vault.tools"].tap()
        let tools = app.buttons["Vault backup and restore"]
        XCTAssertTrue(tools.waitForExistence(timeout: 5))
        tools.tap()
        XCTAssertTrue(app.buttons["Export encrypted backup"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["Import from backup"].isHittable)
        capture(app, "Vault backup and restore")
        app.navigationBars.buttons.firstMatch.tap()
        XCTAssertTrue(app.buttons["vault.tools"].waitForExistence(timeout: 5))
    }

    func testUnchangedEditorSwipeDoesNotReopenAfterBackground() {
        let app = launch()
        app.buttons["vault.add"].tap()
        let title = app.textFields.matching(identifier: "vault.edit.title")
            .matching(NSPredicate(format: "enabled == true")).firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        let start = app.navigationBars["New secret"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1))
        start.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)))
        XCTAssertTrue(title.waitForNonExistence(timeout: 5))
        XCUIDevice.shared.press(.home); app.activate()
        let add = app.buttons["vault.add"]
        let available = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: add)
        XCTAssertEqual(XCTWaiter.wait(for: [available], timeout: 5), .completed)
        XCTAssertFalse(title.exists)
    }

    func testRestoredItemCanBeEditedFromTrashSheet() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        app.buttons["vault.detail.more"].tap(); app.buttons["vault.detail.trash"].tap()
        app.sheets.buttons["Move to Trash"].tap()
        XCTAssertTrue(app.buttons["vault.tools"].waitForExistence(timeout: 5))
        app.buttons["vault.tools"].tap(); app.buttons["Trash"].tap()
        let item = app.buttons.matching(NSPredicate(format: "label BEGINSWITH %@", "GitHub,")).firstMatch
        XCTAssertTrue(item.waitForExistence(timeout: 5)); item.tap()
        app.buttons["Restore"].tap()
        let edit = app.buttons["vault.edit.open"]
        XCTAssertTrue(edit.waitForExistence(timeout: 5)); edit.tap()
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        if title.exists {
            title.tap(); title.typeText(" restored")
            app.buttons["vault.edit.save"].tap()
            let saved = app.staticTexts["vault.detail.title"]
            XCTAssertTrue(saved.waitForExistence(timeout: 5))
            XCTAssertEqual(saved.label, "GitHub restored")
            capture(app, "Restored vault item edited from Trash")
        }
    }

    func testNewDraftSurvivesSwitchingToAnotherApp() {
        let app = launch()
        app.buttons["vault.add"].tap()
        // Resume briefly includes disabled privacy snapshots in iOS 27's AX tree.
        let title = app.textFields.matching(identifier: "vault.edit.title")
            .matching(NSPredicate(format: "enabled == true")).firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText("New draft kept")
        XCUIDevice.shared.press(.home)
        app.activate()
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        XCTAssertEqual(title.value as? String, "New draft kept")
        capture(app, "New vault draft after app switch")
        app.navigationBars.buttons["Cancel"].tap(); app.sheets.buttons["Discard"].tap()
        XCTAssertTrue(title.waitForNonExistence(timeout: 5))
        let add = app.buttons["vault.add"]
        let available = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: add)
        XCTAssertEqual(XCTWaiter.wait(for: [available], timeout: 5), .completed)
        add.tap()
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        XCTAssertTrue(["", "Title"].contains(title.value as? String ?? "unexpected value"))
        XCTAssertFalse(app.buttons["vault.edit.save"].isEnabled)
    }

    func testExistingDraftSurvivesRepeatedBackgroundAndSavesItsChanges() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap(); app.buttons["vault.edit.open"].tap()
        let editableTitles = app.textFields.matching(identifier: "vault.edit.title")
            .matching(NSPredicate(format: "enabled == true"))
        let title = editableTitles.firstMatch
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText(" edited")
        for _ in 0..<2 {
            XCUIDevice.shared.press(.home); app.returnToForeground(showing: editableTitles)
            XCTAssertEqual(title.value as? String, "GitHub edited")
        }
        app.buttons["vault.edit.save"].tap()
        XCTAssertTrue(app.staticTexts["vault.detail.title"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.staticTexts["vault.detail.title"].label, "GitHub edited")
        capture(app, "Edited vault item saved after app switch")
    }

    func testBarsLeaveWhileTheListScrollsDownAndComeBack() {
        let app = launch()
        let scope = app.buttons["vault.scope.all"], show = app.buttons["bars.show"], add = app.buttons["bars.add"]
        if UIDevice.current.userInterfaceIdiom == .pad {
            let first = app.buttons["vault.item.fixture-github"]
            for _ in 0..<3 where first.isHittable { app.collectionViews.firstMatch.swipeUp() }
            XCTAssertFalse(first.isHittable)
            XCTAssertFalse(show.waitForExistence(timeout: 2))
            capture(app, "Vault keeps its bars on a wide screen")
            // Rows under the tabs make them read as out of reach, so press one where it is drawn.
            let login = app.buttons["vault.scope.login"]
            login.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
            let selected = XCTNSPredicateExpectation(predicate: NSPredicate(format: "isSelected == true"), object: login)
            return XCTAssertEqual(XCTWaiter.wait(for: [selected], timeout: 5), .completed)
        }
        func expectBars(_ shown: Bool, line: UInt = #line) {
            if shown {
                XCTAssertTrue(show.waitForNonExistence(timeout: 5), line: line)
                XCTAssertTrue(scope.waitForExistence(timeout: 5), line: line)
                XCTAssertTrue(app.tabBars.firstMatch.waitForExistence(timeout: 5), line: line)
            } else {
                XCTAssertTrue(show.waitForExistence(timeout: 5), line: line)
                XCTAssertTrue(scope.waitForNonExistence(timeout: 5), line: line)
                XCTAssertFalse(app.navigationBars.firstMatch.isHittable, line: line)
            }
        }
        XCTAssertFalse(show.exists)
        app.swipeUp(); expectBars(false)
        capture(app, "Vault with its bars away")
        app.swipeDown(velocity: .slow); expectBars(true)
        app.swipeUp(); expectBars(false)
        show.tap(); expectBars(true)
        app.swipeUp(); expectBars(false)
        add.tap()
        let cancel = app.navigationBars.buttons["Cancel"]
        XCTAssertTrue(cancel.waitForExistence(timeout: 5)); cancel.tap()
        expectBars(false)
    }

    private func launch(_ extra: [String] = [], language: String = "en") -> XCUIApplication {
        let app = XCUIApplication()
        app.launchArguments = ["--ui-testing", "--ui-vault-rich", "-AppleLanguages", "(\(language))", "-AppleLocale", language] + extra
        app.launch()
        if !app.buttons["vault.scope.all"].waitForExistence(timeout: 2), app.buttons["ToggleSidebar"].exists {
            app.buttons["ToggleSidebar"].tap()
        }
        XCTAssertTrue(app.buttons["vault.scope.all"].waitForExistence(timeout: 10))
        return app
    }

    private func newNote(in app: XCUIApplication) {
        let strip = app.scrollViews["vault.scopes"], note = app.buttons["vault.scope.note"]
        if strip.exists, note.frame.midX > strip.frame.maxX { strip.swipeLeft() }
        else if strip.exists, note.frame.midX < strip.frame.minX { strip.swipeRight() }
        note.tap(); app.buttons["vault.add"].tap()
    }

    private func capture(_ app: XCUIApplication, _ name: String) {
        let loading = app.descendants(matching: .any)["vault.loading"]
        if loading.exists { XCTAssertTrue(loading.waitForNonExistence(timeout: 8)) }
        let shot = XCTAttachment(screenshot: app.screenshot()); shot.name = name; shot.lifetime = .keepAlways; add(shot)
    }

    private func tapReveal(_ app: XCUIApplication, _ field: String) {
        let reveal = app.buttons["vault.reveal.\(field)"]
        XCTAssertTrue(reveal.waitForExistence(timeout: 5))
        for _ in 0..<6 where !reveal.isHittable { app.swipeUp() }
        reveal.tap()
    }

    private func openFieldMenu(_ app: XCUIApplication, _ field: String) {
        let menu = app.descendants(matching: .any).matching(identifier: "vault.field.more.\(field)").firstMatch
        for _ in 0..<6 where !menu.isHittable { app.swipeUp() }
        XCTAssertTrue(menu.isHittable)
        // iOS 18 reports Menu as Button to legacy AX and PopUpButton to modern
        // AX. Tap its observed frame, then verify that the menu actually opened.
        menu.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        XCTAssertTrue(app.buttons["vault.enlarge.\(field)"].waitForExistence(timeout: 5))
    }

    private func addField(_ app: XCUIApplication, kind: String) {
        let done = app.buttons["vault.edit.keyboard-done"]
        if done.exists && done.isHittable { done.tap() }
        let menu = app.descendants(matching: .any).matching(identifier: "vault.edit.add-field").firstMatch
        let form = app.collectionViews["vault.edit.form"]
        let high = form.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.24))
        let low = form.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.70))
        for _ in 0..<12 {
            if menu.exists {
                let middle = menu.frame.midY
                if middle > app.navigationBars.firstMatch.frame.maxY + 8 && middle < form.frame.maxY - 16 { break }
                if middle <= app.navigationBars.firstMatch.frame.maxY + 8 {
                    high.press(forDuration: 0.05, thenDragTo: low); continue
                }
            }
            low.press(forDuration: 0.05, thenDragTo: high)
        }
        XCTAssertTrue(menu.exists)
        menu.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        let option = app.buttons["vault.edit.add-field.\(kind)"]
        XCTAssertTrue(option.waitForExistence(timeout: 5)); option.tap()
    }

    func testSearchAndCategoryPositionsStayStableWhileLoading() {
        let app = launch(["--ui-vault-slow-load"])
        XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 8))
        let search = app.searchFields.firstMatch
        XCTAssertTrue(search.isHittable)
        let all = app.buttons["vault.scope.all"], favorites = app.buttons["vault.scope.favorites"]
        let originalAll = all.frame, originalFavorites = favorites.frame, originalLabel = favorites.label
        favorites.tap()
        XCTAssertTrue(app.descendants(matching: .any)["vault.loading"].waitForExistence(timeout: 1))
        XCTAssertEqual(favorites.label, originalLabel)
        XCTAssertEqual(all.frame.minX, originalAll.minX, accuracy: 0.5)
        XCTAssertEqual(favorites.frame.width, originalFavorites.width, accuracy: 0.5)
        XCTAssertEqual(favorites.frame.minY, originalFavorites.minY, accuracy: 0.5)
        XCTAssertTrue(search.isHittable)
        XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 8))
        XCTAssertEqual(favorites.frame.minX, originalFavorites.minX, accuracy: 0.5)
        all.tap()
        XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 8))
        search.tap(); search.typeText("GitHub")
        XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 8))
        XCTAssertFalse(app.buttons["vault.item.fixture-note"].exists)
        capture(app, "Visible vault search and stable categories")
    }

    func testBrowserSearchInChineseAndArabic() {
        for language in ["zh-Hans", "ar"] {
            let app = launch(language == "ar" ? ["--ui-dark"] : [], language: language)
            XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.searchFields.firstMatch.isHittable)
            capture(app, "Vault search \(language)")
            app.buttons["vault.scope.favorites"].tap()
            XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 5))
            XCTAssertTrue(app.searchFields.firstMatch.isHittable)
            capture(app, "Vault favorites \(language)")
            app.terminate()
        }
    }

    func testFavoritesAndAllTypesAreReachable() {
        let app = launch()
        app.buttons["vault.scope.favorites"].tap()
        let later = app.buttons["vault.item.fixture-rich-5"]
        for _ in 0..<4 where !later.isHittable { app.swipeUp() }
        XCTAssertTrue(later.isHittable)
        app.buttons["vault.scope.note"].tap()
        XCTAssertTrue(app.buttons["vault.item.fixture-note"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["vault.item.fixture-github"].exists)
        capture(app, "Vault notes and complete favorites")
    }

    func testDiscardKeepsDraftUntilExplicitDecision() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        app.buttons["vault.edit.open"].tap()
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText(" draft")
        app.navigationBars.buttons["Cancel"].tap()
        XCTAssertTrue(app.buttons["Discard"].waitForExistence(timeout: 5))
        capture(app, "Unsaved vault draft requires a decision")
        app.buttons["Discard"].tap()
        XCTAssertTrue(app.staticTexts["vault.detail.title"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.staticTexts["vault.detail.title"].label, "GitHub")
    }

    func testOTPStaysCurrentWithoutAskingAndOtherFieldsCopyDirectly() {
        let app = launch()
        let row = app.buttons["vault.item.fixture-rich-0"]
        for _ in 0..<3 where !row.isHittable { app.swipeUp() }
        row.tap()
        let code = app.buttons["vault.copy.otp"]
        for _ in 0..<3 where !code.isHittable { app.swipeUp() }
        let visible = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "1 2 3 4 5 6"), object: code)
        XCTAssertEqual(XCTWaiter.wait(for: [visible], timeout: 5), .completed)
        XCTAssertFalse(app.buttons["vault.reveal.otp"].exists)
        app.buttons["vault.copy.otp"].tap()
        let copy = app.buttons["vault.copy.username"]
        if !copy.isHittable { app.swipeDown() }
        copy.tap()
        // The fixture's code lasts two seconds, and a new one replaces it.
        sleep(3)
        if !code.isHittable { app.swipeUp() }
        XCTAssertEqual(code.value as? String, "1 2 3 4 5 6")
        capture(app, "OTP stays current and copies without asking")
    }

    func testCopyingASensitiveFieldTakesOneTapAndConfirmsNothing() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        let copy = app.buttons["vault.copy.password"]
        XCTAssertTrue(copy.waitForExistence(timeout: 5)); copy.tap()
        XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons["vault.field.more.password"].value as? String, "Copied")
        capture(app, "Sensitive copy takes one tap")
        XCTAssertEqual(copy.value as? String, "Hidden value")
        XCTAssertFalse(app.alerts.firstMatch.exists)
        XCTAssertFalse(app.sheets.firstMatch.exists)
    }

    func testListRowCopiesThePasswordInOneTap() {
        let app = launch()
        let row = app.buttons["vault.item.fixture-github"]
        XCTAssertTrue(row.waitForExistence(timeout: 5)); row.swipeLeft()
        let copy = app.buttons["Copy password"].firstMatch
        XCTAssertTrue(copy.waitForExistence(timeout: 5)); copy.tap()
        XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
        capture(app, "A list row copies its password in one tap")
    }

    func testFieldMenuRevealsAndHidesWithoutAnotherConfirmation() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        XCTAssertTrue(app.buttons["vault.reveal.password"].waitForExistence(timeout: 5))
        capture(app, "A hidden password has its own reveal button")
        app.buttons["vault.reveal.password"].tap()
        let value = app.buttons["vault.copy.password"]
        let shown = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "fixture-secret"), object: value)
        XCTAssertEqual(XCTWaiter.wait(for: [shown], timeout: 5), .completed)
        XCTAssertFalse(app.alerts.firstMatch.exists)
        XCTAssertFalse(app.sheets.firstMatch.exists)
        app.buttons["vault.reveal.password"].tap()
        XCTAssertEqual(value.value as? String, "Hidden value")
    }

    func testLargeTypeReadsCopiesAndClearsWhenBackgrounded() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        openFieldMenu(app, "password"); app.buttons["vault.enlarge.password"].tap()
        let value = app.staticTexts["vault.large.value"]
        XCTAssertTrue(value.waitForExistence(timeout: 5))
        XCTAssertEqual(value.label, "fixture-secret")
        capture(app, "Large type password")
        app.buttons["vault.large.copy"].tap()
        let notice = app.staticTexts.matching(identifier: "workspace.notice").firstMatch
        XCTAssertTrue(notice.waitForExistence(timeout: 5))
        XCTAssertLessThanOrEqual(notice.frame.maxY, app.buttons["vault.large.copy"].frame.minY)
        capture(app, "Large type copy feedback")
        app.buttons["vault.large.done"].tap()
        XCTAssertEqual(app.buttons["vault.copy.password"].value as? String, "Hidden value")
        openFieldMenu(app, "password"); app.buttons["vault.enlarge.password"].tap()
        XCTAssertTrue(value.waitForExistence(timeout: 5))
        XCUIDevice.shared.press(.home)
        app.returnToForeground(showing: app.staticTexts.matching(identifier: "vault.detail.title"))
        // The accessibility tree can trail the screen for a moment after coming back.
        XCTAssertTrue(value.waitForNonExistence(timeout: 2))
        XCTAssertEqual(app.buttons.matching(identifier: "vault.copy.password").firstMatch.value as? String, "Hidden value")
    }

    func testLargeTypeReadFailureCanRetryAndCancelWhileLoading() {
        let app = launch(["--ui-vault-field-slow", "--ui-vault-field-failure"])
        app.buttons["vault.item.fixture-github"].tap()
        openFieldMenu(app, "password"); app.buttons["vault.enlarge.password"].tap()
        XCTAssertTrue(app.activityIndicators["vault.large.loading"].waitForExistence(timeout: 3))
        XCTAssertFalse(app.buttons["vault.large.copy"].isEnabled)
        let retry = app.buttons["vault.large.retry"]
        XCTAssertTrue(retry.waitForExistence(timeout: 5)); capture(app, "Large type read failure")
        retry.tap()
        XCTAssertTrue(app.staticTexts["vault.large.value"].waitForExistence(timeout: 5))
        app.buttons["vault.large.done"].tap()
        openFieldMenu(app, "password"); app.buttons["vault.enlarge.password"].tap()
        XCTAssertTrue(app.activityIndicators["vault.large.loading"].waitForExistence(timeout: 3))
        app.buttons["vault.large.done"].tap()
        XCTAssertFalse(app.staticTexts["vault.large.value"].waitForExistence(timeout: 3))
        XCTAssertEqual(app.buttons["vault.copy.password"].value as? String, "Hidden value")
    }

    func testFavoriteAndWebsiteActionsStayAvailableInTheirMenus() {
        let app = launch(["--ui-vault-detail"])
        app.buttons["vault.item.fixture-api"].tap()
        app.buttons["vault.detail.more"].tap()
        let favorite = app.buttons["vault.detail.favorite"]
        XCTAssertTrue(favorite.waitForExistence(timeout: 5)); favorite.tap()
        app.buttons["vault.detail.more"].tap()
        XCTAssertEqual(favorite.label, "Remove favorite")
        favorite.tap()
        let url = app.buttons["vault.copy.url"]
        for _ in 0..<6 where !url.isHittable { app.swipeUp() }
        url.tap()
        XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(url.value as? String, "https://api.example.org/developer/integrations/production?region=ap-southeast-1")
        openFieldMenu(app, "url")
        XCTAssertTrue(app.buttons["vault.open.url"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.buttons["vault.reference.url"].exists)
    }

    func testDetailAndLargeTypeAcrossLanguagesAndTextSizes() {
        for (language, dark, large) in [("zh-Hans", false, false), ("zh-Hans", true, false), ("de", false, true), ("ar", true, false)] {
            var arguments = ["--ui-vault-detail"]
            if dark { arguments.append("--ui-dark") }
            if large { arguments += ["-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"] }
            let app = launch(arguments, language: language)
            let row = app.buttons["vault.item.fixture-api"]
            XCTAssertTrue(row.waitForExistence(timeout: 5)); row.tap()
            let credential = app.buttons["vault.copy.credential"]
            for _ in 0..<5 where !credential.isHittable { app.swipeUp() }
            XCTAssertTrue(credential.isHittable)
            XCTAssertFalse(app.buttons["vault.copy.username"].exists)
            XCTAssertFalse(app.staticTexts["Empty section"].exists)
            capture(app, "Compact detail \(language) dark=\(dark) large=\(large)")
            openFieldMenu(app, "credential")
            Thread.sleep(forTimeInterval: 0.5)
            capture(app, "Field menu \(language)")
            app.buttons["vault.enlarge.credential"].tap()
            let value = app.staticTexts["vault.large.value"]
            XCTAssertTrue(value.waitForExistence(timeout: 5))
            XCTAssertTrue(value.label.contains("Second-line_0O1Il"))
            capture(app, "Large type long key \(language) dark=\(dark) large=\(large)")
            let copy = app.buttons["vault.large.copy"]
            for _ in 0..<12 where value.frame.maxY > copy.frame.minY {
                app.scrollViews["vault.large.scroll"].swipeUp()
            }
            XCTAssertLessThanOrEqual(value.frame.maxY, copy.frame.minY)
            capture(app, "End of large type value \(language)")
            app.buttons["vault.large.done"].tap()
            let region = app.buttons["vault.copy.region"]
            for _ in 0..<6 where !region.isHittable { app.swipeUp() }
            XCTAssertTrue(region.isHittable); region.tap()
            XCTAssertTrue(app.staticTexts.matching(identifier: "workspace.notice").firstMatch.waitForExistence(timeout: 5))
            capture(app, "Last field above the tab bar \(language)")
            app.terminate()
        }
    }

    func testHistoricalOTPExpiresWithoutAnotherFieldOperation() {
        // Leave enough time to observe the value after the system menu closes.
        let app = launch(["--ui-vault-long-code"])
        let row = app.buttons["vault.item.fixture-rich-0"]
        for _ in 0..<3 where !row.isHittable { app.swipeUp() }
        row.tap()
        XCTAssertTrue(app.buttons["vault.detail.more"].waitForExistence(timeout: 5))
        app.buttons["vault.detail.more"].tap(); app.buttons["Version history"].tap()
        let version = app.buttons["vault.version.1"]
        XCTAssertTrue(version.waitForExistence(timeout: 5)); version.tap()
        tapReveal(app, "otp")
        let code = app.buttons["vault.copy.otp"]
        let shown = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "1 2 3 4 5 6"), object: code)
        XCTAssertEqual(XCTWaiter.wait(for: [shown], timeout: 3), .completed)
        let expired = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "Hidden value"), object: code)
        XCTAssertEqual(XCTWaiter.wait(for: [expired], timeout: 8), .completed)
        capture(app, "Historical code disappears when it expires")
        openFieldMenu(app, "otp"); app.buttons["vault.enlarge.otp"].tap()
        let large = app.staticTexts["vault.large.value"]
        XCTAssertTrue(large.waitForExistence(timeout: 5))
        XCTAssertTrue(large.waitForNonExistence(timeout: 8))
        XCTAssertTrue(app.staticTexts["Expired"].firstMatch.exists)
    }

    func testDeletionLeavesNoEditableDetail() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        let more = app.buttons["vault.detail.more"]
        XCTAssertTrue(more.waitForExistence(timeout: 5))
        let menu = more.frame
        more.tap()
        let trash = app.buttons["vault.detail.trash"]
        XCTAssertTrue(trash.waitForExistence(timeout: 5)); trash.tap()
        app.answer("Move to Trash", beside: menu)
        XCTAssertTrue(app.buttons["vault.scope.all"].waitForExistence(timeout: 5))
        XCTAssertFalse(app.buttons["vault.item.fixture-github"].exists)
    }

    func testChineseDarkEditorAndGroupedDetail() {
        let app = launch(["--ui-dark"], language: "zh-Hans")
        let row = app.buttons["vault.item.fixture-github"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        capture(app, "Chinese dark vault browser")
        row.tap()
        XCTAssertTrue(app.buttons["vault.edit.open"].waitForExistence(timeout: 5))
        capture(app, "Chinese dark vault detail")
        app.buttons["vault.edit.open"].tap()
        XCTAssertTrue(app.textFields["vault.edit.title"].waitForExistence(timeout: 5))
        capture(app, "Chinese dark vault editor")
    }

    func testStatusFeedbackDoesNotMoveRows() {
        let app = launch()
        let row = app.buttons["vault.item.fixture-github"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        let before = row.frame.minY
        let feedback = app.descendants(matching: .any).matching(identifier: "workspace.feedback").firstMatch
        XCTAssertTrue(feedback.waitForNonExistence(timeout: 8))
        XCTAssertEqual(row.frame.minY, before, accuracy: 0.5)
        capture(app, "Status feedback keeps the list position")
    }

    func testSaveFailureRetainsDraftForRetry() {
        let app = launch(["--ui-vault-save-failure"])
        app.buttons["vault.item.fixture-github"].tap(); app.buttons["vault.edit.open"].tap()
        let title = app.textFields["vault.edit.title"]
        title.tap(); title.typeText(" changed")
        app.buttons["vault.edit.save"].tap()
        let failure = app.descendants(matching: .any).matching(identifier: "vault.edit.failure").firstMatch
        XCTAssertTrue(failure.waitForExistence(timeout: 5))
        XCTAssertTrue((title.value as? String)?.contains("changed") == true)
        app.buttons["vault.edit.save"].tap()
        XCTAssertTrue(app.staticTexts["vault.detail.title"].waitForExistence(timeout: 5))
        XCTAssertTrue(app.staticTexts["vault.detail.title"].label.contains("changed"))
    }

    func testCopyFeedbackHasOneVisibleHost() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        let copy = app.buttons["vault.copy.username"]
        XCTAssertTrue(copy.waitForExistence(timeout: 5)); copy.tap()
        let notice = app.staticTexts.matching(identifier: "workspace.notice")
        XCTAssertTrue(notice.firstMatch.waitForExistence(timeout: 5))
        XCTAssertEqual(notice.count, 1)
        capture(app, "One copy confirmation in the active column")
    }

    func testKeyboardCanCreateAndSaveAnItem() {
        let app = launch()
        app.typeKey("n", modifierFlags: .command)
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        title.tap(); title.typeText("Keyboard item\n")
        let username = app.textFields["vault.edit.field.username"], password = app.secureTextFields["vault.edit.field.password"]
        XCTAssertTrue(username.exists); username.typeText("demo-user\n")
        XCTAssertFalse(app.textFields["vault.edit.name.username"].exists)
        XCTAssertTrue(password.exists); password.typeText("test-password\n")
        let row = app.buttons["vault.item.fixture-created"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        // Decline the optional iOS Passwords prompt when AutoFill is enabled on this device.
        let later = app.buttons.matching(NSPredicate(format: "label IN %@", ["Not Now", "Later", "以后", "稍后"])).firstMatch
        if later.waitForExistence(timeout: 3) { later.tap(); XCTAssertTrue(later.waitForNonExistence(timeout: 5)) }
        XCTAssertTrue(row.label.contains("demo-user"))
        let ready = XCTNSPredicateExpectation(predicate: NSPredicate(format: "hittable == true"), object: row)
        XCTAssertEqual(XCTWaiter.wait(for: [ready], timeout: 5), .completed)
        row.tap()
        XCTAssertTrue(app.buttons["vault.copy.password"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons["vault.copy.username"].value as? String, "demo-user")
        capture(app, "Keyboard saves a login and reopens the saved credentials")
    }

    func testGeneratedPasswordCanBeSavedFromTheQuickLoginForm() {
        let app = launch()
        app.buttons["vault.add"].tap()
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText("Generated login")
        app.buttons["vault.edit.keyboard-done"].tap()
        let generate = app.buttons["Generate password"]
        for _ in 0..<4 where !generate.isHittable { app.swipeUp() }
        generate.tap()
        let value = app.staticTexts["vault.generator.value"]
        XCTAssertTrue(value.waitForExistence(timeout: 4)); XCTAssertEqual(value.label.count, 20)
        app.buttons["Use password"].tap()
        app.buttons["vault.edit.save"].tap()
        let row = app.buttons["vault.item.fixture-created"]
        XCTAssertTrue(row.waitForExistence(timeout: 5)); row.tap()
        XCTAssertTrue(app.buttons["vault.copy.password"].waitForExistence(timeout: 5))
    }

    func testCustomFieldStartsWithNameAndKeepsItsValueOutOfTheNoteList() {
        let app = launch()
        newNote(in: app)
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText("dmsg names")
        addField(app, kind: "text")
        let name = app.textFields.matching(NSPredicate(format: "identifier BEGINSWITH %@", "vault.edit.name.field_")).firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        XCTAssertFalse(app.staticTexts["Field name is required."].exists)
        // The new row must focus its name, and Next must move to its value.
        app.typeText("Project\n")
        XCTAssertEqual(name.value as? String, "Project")
        let id = String(name.identifier.dropFirst("vault.edit.name.".count))
        app.typeText("Apollo")
        let value = app.descendants(matching: .any).matching(identifier: "vault.edit.field.\(id)").firstMatch
        XCTAssertEqual(value.value as? String, "Apollo")
        capture(app, "New field names precede values")
        app.buttons["vault.edit.keyboard-done"].tap()
        app.buttons["vault.edit.reorder"].tap()
        XCTAssertFalse(value.exists)
        capture(app, "Compact fields for reordering")
        app.buttons["vault.edit.reorder"].tap()
        XCTAssertEqual(value.value as? String, "Apollo")
        app.buttons["vault.edit.save"].tap()
        let row = app.buttons["vault.item.fixture-created"]
        XCTAssertTrue(row.waitForExistence(timeout: 5))
        XCTAssertTrue(row.label.contains("Note")); XCTAssertFalse(row.label.contains("Apollo"))
        capture(app, "Note list shows its type without field contents")
        row.tap()
        XCTAssertTrue(app.buttons["vault.copy.\(id)"].waitForExistence(timeout: 5))
        XCTAssertEqual(app.buttons["vault.copy.\(id)"].value as? String, "Apollo")
    }

    func testUnnamedFieldReportsItsNameAfterEditingAndPreservesTheValue() {
        let app = launch(language: "zh-Hans")
        newNote(in: app)
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText("字段草稿")
        addField(app, kind: "text")
        let name = app.textFields.matching(NSPredicate(format: "identifier BEGINSWITH %@", "vault.edit.name.field_")).firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        let id = String(name.identifier.dropFirst("vault.edit.name.".count))
        let error = app.staticTexts["vault.edit.name-error.\(id)"]
        XCTAssertFalse(error.exists)
        app.typeText("\n")
        let value = app.descendants(matching: .any).matching(identifier: "vault.edit.field.\(id)").firstMatch
        app.typeText("name")
        XCTAssertTrue(error.waitForExistence(timeout: 5))
        XCTAssertEqual(value.value as? String, "name")
        app.buttons["vault.edit.save"].tap()
        XCTAssertTrue(name.exists)
        capture(app, "Missing field name stays beside its input")
        name.tap(); name.typeText("项目名称")
        XCTAssertFalse(error.exists)
        app.buttons["vault.edit.save"].tap()
        XCTAssertTrue(app.buttons["vault.item.fixture-created"].waitForExistence(timeout: 5))
    }

    func testEverySaveAttemptReturnsToTheFirstInvalidField() {
        let app = launch()
        newNote(in: app)
        let title = app.textFields["vault.edit.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5)); title.tap(); title.typeText("Retry")
        addField(app, kind: "text")
        let name = app.textFields.matching(NSPredicate(format: "identifier BEGINSWITH %@", "vault.edit.name.field_")).firstMatch
        XCTAssertTrue(name.waitForExistence(timeout: 5))
        let id = String(name.identifier.dropFirst("vault.edit.name.".count))
        // Named fields below the unnamed one push it offscreen at the end of the form.
        for label in ["B", "C", "D"] { addField(app, kind: "text"); app.typeText("\(label)\n") }
        let error = app.staticTexts["vault.edit.name-error.\(id)"]
        let form = app.collectionViews["vault.edit.form"]
        for _ in 0..<2 {
            let done = app.buttons["vault.edit.keyboard-done"]
            if done.exists && done.isHittable { done.tap() }
            for _ in 0..<6 { form.swipeUp() }
            XCTAssertFalse(error.isHittable)
            app.buttons["vault.edit.save"].tap()
            wait(for: [expectation(for: NSPredicate(format: "isHittable == true"), evaluatedWith: error)], timeout: 5)
        }
        capture(app, "A repeated save returns to the missing field name")
    }

    func testCustomFieldEditorSupportsLanguagesAndLargeText() {
        for (language, extra) in [("zh-Hans", ["--ui-dark"]), ("de", []),
                                  ("ar", ["--ui-dark", "-UIPreferredContentSizeCategoryName", "UICTContentSizeCategoryAccessibilityXXXL"])] {
            let app = launch(extra, language: language)
            newNote(in: app)
            addField(app, kind: "concealed")
            let name = app.textFields.matching(NSPredicate(format: "identifier BEGINSWITH %@", "vault.edit.name.field_")).firstMatch
            XCTAssertTrue(name.waitForExistence(timeout: 5))
            app.typeText("Project token\n")
            let id = String(name.identifier.dropFirst("vault.edit.name.".count))
            let value = app.secureTextFields["vault.edit.field.\(id)"]
            XCTAssertTrue(value.waitForExistence(timeout: 5))
            app.typeText("sample-draft")
            XCTAssertFalse(app.staticTexts["vault.edit.name-error.\(id)"].exists)
            capture(app, "Named hidden field with keyboard \(language)")
            app.buttons["vault.edit.keyboard-done"].tap()
            capture(app, "Named hidden field layout \(language)")
            app.terminate()
        }
    }

    func testVaultControlsHaveAccessibleTargetsAndDescriptions() throws {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap()
        // The detail enters the accessibility tree during the push transition.
        for id in ["vault.edit.open", "vault.copy.password", "vault.reveal.password", "vault.field.more.password"] {
            let element = app.descendants(matching: .any).matching(identifier: id).firstMatch
            wait(for: [expectation(for: NSPredicate(format: "hittable == true"), evaluatedWith: element)], timeout: 5)
            // Frames come back with floating-point noise such as 43.99999999999994.
            XCTAssertGreaterThanOrEqual(element.frame.width, 44 - 0.001, id)
            if id != "vault.edit.open" { XCTAssertGreaterThanOrEqual(element.frame.height, 44 - 0.001, id) }
        }
        try app.performAccessibilityAudit(for: [.hitRegion, .trait, .sufficientElementDescription])

        // UIKit reports the toolbar item's visible frame. Exercise both edges of the touch target.
        let edit = app.buttons["vault.edit.open"]
        for offset in [-21.5, 21.5] {
            let center = edit.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5))
            center.withOffset(CGVector(dx: 0, dy: offset)).tap()
            guard app.textFields["vault.edit.title"].waitForExistence(timeout: 5) else {
                XCTFail("Edit must open at vertical offset \(offset)"); return
            }
            app.buttons["Cancel"].firstMatch.tap()
            XCTAssertTrue(edit.waitForExistence(timeout: 5))
        }
    }

    func testIncomingRevisionRefreshesTheOpenDetail() {
        let app = launch(["--ui-vault-refresh"])
        app.buttons["vault.item.fixture-github"].tap()
        let title = app.staticTexts["vault.detail.title"]
        XCTAssertTrue(title.waitForExistence(timeout: 5))
        let updated = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", "GitHub updated"), object: title)
        XCTAssertEqual(XCTWaiter.wait(for: [updated], timeout: 12), .completed)
        XCTAssertEqual(app.buttons["vault.copy.password"].value as? String, "Hidden value")
    }

    /// Reveals the password, then opens it in large type over the revealed row.
    private func revealAndEnlargePassword(_ app: XCUIApplication) -> (row: XCUIElement, large: XCUIElement) {
        app.buttons["vault.item.fixture-github"].tap()
        tapReveal(app, "password")
        let row = app.buttons["vault.copy.password"]
        let shown = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value == %@", "fixture-secret"), object: row)
        XCTAssertEqual(XCTWaiter.wait(for: [shown], timeout: 5), .completed)
        openFieldMenu(app, "password"); app.buttons["vault.enlarge.password"].tap()
        let large = app.staticTexts["vault.large.value"]
        XCTAssertTrue(large.waitForExistence(timeout: 5))
        return (row, large)
    }

    func testSyncWithoutANewRevisionKeepsValuesAndLargeType() {
        let app = launch(["--ui-vault-sync-state"])
        let (row, large) = revealAndEnlargePassword(app)
        // Past the sync the fixture lands five seconds after this second read.
        sleep(7)
        XCTAssertTrue(large.exists)
        app.buttons["vault.large.done"].tap()
        XCTAssertTrue(large.waitForNonExistence(timeout: 5))
        // The detail did reload, and the value it had revealed stayed.
        let state = app.staticTexts["vault.detail.state"]
        let waiting = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label ENDSWITH %@", "Waiting to sync"), object: state)
        XCTAssertEqual(XCTWaiter.wait(for: [waiting], timeout: 5), .completed)
        XCTAssertEqual(row.value as? String, "fixture-secret")
    }

    func testIncomingRevisionClosesLargeTypeAndHidesValues() {
        let app = launch(["--ui-vault-new-revision"])
        let (row, large) = revealAndEnlargePassword(app)
        XCTAssertTrue(large.waitForNonExistence(timeout: 12))
        XCTAssertEqual(row.value as? String, "Hidden value")
        XCTAssertEqual(app.staticTexts["vault.detail.title"].label, "GitHub updated")
    }

    func testIncomingRevisionDoesNotReplaceAnOpenDraft() {
        let app = launch(["--ui-vault-refresh"])
        app.buttons["vault.item.fixture-github"].tap(); app.buttons["vault.edit.open"].tap()
        let title = app.textFields["vault.edit.title"]
        title.tap(); title.typeText(" local draft")
        // The incoming revision arrives while this modal owns the UI. It must
        // not replace the input; after discarding, verify the new head exists.
        let overwritten = XCTNSPredicateExpectation(predicate: NSPredicate(format: "value CONTAINS %@", "updated"), object: title)
        overwritten.isInverted = true
        XCTAssertEqual(XCTWaiter.wait(for: [overwritten], timeout: 10), .completed)
        XCTAssertEqual(title.value as? String, "GitHub local draft")
        app.navigationBars.buttons["Cancel"].tap(); app.sheets.buttons["Discard"].tap()
        let latest = app.staticTexts["vault.detail.title"]
        let refreshed = XCTNSPredicateExpectation(predicate: NSPredicate(format: "label == %@", "GitHub updated"), object: latest)
        XCTAssertEqual(XCTWaiter.wait(for: [refreshed], timeout: 5), .completed)
    }

    func testSwipeDismissRequiresADraftDecision() {
        let app = launch()
        app.buttons["vault.item.fixture-github"].tap(); app.buttons["vault.edit.open"].tap()
        let title = app.textFields["vault.edit.title"]
        title.tap(); title.typeText(" draft")
        let start = app.navigationBars["Edit secret"].coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.1))
        start.press(forDuration: 0.1, thenDragTo: app.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.9)))
        let discard = app.sheets.buttons["Discard"]
        XCTAssertTrue(discard.waitForExistence(timeout: 5)); discard.tap()
        XCTAssertTrue(app.staticTexts["vault.detail.title"].waitForExistence(timeout: 5))
    }

    func testCancellingDateSelectionKeepsTheOptionalFieldEmpty() {
        let app = launch()
        app.buttons["vault.add"].tap()
        app.buttons["vault.edit.type"].tap(); app.buttons["API credential"].tap()
        let calendar = app.buttons["vault.edit.calendar.expires"]
        let form = app.collectionViews["vault.edit.form"]
        for _ in 0..<5 where !calendar.isHittable { form.swipeUp() }
        calendar.tap(); app.navigationBars["Date"].buttons["Cancel"].tap()
        let title = app.textFields["vault.edit.title"]
        for _ in 0..<5 where !title.isHittable { form.swipeDown() }
        title.tap(); title.typeText("Date draft")
        app.buttons["vault.edit.save"].tap()
        let row = app.buttons["vault.item.fixture-created"]
        XCTAssertTrue(row.waitForExistence(timeout: 5)); row.tap()
        XCTAssertFalse(app.buttons["vault.copy.expires"].exists)
        app.buttons["vault.edit.open"].tap()
        let calendarAgain = app.buttons["vault.edit.calendar.expires"]
        for _ in 0..<5 where !calendarAgain.isHittable { app.swipeUp() }
        XCTAssertTrue(calendarAgain.isHittable)
        capture(app, "Empty optional fields remain available in the editor")
    }

    func testVaultLoadsNextPageAsynchronouslyWhenScrollingToEnd() {
        let app = launch(["--ui-vault-async-load"])
        XCTAssertTrue(app.buttons["vault.item.fixture-github"].waitForExistence(timeout: 5))
        let last = app.buttons["vault.item.fixture-rich-9"]
        let list = app.collectionViews.firstMatch
        for _ in 0..<25 where !last.exists {
            if list.exists { list.swipeUp(velocity: .fast) } else { app.swipeUp(velocity: .fast) }
        }
        XCTAssertTrue(last.waitForExistence(timeout: 5))
        XCTAssertFalse(app.descendants(matching: .any)["vault.more"].exists)
        capture(app, "Vault second page loaded asynchronously")
    }
}
