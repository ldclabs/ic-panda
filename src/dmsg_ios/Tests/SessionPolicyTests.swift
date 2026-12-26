import UniformTypeIdentifiers
import XCTest
@testable import dMsg

@MainActor
final class SessionPolicyTests: XCTestCase {
    func testLifecycleCoverAndOperationKindStayIndependent() async {
        let model = SessionModel()
        model.lifecycle = .active
        let unlocking = model.beginBusyOperation(.unlocking)
        model.inactive()
        XCTAssertTrue(model.concealed)
        XCTAssertTrue(model.unlocking, "The system authentication dialog makes the app inactive")
        model.lifecycle = .resuming
        XCTAssertTrue(model.concealed, "Scene activation alone must not reveal content")
        model.lifecycle = .active
        XCTAssertFalse(model.concealed)
        let setup = model.beginBusyOperation(.initializingAccount)
        XCTAssertFalse(model.finishBusyOperation(unlocking))
        XCTAssertTrue(model.initializingAccount)
        XCTAssertFalse(model.unlocking)
        XCTAssertFalse(model.synchronizing)
        model.protectedDataUnavailable()
        XCTAssertEqual(model.lifecycle, .protectedDataUnavailable)
        XCTAssertTrue(model.concealed)
        XCTAssertFalse(model.busy)
        XCTAssertFalse(model.finishBusyOperation(setup))
    }

    func testForegroundAfterSystemPromptUsesValidatedSessionWithoutARead() {
        var validations = 0
        XCTAssertTrue(ForegroundResumePolicy.canReuseSession(from: .inactive, backgrounded: false, protectedDataAvailable: true) {
            validations += 1; return true
        })
        XCTAssertEqual(validations, 1)
        XCTAssertFalse(ForegroundResumePolicy.canReuseSession(from: .inactive, backgrounded: false, protectedDataAvailable: true) { false },
            "A locked or transitioning core handle must not reveal cached content")
    }

    func testBackgroundAndProtectedDataNeverUseTheTransientResumePath() {
        for phase in [SessionLifecycle.background, .protectedDataUnavailable, .resuming, .active] {
            XCTAssertFalse(ForegroundResumePolicy.canReuseSession(from: phase, backgrounded: false, protectedDataAvailable: true) {
                XCTFail("Not a transient interruption"); return true
            })
        }
        XCTAssertFalse(ForegroundResumePolicy.canReuseSession(from: .inactive, backgrounded: true, protectedDataAvailable: true) {
            XCTFail("Inactive on the way back from background still needs the barrier"); return true
        })
        XCTAssertFalse(ForegroundResumePolicy.canReuseSession(from: .inactive, backgrounded: false, protectedDataAvailable: false) {
            XCTFail("Protected data is unavailable"); return true
        })
    }

    func testAutomaticUnlockWaitsForALockedReadySession() {
        var policy = AutomaticUnlockPolicy()
        XCTAssertFalse(policy.consume(locked: false, fastUnlock: true, busy: false))
        XCTAssertFalse(policy.consume(locked: true, fastUnlock: false, busy: false))
        XCTAssertFalse(policy.consume(locked: true, fastUnlock: true, busy: true))
        XCTAssertTrue(policy.consume(locked: true, fastUnlock: true, busy: false))
    }

    func testAutomaticUnlockDoesNotRetryCancelledAuthenticationUntilAnotherVisit() {
        var policy = AutomaticUnlockPolicy()
        XCTAssertTrue(policy.consume(locked: true, fastUnlock: true, busy: false))
        // A cancelled prompt leaves the same eligible session. Its inactive /
        // active transition must not present another prompt.
        XCTAssertFalse(policy.consume(locked: true, fastUnlock: true, busy: false))
        policy.rearm()
        XCTAssertTrue(policy.consume(locked: true, fastUnlock: true, busy: false))
        XCTAssertFalse(policy.consume(locked: true, fastUnlock: true, busy: false))
    }

    func testExplicitAuthenticationOrLockSuppressesAutomaticUnlockForThisVisit() {
        var policy = AutomaticUnlockPolicy()
        policy.suppress()
        XCTAssertFalse(policy.consume(locked: true, fastUnlock: true, busy: false))
        policy.rearm()
        XCTAssertTrue(policy.consume(locked: true, fastUnlock: true, busy: false))
    }

    func testBackgroundConcealsWithoutDestroyingAnotherAppsClipboard() async {
        let model = SessionModel()
        model.clipboard.copy("test-secret")
        UIPasteboard.general.string = "another app"
        model.background()
        XCTAssertTrue(model.concealed)
        await model.lock()
        XCTAssertEqual(UIPasteboard.general.string, "another app")
        XCTAssertTrue(model.vault.isEmpty)
        XCTAssertTrue(model.channels.isEmpty)
    }

    func testExplicitLockInvalidatesPriorUIRequests() async {
        let model = SessionModel()
        let original = model.epoch
        model.attachmentDrafts["channel"] = [LibraryFile(id: "file", name: "private.txt", mime: "text/plain", size: 12,
            current: "version-1", sha256: "", status: "local", versions: 1)]
        model.queuingChannels.insert("channel")
        await model.lock()
        XCTAssertGreaterThan(model.epoch, original)
        XCTAssertFalse(model.unlocked)
        XCTAssertTrue(model.attachmentDrafts.isEmpty)
        XCTAssertTrue(model.queuingChannels.isEmpty)
    }

    func testExactDecimalDisplayDoesNotRoundAmounts() throws {
        let value = try JSONDecoder().decode(DisplayValue.self, from: Data("123456789012345678901234567890".utf8))
        XCTAssertEqual(value.text, "123456789012345678901234567890")
    }

    func testInboxDecodesCoreWireNamesWithoutDisplayingSignedEnvelope() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let json = #"{"order_id":"order","sender":"sender","state":"visible","text":"hello","created_at":123,"read":false,"archived":false,"signed":"wire-envelope","abort_reason":null}"#
        let letter = try decoder.decode(InboxLetter.self, from: Data(json.utf8))
        XCTAssertEqual(letter.id, "order")
        XCTAssertEqual(letter.createdAt, 123)
        XCTAssertEqual(letter.text, "hello")
        XCTAssertFalse(letter.read)
    }

    func testStagingPreservesInterruptedImports() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        let folder = paths.staging.appending(path: "040g2081040g2081040g").appending(path: "dmsg-import-" + UUID().uuidString)
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        let pending = folder.appending(path: "pending.txt")
        try Data("pending".utf8).write(to: pending)
        _ = try PrivateFiles(base: base)
        XCTAssertTrue(FileManager.default.fileExists(atPath: pending.path))
        XCTAssertThrowsError(try paths.finishImport(base.appending(path: "outside.txt")))
        try paths.finishImport(pending)
        XCTAssertFalse(FileManager.default.fileExists(atPath: pending.path))
    }

    func testCapturedPhotoBecomesADatedJPEGAndLeavesNoCopyBehind() throws {
        let date = Date(timeIntervalSince1970: 1_793_000_000)
        let image = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).image { $0.fill(CGRect(x: 0, y: 0, width: 4, height: 4)) }
        let capture = try PhotoImport.capturedPhoto(image, at: date)
        XCTAssertEqual(capture.file.pathExtension, "jpg")
        XCTAssertTrue(capture.file.lastPathComponent.hasPrefix("IMG_"))
        XCTAssertEqual(try Data(contentsOf: capture.file).prefix(2), Data([0xFF, 0xD8]))
        capture.finish()
        XCTAssertFalse(FileManager.default.fileExists(atPath: capture.directory.path))
    }

    func testCapturedMovieIsMovedOutOfTheCameraTemporaryFile() throws {
        let source = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString + ".MOV")
        try Data("movie".utf8).write(to: source)
        defer { try? FileManager.default.removeItem(at: source) }
        let capture = try PhotoImport.capturedMovie(source, at: Date(timeIntervalSince1970: 1_793_000_000))
        defer { capture.finish() }
        XCTAssertFalse(FileManager.default.fileExists(atPath: source.path))
        XCTAssertEqual(capture.file.pathExtension, "mov")
        XCTAssertTrue(capture.file.lastPathComponent.hasPrefix("VID_"))
        XCTAssertEqual(try Data(contentsOf: capture.file), Data("movie".utf8))
    }

    func testFailedCaptureLeavesNoDirectory() throws {
        let missing = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString + ".MOV")
        PhotoImport.removeAbandoned()
        XCTAssertThrowsError(try PhotoImport.capturedMovie(missing, at: .now))
        let left = try FileManager.default.contentsOfDirectory(atPath: FileManager.default.temporaryDirectory.path)
        XCTAssertFalse(left.contains { $0.hasPrefix("dmsg-photo-") })
    }

    func testStartingAgainRemovesCopiesAnInterruptedRunLeftBehind() throws {
        let image = UIGraphicsImageRenderer(size: CGSize(width: 4, height: 4)).image { $0.fill(CGRect(x: 0, y: 0, width: 4, height: 4)) }
        let abandoned = try PhotoImport.capturedPhoto(image, at: .now)
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        _ = try PrivateFiles(base: base)
        XCTAssertFalse(FileManager.default.fileExists(atPath: abandoned.directory.path))
    }

    func testNearbyConsentDefaultsOffInOldPreferencesAndPersistsPerWorkspace() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        try Data(#"{"immediateBackgroundLock":false}"#.utf8).write(to: paths.root.appending(path: "privacy-preferences.json"))
        var prefs = try LocalPreferences.read(at: paths.root)
        XCTAssertNil(prefs.nearbyDiscoveryAccounts)
        prefs.nearbyDiscoveryAccounts = ["first"]
        try prefs.write(at: paths.root)
        XCTAssertEqual(try LocalPreferences.read(at: paths.root).nearbyDiscoveryAccounts, ["first"])
    }

    func testBackupReceiptMigrationKeepsTheOnlyCopyWhenStorageFails() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let account = UUID().uuidString, key = "vault-backup-receipt-" + account
        defer {
            try? FileManager.default.removeItem(at: base)
            UserDefaults.standard.removeObject(forKey: key)
        }
        let files = try PrivateFiles(base: base)
        let blocked = base.appending(path: "state")
        try Data().write(to: blocked)
        UserDefaults.standard.set("old", forKey: key)
        XCTAssertEqual(files.vaultBackupReceipt(account: account), "old")
        XCTAssertThrowsError(try files.setVaultBackupReceipt("new", account: account))
        XCTAssertEqual(UserDefaults.standard.string(forKey: key), "old")
        try FileManager.default.removeItem(at: blocked)
        XCTAssertEqual(files.vaultBackupReceipt(account: account), "old")
        XCTAssertNil(UserDefaults.standard.string(forKey: key))
        try files.setVaultBackupReceipt("new", account: account)
        XCTAssertEqual(files.vaultBackupReceipt(account: account), "new")
        try files.setVaultBackupReceipt(nil, account: account)
        XCTAssertNil(files.vaultBackupReceipt(account: account))
    }

    func testInlineAvatarsFromEarlierReleasesSurviveAQuietWrite() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        // Earlier releases stored the avatar bytes ("AQID" is 01 02 03) in this file.
        try Data(#"{"immediateBackgroundLock":false,"accountIdentities":{"first":{"name":"First","avatar":"AQID"}}}"#.utf8)
            .write(to: paths.root.appending(path: "privacy-preferences.json"))
        var prefs = try LocalPreferences.read(at: paths.root)
        XCTAssertEqual(prefs.accountIdentities?["first"]?.avatar, Data([1, 2, 3]))
        prefs.lastTab = "files"
        try prefs.write(at: paths.root, syncAvatars: false)
        let reopened = try LocalPreferences.read(at: paths.root)
        XCTAssertEqual(reopened.accountIdentities?["first"]?.avatar, Data([1, 2, 3]))
        XCTAssertEqual(reopened.accountIdentities?["first"]?.name, "First")
        XCTAssertEqual(reopened.lastTab, "files")
    }

    func testAQueuedOlderSnapshotCannotReplaceANewerWrite() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        for _ in 0..<20 {
            LocalPreferences(immediateBackgroundLock: false).writeInBackground(at: paths.root)
            try LocalPreferences(immediateBackgroundLock: true).write(at: paths.root)
            XCTAssertTrue(try LocalPreferences.read(at: paths.root).immediateBackgroundLock)
        }
    }

    func testFailedBackgroundSettingsWriteReportsTheError() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        try Data().write(to: root)
        let failed = expectation(description: "The settings write reports a storage failure")
        LocalPreferences(immediateBackgroundLock: true).writeInBackground(at: root) { error in
            XCTAssertTrue(error is CocoaError)
            failed.fulfill()
        }
        await fulfillment(of: [failed], timeout: 2)
    }

    func testReadWaitsForQueuedBackgroundWrite() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        for step in 0..<20 {
            LocalPreferences(lastTab: "tab-\(step)").writeInBackground(at: paths.root)
            XCTAssertEqual(try LocalPreferences.read(at: paths.root).lastTab, "tab-\(step)")
        }
    }

    func testImmediateBackgroundLockPreferenceSurvivesRestart() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        try LocalPreferences(immediateBackgroundLock: true).write(at: paths.root)
        XCTAssertTrue(try LocalPreferences.read(at: paths.root).immediateBackgroundLock)
        XCTAssertNil(try LocalPreferences.read(at: paths.root).manualSyncAccounts)
    }

    func testAccountsThatTurnAutomaticSyncOffStayOffAfterRestart() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        try LocalPreferences(manualSyncAccounts: ["040g2081040g2081040g"], syncIntroduced: ["040g2081040g2081040g"]).write(at: paths.root)
        let read = try LocalPreferences.read(at: paths.root)
        XCTAssertEqual(read.manualSyncAccounts, ["040g2081040g2081040g"])
        XCTAssertEqual(read.syncIntroduced, ["040g2081040g2081040g"])
    }

    func testNotificationSetupDismissalSurvivesRestartAndOlderFilesDecode() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base)
        try Data(#"{"immediateBackgroundLock":false,"automaticSyncAccounts":[]}"#.utf8).write(to: paths.root.appending(path: "privacy-preferences.json"))
        XCTAssertNil(try LocalPreferences.read(at: paths.root).notificationSetupDismissed)
        // The opt-in of older files gives way to automatic sync for every account.
        XCTAssertNil(try LocalPreferences.read(at: paths.root).manualSyncAccounts)
        try LocalPreferences(notificationSetupDismissed: ["040g2081040g2081040g"]).write(at: paths.root)
        XCTAssertEqual(try LocalPreferences.read(at: paths.root).notificationSetupDismissed, ["040g2081040g2081040g"])
    }

    func testBackgroundInvalidatesRequestsWithoutResettingNavigationOrDrafts() async {
        let model = SessionModel()
        model.drafts["channel"] = "unsent text"
        let view = model.viewGeneration, epoch = model.epoch
        model.background()
        XCTAssertEqual(model.viewGeneration, view)
        XCTAssertGreaterThan(model.epoch, epoch)
        XCTAssertEqual(model.drafts["channel"], "unsent text")
        await model.lock()
        XCTAssertTrue(model.drafts.isEmpty)
        XCTAssertGreaterThan(model.viewGeneration, view)
    }

    func testImmediateBackgroundLockClearsPresentationBeforeReturningAndKeepsCopiedValue() {
        let model = SessionModel()
        model.immediateBackgroundLock = true
        model.drafts["channel"] = "private draft"
        model.clipboard.copy("fixture-copied-value")
        let view = model.viewGeneration
        model.background()
        XCTAssertTrue(model.concealed)
        XCTAssertTrue(model.drafts.isEmpty)
        XCTAssertGreaterThan(model.viewGeneration, view)
        XCTAssertEqual(UIPasteboard.general.string, "fixture-copied-value")
        model.clipboard.clearOwned()
    }

    func testCopiedImageIsLocalExpiringAndClearedWithTheSession() {
        let model = SessionModel()
        let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A])
        model.clipboard.copy(png, type: .png)
        XCTAssertEqual(UIPasteboard.general.data(forPasteboardType: UTType.png.identifier), png)
        model.clipboard.clearOwned()
        XCTAssertNil(UIPasteboard.general.data(forPasteboardType: UTType.png.identifier))
    }

    func testRestartRemovesAnUnfinishedPreviewShareAndPreservesItsOriginalEncoding() throws {
        let data = Data([0xff, 0xfe, 0x41, 0x00])
        let copy = try PrivateFiles.previewShareCopy(data, name: "draft.txt")
        defer { try? FileManager.default.removeItem(at: copy.deletingLastPathComponent()) }
        XCTAssertEqual(try Data(contentsOf: copy), data)
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        _ = try PrivateFiles(base: base)
        XCTAssertFalse(FileManager.default.fileExists(atPath: copy.path))
    }

    func testCancelledBusyOperationCannotClearItsReplacementAfterLock() async {
        let model = SessionModel()
        let old = model.beginBusyOperation(.synchronizing)
        XCTAssertTrue(model.synchronizing)
        model.background()
        XCTAssertTrue(model.finishBusyOperation(old))
        XCTAssertFalse(model.busy)
        XCTAssertFalse(model.synchronizing)
        let locked = model.beginBusyOperation(.synchronizing)
        await model.lock()
        XCTAssertFalse(model.synchronizing)
        let current = model.beginBusyOperation(.synchronizing)
        XCTAssertFalse(model.finishBusyOperation(locked))
        XCTAssertTrue(model.busy)
        XCTAssertTrue(model.synchronizing)
        XCTAssertTrue(model.finishBusyOperation(current))
        XCTAssertFalse(model.busy)
        XCTAssertFalse(model.synchronizing)
    }

    func testPublicProfileAndCloudBackupDecodeCoreWireFields() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        let profile = try decoder.decode(AccountProfile.self,
            from: Data(#"{"name":"  Studio  ","avatar_url":"https://assets.dmsg.net/avatar.png","updated_at":42}"#.utf8))
        XCTAssertEqual(profile.displayName, "Studio")
        XCTAssertEqual(profile.avatarUrl, "https://assets.dmsg.net/avatar.png")
        let backup = try decoder.decode(CloudBackup.self,
            from: Data(#"{"upload_id":"backup","name":"Notes.pdf","size":12,"bytes":64,"needs_root":false,"local":false}"#.utf8))
        XCTAssertEqual(backup.id, "backup")
        XCTAssertEqual(backup.name, "Notes.pdf")
        XCTAssertFalse(backup.local)
    }

    func testLockClearsCloudBackupMetadata() async {
        let model = SessionModel()
        model.loadFixtures()
        XCTAssertFalse(model.cloudBackups.isEmpty)
        await model.lock()
        XCTAssertTrue(model.cloudBackups.isEmpty)
        XCTAssertFalse(model.loadingCloudBackups)
    }
    func testSendingClearsOnlyTheSubmittedDraft() {
        let model = SessionModel()
        model.drafts["one"] = "new draft"
        model.drafts["two"] = "other channel"
        model.clearQueuedDraft(channel: "one", sent: "submitted")
        XCTAssertEqual(model.drafts["one"], "new draft")
        model.clearQueuedDraft(channel: "one", sent: "new draft")
        XCTAssertEqual(model.drafts["one"], "")
        XCTAssertEqual(model.drafts["two"], "other channel")
    }

    func testFileAvailabilityDoesNotConfuseCloudBackupsWithLocalCopies() throws {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        func file(_ status: String, local: Bool) throws -> LibraryFile {
            try decoder.decode(LibraryFile.self, from: Data("{\"id\":\"f\",\"name\":\"test\",\"mime\":\"text/plain\",\"size\":4,\"current\":\"v\",\"sha256\":\"hash\",\"status\":\"\(status)\",\"versions\":1,\"local\":\(local)}".utf8))
        }
        XCTAssertFalse(try file("cloud_only", local: false).canOpen)
        XCTAssertTrue(try file("backed_up", local: true).canOpen)
        XCTAssertTrue(try file("failed", local: true).canOpen, "a failed backup must not hide the local copy")
    }

    func testDocumentImportAllows1000MiBButVaultImportKeepsItsOwnBound() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let files = try PrivateFiles(base: base)
        let source = base.appending(path: "large.bin")
        XCTAssertTrue(FileManager.default.createFile(atPath: source.path, contents: nil))
        let handle = try FileHandle(forWritingTo: source)
        defer { try? handle.close() }
        try handle.truncate(atOffset: 1000 * 1024 * 1024)
        let staged = try files.importDocument(source, account: "040g2081040g2081040g")
        XCTAssertEqual(try staged.resourceValues(forKeys: [.fileSizeKey]).fileSize, 1000 * 1024 * 1024)
        try files.finishImport(staged)
        XCTAssertThrowsError(try files.importDocument(source, account: "040g2081040g2081040g", purpose: "vault"))
        try handle.truncate(atOffset: 1000 * 1024 * 1024 + 1)
        XCTAssertThrowsError(try files.importDocument(source, account: "040g2081040g2081040g"))
    }
    func testStagingStoresDestinationAndStartupRemovesOnlyPreviewCopies() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let files = try PrivateFiles(base: base)
        let account = "040g2081040g2081040g"
        let original = base.appending(path: "original.txt")
        try Data("original".utf8).write(to: original)
        let staged = try files.importDocument(original, account: account, folder: "chosen-folder")
        let saved = try XCTUnwrap(files.pending(account: account).first)
        XCTAssertEqual(saved.folder, "chosen-folder")
        XCTAssertTrue(saved.ready)
        let preview = files.workspace.appending(path: "accounts/" + account + "/open/nonce")
        try FileManager.default.createDirectory(at: preview, withIntermediateDirectories: true)
        try Data("preview".utf8).write(to: preview.appending(path: "copy.txt"))
        _ = try PrivateFiles(base: base)
        XCTAssertFalse(FileManager.default.fileExists(atPath: preview.path))
        XCTAssertTrue(FileManager.default.fileExists(atPath: staged.path))
        XCTAssertEqual(try files.pending(account: account).count, 1)
        try files.finishImport(staged)
        XCTAssertTrue(try files.pending(account: account).isEmpty)
        XCTAssertTrue(FileManager.default.fileExists(atPath: original.path))
    }

    func testRejectedAttachmentsLeaveNoPendingImportAndRegularFilesKeepTheirLimit() throws {
        let base = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: base) }
        let paths = try PrivateFiles(base: base), account = "040g2081040g2081040g"
        let source = base.appending(path: "example.png")
        let folder = base.appending(path: "folder")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: false)
        XCTAssertThrowsError(try paths.importDocument(folder, account: account))
        try Data("plain text".utf8).write(to: source)
        XCTAssertThrowsError(try paths.importDocument(source, account: account, use: .feedbackScreenshot))
        let ordinary = try paths.importDocument(source, account: account)
        try paths.finishImport(ordinary)
        let file = try FileHandle(forWritingTo: source)
        defer { try? file.close() }
        for (use, limit) in [(LibraryImportUse.feedbackScreenshot, 10), (.attachment, 100)] {
            try file.truncate(atOffset: UInt64(limit * 1024 * 1024 + 1))
            XCTAssertThrowsError(try paths.importDocument(source, account: account, use: use)) {
                XCTAssertEqual(($0 as? CocoaError)?.code, .fileReadTooLarge)
                XCTAssertEqual(fileFailure($0), String(localized: "This file exceeds the size limit for this operation."))
            }
        }
        XCTAssertTrue(try paths.pending(account: account).isEmpty)
    }

}

extension SessionPolicyTests {
    func testStagingUsesSeparateWorkspaceAndInstallationPreferences() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        defer { try? FileManager.default.removeItem(at: root) }
        let production = try PrivateFiles(base: root.appending(path: "production"))
        let staged = try PrivateFiles(base: root.appending(path: "staging"), environment: "staging")
        XCTAssertNotEqual(production.workspace, staged.workspace)
        XCTAssertNotEqual(production.installation, staged.installation)
        XCTAssertEqual(staged.workspace.lastPathComponent, "staging")
        XCTAssertThrowsError(try PrivateFiles(base: root, environment: "../production"))
    }
}
