import XCTest
@preconcurrency import DMsgCore
@testable import dMsg

@MainActor final class AppUpdateTests: XCTestCase {
    private func waitIdle(_ updates: AppUpdateModel) async {
        for _ in 0..<40 where updates.checking {
            try? await Task.sleep(for: .milliseconds(10))
        }
    }

    func testAutomaticCheckThrottlesAndRespectsDismissedOptionalVersion() async {
        let updates = AppUpdateModel()
        var fetches = 0
        var persisted = 0

        let firstTime: Int64 = 1_700_000_000_000
        updates.checkAutomaticallyIfDue(nowMs: firstTime, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680", latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 1)
        XCTAssertEqual(persisted, 1)
        XCTAssertEqual(updates.update?.version, "1.4.0")
        XCTAssertEqual(updates.prompt?.version, "1.4.0")
        XCTAssertEqual(updates.prompt?.required, false)

        // Dismissing an optional update suppresses future prompts for that same version.
        updates.dismissPrompt { persisted += 1 }
        XCTAssertNil(updates.prompt)
        XCTAssertEqual(persisted, 2)
        XCTAssertEqual(updates.dismissedVersion, "1.4.0")

        // Within the 12-hour throttle window, automatic checks do not hit the network.
        updates.checkAutomaticallyIfDue(nowMs: firstTime + AppUpdateModel.automaticCheckIntervalMs - 1, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680", latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 1)

        // After the throttle window, the same dismissed version does not re-prompt.
        let secondTime = firstTime + AppUpdateModel.automaticCheckIntervalMs
        updates.checkAutomaticallyIfDue(nowMs: secondTime, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680", latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 2)
        XCTAssertNil(updates.prompt)

        // When a newer version publishes, the prompt appears again.
        let thirdTime = secondTime + AppUpdateModel.automaticCheckIntervalMs
        updates.checkAutomaticallyIfDue(nowMs: thirdTime, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.5.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680", latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 3)
        XCTAssertEqual(updates.prompt?.version, "1.5.0")
    }

    func testRequiredUpdateIgnoresDismissedOptionalAndSilentFailureKeepsIdle() async {
        let updates = AppUpdateModel()
        updates.restore(cachedCheck: nil, dismissedVersion: "1.4.0")

        // Automatic network error stays silent.
        updates.checkAutomaticallyIfDue(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
        }
        await waitIdle(updates)
        XCTAssertEqual(updates.state, .idle)
        XCTAssertFalse(updates.checkFailed)
        XCTAssertNil(updates.prompt)

        // Required update prompts even if the same version was previously dismissed as optional.
        updates.checkAutomaticallyIfDue(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            AppUpdateInfo(status: "required", currentVersion: "1.0.0", latestVersion: "1.4.0", minVersion: "1.2.0", storeUrl: "https://evil.example/app", latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(updates.update?.required, true)
        XCTAssertEqual(updates.prompt?.required, true)
        XCTAssertEqual(updates.update?.storeURL, AppUpdateModel.defaultStoreURL)

        // The existing update stays actionable after a failed retry.
        updates.checkManually(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
        }
        await waitIdle(updates)
        XCTAssertTrue(updates.checkFailed)
        XCTAssertEqual(updates.update?.required, true)
    }

    func testMissingManifestDoesNotReportLatestVersion() async {
        let updates = AppUpdateModel()
        updates.checkManually(currentVersion: "1.3.2", persist: {}) { version in
            AppUpdateInfo(status: "up_to_date", currentVersion: version, latestVersion: nil, minVersion: nil, storeUrl: nil, latestVersionCode: nil)
        }
        await waitIdle(updates)
        XCTAssertEqual(updates.state, .idle)
        XCTAssertTrue(updates.checkFailed)
    }

    func testLocalPreferencesRestoreUpdateForInstalledVersion() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "dmsg-update-prefs-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let now: Int64 = 1_700_000_000_000
        let update = AppUpdateModel.Update(version: "1.4.0", required: false, storeURL: AppUpdateModel.defaultStoreURL)
        let cachedCheck = AppUpdateModel.CachedCheck(installedVersion: "1.3.2", checkedAtMs: now, result: .available(update))
        try LocalPreferences(cachedAppUpdate: cachedCheck, dismissedUpdateVersion: "1.4.0").write(at: root)
        let loaded = try LocalPreferences.read(at: root)
        let updates = AppUpdateModel()
        updates.restore(cachedCheck: loaded.cachedAppUpdate, dismissedVersion: loaded.dismissedUpdateVersion, currentVersion: "1.3.2")
        XCTAssertEqual(updates.update, update)
        XCTAssertEqual(updates.dismissedVersion, "1.4.0")
        XCTAssertNil(updates.prompt)
        updates.checkAutomaticallyIfDue(nowMs: now + 1, currentVersion: "1.3.2", persist: {}) { _ in
            XCTFail("A restored check should still be throttled")
            throw MobileError.Failure(code: "UNAVAILABLE")
        }
        await waitIdle(updates)
        updates.restore(cachedCheck: loaded.cachedAppUpdate, dismissedVersion: loaded.dismissedUpdateVersion, currentVersion: "1.4.0")
        XCTAssertNil(updates.update)
        XCTAssertNil(updates.cachedCheck)
    }
}
