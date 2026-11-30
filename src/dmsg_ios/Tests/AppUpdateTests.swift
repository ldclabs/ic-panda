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
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680")
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 1)
        XCTAssertEqual(persisted, 1)
        XCTAssertEqual(updates.availableVersion, "1.4.0")
        XCTAssertEqual(updates.prompt?.version, "1.4.0")
        XCTAssertEqual(updates.prompt?.required, false)

        // Dismissing an optional update suppresses future prompts for that same version.
        updates.dismissPrompt { persisted += 1 }
        XCTAssertNil(updates.prompt)
        XCTAssertEqual(persisted, 2)
        XCTAssertEqual(updates.snapshotPreferences().dismissedVersion, "1.4.0")

        // Within the 12-hour throttle window, automatic checks do not hit the network.
        updates.checkAutomaticallyIfDue(nowMs: firstTime + AppUpdateModel.automaticCheckIntervalMs - 1, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680")
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 1)

        // After the throttle window, the same dismissed version does not re-prompt.
        let secondTime = firstTime + AppUpdateModel.automaticCheckIntervalMs
        updates.checkAutomaticallyIfDue(nowMs: secondTime, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.4.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680")
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 2)
        XCTAssertNil(updates.prompt)

        // When a newer version publishes, the prompt appears again.
        let thirdTime = secondTime + AppUpdateModel.automaticCheckIntervalMs
        updates.checkAutomaticallyIfDue(nowMs: thirdTime, currentVersion: "1.3.2", persist: { persisted += 1 }) { _ in
            fetches += 1
            return AppUpdateInfo(status: "available", currentVersion: "1.3.2", latestVersion: "1.5.0", minVersion: nil, storeUrl: "https://apps.apple.com/app/id6827050680")
        }
        await waitIdle(updates)
        XCTAssertEqual(fetches, 3)
        XCTAssertEqual(updates.prompt?.version, "1.5.0")
    }

    func testRequiredUpdateIgnoresDismissedOptionalAndSilentFailureKeepsIdle() async {
        let updates = AppUpdateModel()
        updates.restore(lastCheckAtMs: nil, dismissedVersion: "1.4.0")

        // Automatic network error stays silent.
        updates.checkAutomaticallyIfDue(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
        }
        await waitIdle(updates)
        XCTAssertEqual(updates.state, .idle)
        XCTAssertNil(updates.prompt)

        // Required update prompts even if the same version was previously dismissed as optional.
        updates.checkAutomaticallyIfDue(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            AppUpdateInfo(status: "required", currentVersion: "1.0.0", latestVersion: "1.4.0", minVersion: "1.2.0", storeUrl: "https://evil.example/app")
        }
        await waitIdle(updates)
        XCTAssertTrue(updates.isRequired)
        XCTAssertEqual(updates.prompt?.required, true)
        XCTAssertEqual(updates.storeURL, AppUpdateModel.defaultStoreURL)

        // Manual check failure surfaces `.failed`.
        updates.checkManually(nowMs: 1_700_000_000_000, currentVersion: "1.0.0", persist: {}) { _ in
            throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
        }
        await waitIdle(updates)
        XCTAssertEqual(updates.state, .failed)
    }

    func testLocalPreferencesRoundTripsUpdateFields() throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "dmsg-update-prefs-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        try LocalPreferences(lastUpdateCheckAtMs: 1_700_000_000_000, dismissedUpdateVersion: "1.4.0").write(at: root)
        let loaded = try LocalPreferences.read(at: root)
        XCTAssertEqual(loaded.lastUpdateCheckAtMs, 1_700_000_000_000)
        XCTAssertEqual(loaded.dismissedUpdateVersion, "1.4.0")
    }
}
