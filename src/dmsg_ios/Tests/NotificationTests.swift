import XCTest
import UIKit
import UserNotifications
@preconcurrency import DMsgCore
@testable import dMsg

final class NotificationTests: XCTestCase {
    func testReminderRowsSayWhatHappensAndWhen() throws {
        let network = try decode(#"{"id":"network","account":"a","target":{"kind":"service","id":"network:1"},"version":"9","sync_seq":"9","open":true,"first_at":1,"updated_at":1,"stage":1}"#, as: ReminderItem.self)
        let registration = try decode(#"{"id":"registration","account":"a","target":{"kind":"service","id":"registration:1"},"version":"1","sync_seq":"1","open":true,"first_at":1,"updated_at":1,"stage":1}"#, as: ReminderItem.self)
        XCTAssertNotEqual(network.title, registration.title)
        XCTAssertNotEqual(network.detail, registration.detail)
        XCTAssertNil(network.deadlineText)
        let plan = try decode(#"{"id":"plan","account":"a","target":{"kind":"plan","id":"\#(String(repeating: "b", count: 64))"},"version":"1","open":true,"first_at":1,"updated_at":1,"deadline":100000000,"stage":1}"#, as: ReminderItem.self)
        XCTAssertNil(plan.detail)
        let recovery = ReminderItem(id: "recovery", account: "a", target: .recovery(String(repeating: "d", count: 64)), version: "1", open: true, unread: nil,
                                    firstAt: 1, updatedAt: 1, deadline: 100_000_000, stage: 1, snoozedUntil: nil)
        XCTAssertNotEqual(recovery.deadlineText, plan.deadlineText, "A recovery takes effect; a membership ends")
        XCTAssertEqual(ReminderTarget.task("conflicts:1").category, .service)
        let email = try decode(#"{"id":"email","account":"a","target":{"kind":"email","id":null},"version":"2","sync_seq":"3","hint_id":"\#(String(repeating: "c", count: 64))","open":true,"unread":2,"first_at":1,"updated_at":1,"stage":0}"#, as: ReminderItem.self)
        XCTAssertEqual(email.hintId, String(repeating: "c", count: 64))
    }

    @MainActor
    func testRepeatedAPNsTokenDoesNotRestartRegistration() {
        let previous = DMsgAppDelegate.token
        defer { DMsgAppDelegate.token = previous }
        DMsgAppDelegate.token = nil
        let changed = expectation(description: "Only new tokens wake registration")
        changed.expectedFulfillmentCount = 2
        let observer = NotificationCenter.default.addObserver(forName: .dmsgPushToken, object: nil, queue: .main) { _ in changed.fulfill() }
        defer { NotificationCenter.default.removeObserver(observer) }
        let delegate = DMsgAppDelegate()
        delegate.application(.shared, didRegisterForRemoteNotificationsWithDeviceToken: Data([1, 2]))
        delegate.application(.shared, didRegisterForRemoteNotificationsWithDeviceToken: Data([1, 2]))
        delegate.application(.shared, didRegisterForRemoteNotificationsWithDeviceToken: Data([3, 4]))
        XCTAssertEqual(DMsgAppDelegate.token, "0304")
        wait(for: [changed], timeout: 1)
    }

    @MainActor
    func testAPNsFailureReportsAnErrorWithoutRequestingAnotherRegistration() {
        let failed = expectation(description: "APNs failure reaches the UI")
        let observer = NotificationCenter.default.addObserver(forName: .dmsgPushRegistrationFailed, object: nil, queue: .main) { _ in failed.fulfill() }
        defer { NotificationCenter.default.removeObserver(observer) }
        DMsgAppDelegate().application(.shared, didFailToRegisterForRemoteNotificationsWithError: URLError(.notConnectedToInternet))
        wait(for: [failed], timeout: 1)
        let previous = DMsgAppDelegate.token
        defer { DMsgAppDelegate.token = previous }
        DMsgAppDelegate.token = nil
        let push = NativePush()
        push.registrationFailed()
        guard case .failed = push.registration else { return XCTFail("A failed APNs request must not remain waiting") }
        XCTAssertFalse(push.working)
    }

    @MainActor
    func testPendingNotificationSyncKeepsTheValidAppleRegistration() {
        let now: UInt64 = 1000
        var subscription = NativePush.Subscription(route: "route", token: "token", expires: now + 2 * 86_400_000, revision: 7, unified: false)
        XCTAssertTrue(subscription.current(token: "token", now: now), "Retry the notification stage without a new App Attest registration")
        subscription.unified = true
        XCTAssertTrue(subscription.current(token: "token", now: now))
        XCTAssertFalse(subscription.current(token: "rotated-token", now: now))
        XCTAssertFalse(subscription.current(token: "token", now: now + 86_400_000))
        subscription.revision = nil
        XCTAssertFalse(subscription.current(token: "token", now: now), "Legacy leases still need a registration revision")
    }

    @MainActor
    func testExplicitRetryReplacesACachedAppleLeaseBeforeNotificationRegistration() async throws {
        let now: UInt64 = 1000
        var subscription = NativePush.Subscription(route: "old-route", token: "token", expires: now + 2 * 86_400_000, revision: 7, unified: true)
        var requests = 0
        let register: () async throws -> NativePush.Registered = {
            requests += 1
            return try self.decode(#"{"route":"new-route","expires_at":604801000,"revision":9}"#, as: NativePush.Registered.self)
        }
        let automatic = try await subscription.renew(token: "token", now: now, retry: false, register: register)
        XCTAssertFalse(automatic)
        XCTAssertEqual(requests, 0, "Foreground refresh must reuse the current lease")

        // The server may already have removed or superseded revision 7 even
        // though this device still considers its cached lease current.
        let retried = try await subscription.renew(token: "token", now: now, retry: true, register: register)
        XCTAssertTrue(retried)
        XCTAssertEqual(requests, 1, "Retry must reach push-register, not only notificationRegisterApple")
        let persisted = try JSONDecoder().decode(NativePush.Subscription.self, from: JSONEncoder().encode(subscription))
        XCTAssertEqual(persisted.route, "new-route")
        XCTAssertEqual(persisted.revision, 9, "The notification service must receive the new Apple revision")
        XCTAssertEqual(persisted.expires, 604801000)
        XCTAssertEqual(persisted.unified, false, "The old notification acknowledgement cannot confirm the new lease")
    }

    @MainActor
    func testFailedExplicitRetryKeepsTheLeaseAndCanRetryAgain() async throws {
        let now: UInt64 = 1000
        var subscription = NativePush.Subscription(route: "route", token: "token", expires: now + 2 * 86_400_000, revision: 7, unified: false)
        let saved = try JSONEncoder().encode(subscription)
        do {
            _ = try await subscription.renew(token: "token", now: now, retry: true) {
                throw MobileError.Failure(code: "NETWORK_UNAVAILABLE")
            }
            XCTFail("A failed request must not report a renewed lease")
        } catch MobileError.Failure(let code) { XCTAssertEqual(code, "NETWORK_UNAVAILABLE") }
        let original = try JSONSerialization.jsonObject(with: saved) as? NSDictionary
        XCTAssertEqual(try JSONSerialization.jsonObject(with: JSONEncoder().encode(subscription)) as? NSDictionary, original)
        let retried = try await subscription.renew(token: "token", now: now, retry: true) {
            NativePush.Registered(route: "route", expiresAt: now + 7 * 86_400_000, revision: 8)
        }
        XCTAssertTrue(retried)
        XCTAssertEqual(subscription.revision, 8)
    }

    @MainActor
    func testTokenRotationAutomaticallyRenewsAppleLease() async throws {
        let now: UInt64 = 1000
        var subscription = NativePush.Subscription(route: "route", token: "old-token", expires: now + 2 * 86_400_000, revision: 7, unified: true)
        let renewed = try await subscription.renew(token: "new-token", now: now, retry: false) {
            NativePush.Registered(route: "route", expiresAt: now + 7 * 86_400_000, revision: 8)
        }
        XCTAssertTrue(renewed)
        XCTAssertEqual(subscription.token, "new-token")
        XCTAssertEqual(subscription.revision, 8)
        XCTAssertEqual(subscription.unified, false)
    }

    private func decode<T: Decodable>(_ json: String, as type: T.Type) throws -> T {
        let decoder = JSONDecoder(); decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(type, from: Data(json.utf8))
    }

    func testAccountRemindersUseIdentityAndIgnoreSystemBadgePreference() {
        let status = ReminderStatus(counts: .init(actionable: 2, unread: 120, unverified: true), accounts: [
            .init(account: "other", enabled: false, counts: .init(actionable: 2, unread: 120, unverified: false)),
            .init(account: "current", enabled: true, counts: .init(actionable: 0, unread: 0, unverified: true))
        ], badge: 0, enabled: false)
        XCTAssertEqual(status.reminderCount(for: "current"), 0)
        XCTAssertEqual(status.actionableCount(for: "current"), 0)
        XCTAssertEqual(status.actionableCount(for: "other"), 2)
        XCTAssertEqual(status.reminderCount(for: "other"), 122)
        XCTAssertEqual(status.reminderCount(for: "missing"), 0)
        XCTAssertTrue(status.hasReminders(for: "current"))
        XCTAssertFalse(status.hasReminders(for: "missing"))
    }

    func testTargetsKeepExactWalletVersionsAndRejectUnknownNavigation() throws {
        let target = ReminderTarget.wallet("aaaaa-aa", "18446744073709551615")
        XCTAssertEqual(try decode(NoticeEncoding.json(target), as: ReminderTarget.self), target)
        XCTAssertEqual(try decode(#"{"kind":"email","id":null}"#, as: ReminderTarget.self), .email(nil))
        let emailHash = String(repeating: "d", count: 64)
        XCTAssertEqual(try decode(NoticeEncoding.json(ReminderTarget.email(emailHash)), as: ReminderTarget.self), .email(emailHash))
        for json in [
            #"{"kind":"url","id":"https://example.com"}"#,
            #"{"kind":"channel","id":"not-a-hash"}"#,
            #"{"kind":"wallet","id":{"wallet":"aaaaa-aa","proposal":"01"}}"#,
            #"{"kind":"task","id":"arbitrary-rpc"}"#
        ] { XCTAssertThrowsError(try decode(json, as: ReminderTarget.self)) }
    }

    @MainActor
    func testDeliverySummaryIdentifiesWhichSettingControlsAlerts() {
        var preferences = NoticePreferences(global: .init(revision: 1, enabled: false, pausedUntil: nil, quietHours: nil, securityException: false, badge: "all"),
            account: .init(revision: 1, enabled: false, categories: [:], agentMail: [:], remoteRevision: 0), accountId: "test", remoteSupported: true)
        func text(_ permission: UNAuthorizationStatus, alerts: UNNotificationSetting = .enabled) -> String {
            NotificationSettingsView.deliverySummary(permission: permission, alerts: alerts, saved: preferences, at: .now)
        }
        XCTAssertEqual(text(.denied), String(localized: "Allow alerts in iOS Settings to receive system notifications."))
        XCTAssertEqual(text(.notDetermined), String(localized: "Allow notifications to receive system alerts."))
        XCTAssertEqual(text(.authorized), String(localized: "Notifications are off on this device."))
        preferences.global.enabled = true
        XCTAssertEqual(text(.authorized), String(localized: "Notifications are off for this account."))
        preferences.account?.enabled = true
        XCTAssertEqual(text(.authorized), String(localized: "System alerts follow your preferences below."))
        XCTAssertEqual(text(.authorized, alerts: .disabled), String(localized: "Allow alerts in iOS Settings to receive system notifications."))
        XCTAssertEqual(text(.provisional, alerts: .disabled), String(localized: "Notifications are delivered quietly."))
    }

    func testSecurityAlertsNeedDeviceAccountAndCategory() {
        let categories = Dictionary(uniqueKeysWithValues: ReminderCategory.allCases.map { ($0.rawValue, NoticeCategoryPreference(enabled: true, sound: false)) })
        var preferences = NoticePreferences(global: .init(revision: 0, enabled: false, pausedUntil: nil, quietHours: nil, securityException: false, badge: "all"),
            account: .init(revision: 0, enabled: false, categories: categories, agentMail: [:], remoteRevision: 0), accountId: "a", remoteSupported: true)
        XCTAssertFalse(preferences.securityAlertsOn)
        preferences.global.enabled = true
        XCTAssertFalse(preferences.securityAlertsOn)
        preferences.account?.enabled = true
        XCTAssertTrue(preferences.securityAlertsOn)
        preferences.account?.categories["security"]?.enabled = false
        XCTAssertFalse(preferences.securityAlertsOn)
    }

    func testPushRoutesAllowOnlyVersionedOpaqueIdentity() {
        let route = String(repeating: "a", count: 128), local = String(repeating: "b", count: 64)
        XCTAssertEqual(NotificationRoute.parse(["version": 1, "route": route]), route)
        XCTAssertEqual(NotificationRoute.parse(["version": 1, "local": local]), "local:" + local)
        XCTAssertNil(NotificationRoute.parse(["version": 2, "route": route]))
        XCTAssertNil(NotificationRoute.parse(["version": 1, "route": "https://example.com"]))
        XCTAssertNil(NotificationRoute.parse(["version": 1, "local": String(repeating: "z", count: 64)]))
    }

    func testQuietHoursCrossMidnightAndDSTUsingTheirSavedZone() throws {
        let parser = ISO8601DateFormatter()
        var preference = NoticeGlobalPreference(revision: 0, enabled: true, pausedUntil: nil,
            quietHours: .init(start: 22 * 60, end: 8 * 60, timezone: "America/Los_Angeles"),
            securityException: false, badge: "all")
        let spring = try XCTUnwrap(parser.date(from: "2026-03-08T09:30:00Z"))
        let springEnd = try XCTUnwrap(parser.date(from: "2026-03-08T15:00:00Z"))
        XCTAssertEqual(NotificationTime.quietUntil(preference, at: spring), UInt64(springEnd.timeIntervalSince1970 * 1000))
        XCTAssertNil(NotificationTime.quietUntil(preference, at: springEnd))
        preference.quietHours?.end = 90
        let fall = try XCTUnwrap(parser.date(from: "2026-11-01T07:30:00Z"))
        let fallEnd = try XCTUnwrap(parser.date(from: "2026-11-01T09:30:00Z"))
        XCTAssertEqual(NotificationTime.quietUntil(preference, at: fall), UInt64(fallEnd.timeIntervalSince1970 * 1000))
        let repeatedHour = try XCTUnwrap(parser.date(from: "2026-11-01T08:45:00Z"))
        XCTAssertEqual(NotificationTime.quietUntil(preference, at: repeatedHour), UInt64(fallEnd.timeIntervalSince1970 * 1000))
        XCTAssertNil(NotificationTime.quietUntil(preference, at: fallEnd))
        preference.quietHours?.end = 150
        let gapEnd = try XCTUnwrap(parser.date(from: "2026-03-08T10:30:00Z"))
        let gap = try XCTUnwrap(parser.date(from: "2026-03-08T10:15:00Z"))
        XCTAssertEqual(NotificationTime.quietUntil(preference, at: gap), UInt64(gapEnd.timeIntervalSince1970 * 1000))
    }

    func testNamedRustSettingsPersistConflictAndRejectForeignAccount() async throws {
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let engine = try await MobileEngine.open(directory: directory.appending(path: "account").path,
            staging: directory.appending(path: "imports").path, platform: CoreBridgeTests.NoHardware())
        var settings = try decode(try await engine.notificationPreferences(selected: nil).json, as: NoticePreferences.self)
        XCTAssertFalse(settings.global.enabled)
        settings.global.enabled = true
        let saved = try await engine.notificationSetGlobal(expected: settings.global.revision, settingsJson: NoticeEncoding.json(settings.global))
        let global = try decode(saved.json, as: NoticeGlobalPreference.self)
        XCTAssertTrue(global.enabled)
        XCTAssertEqual(global.revision, 1)
        do {
            _ = try await engine.notificationSetGlobal(expected: 0, settingsJson: NoticeEncoding.json(settings.global))
            XCTFail("Stale settings overwrote the saved revision")
        } catch MobileError.Failure(let code) { XCTAssertEqual(code, "VERSION_CONFLICT") }
        do {
            _ = try await engine.notificationItems(selected: "080g2081040g2081040g", offset: 0)
            XCTFail("Unbound account exposed reminder state")
        } catch MobileError.Failure { }
        let batch = try decode(try await engine.notificationNext(context: .init(allowed: true, foreground: true, quietUntil: nil, activeTargetJson: nil, withheld: [])).json, as: ReminderBatch.self)
        XCTAssertTrue(batch.plans.isEmpty)
        engine.lockNow()
        do {
            _ = try await engine.notificationStatus()
            XCTFail("Stale UI handle read a replacement session")
        } catch MobileError.Failure(let code) { XCTAssertEqual(code, "LOCKED") }
        try await engine.shutdown()
    }

    @MainActor
    func testUnreadCountsAlignWithCoreNotificationRules() throws {
        func makeChannel(_ id: String, unread: UInt64, muted: Bool = false, status: String = "active") -> ChannelItem {
            ChannelItem(id: id, name: id, unread: unread, draft: "", preview: "", lastAt: 1,
                        muted: muted, status: status, canPublish: true, canInvite: false, pendingSends: 0, readThrough: 0, news: false)
        }
        let channels = [
            makeChannel("active", unread: 2),
            makeChannel("muted", unread: 5, muted: true),
            makeChannel("archived", unread: 3, status: "archived"),
            makeChannel("left", unread: 4, status: "left"),
        ]
        XCTAssertEqual(SessionModel.unreadConversationCount(channels), 2)

        let unverified = try decode(#"{"id":"u","account":"a","target":{"kind":"channel","id":"\#(String(repeating: "a", count: 64))"},"version":"3","open":true,"unread":1,"unverified":true,"first_at":1,"updated_at":1,"stage":0}"#, as: ReminderItem.self)
        XCTAssertTrue(unverified.isUnverified)
    }

    @MainActor
    func testBackgroundPushTapDefersUntilActiveAndRoutesEmail() async throws {
        let previous = DMsgAppDelegate.pendingRoute
        defer { DMsgAppDelegate.pendingRoute = previous }
        DMsgAppDelegate.pendingRoute = nil
        let account = "040g2081040g2081040g"
        let route = String(repeating: "a", count: 128)
        let engine = await StubPushEngine.make { _, _ in
            ObjectSnapshot(generation: 1, json: #"{"account":"\#(account)","target":{"kind":"email","id":null},"ended":false}"#)
        }
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: account,
            deviceId: "fixture-device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: true,
            loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil),
            items: [], engine: engine)
        model.lifecycle = .background

        await model.openPushRoute(route)
        let callsWhileBackground = await engine.callCount()
        XCTAssertEqual(callsWhileBackground, 0, "Must not resolve push routes while engine is paused in background")
        XCTAssertEqual(DMsgAppDelegate.pendingRoute, route)
        XCTAssertNil(model.reminderEntry)

        model.lifecycle = .active
        await model.openPendingPushRoute()
        let callsAfterResume = await engine.callCount()
        XCTAssertEqual(callsAfterResume, 1)
        XCTAssertNil(DMsgAppDelegate.pendingRoute)
        XCTAssertNil(model.reminderEntry)
        XCTAssertEqual(model.selectedTab, .messages)
        XCTAssertEqual(model.route.messagesMode, .email)
        XCTAssertEqual(model.route.emailFolder, .inbox)
        XCTAssertNil(model.route.message)

        // Tapping another mailbox summary alert while already viewing the Inbox triggers a refresh hint.
        let hintsBefore = model.inboxHints
        await model.openPushRoute(route)
        XCTAssertEqual(model.inboxHints, hintsBefore + 1)
        model.route.emailFolder = .archive
        await model.openPushRoute(route)
        XCTAssertEqual(model.route.emailFolder, .inbox)
        XCTAssertEqual(model.inboxHints, hintsBefore + 2)
    }

    @MainActor
    func testPushRouteRetriesTransientLockedAndGenerationChangesAndClassifiesRealErrors() async throws {
        let previous = DMsgAppDelegate.pendingRoute
        defer { DMsgAppDelegate.pendingRoute = previous }
        DMsgAppDelegate.pendingRoute = nil
        let account = "040g2081040g2081040g"
        let emailID = String(repeating: "e", count: 64)
        let route = String(repeating: "b", count: 128)
        let model = SessionModel()

        func snapshot(generation: UInt64, state: String = "unlocked") -> SessionSnapshot {
            SessionSnapshot(generation: generation, sequence: generation, state: state, account: account,
                deviceId: "fixture-device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: true,
                loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil)
        }

        // Transient LOCKED then generation bump (simulating unlock mid-request) still resolves cleanly.
        let gen2 = snapshot(generation: 2)
        let recovering = await StubPushEngine.make { _, attempt in
            switch attempt {
            case 1:
                throw MobileError.Failure(code: "LOCKED")
            case 2:
                await MainActor.run { model.installFixtures(gen2, items: [], engine: model.engine) }
                return ObjectSnapshot(generation: 1, json: #"{"account":"\#(account)","target":{"kind":"email","id":"\#(emailID)"},"ended":false}"#)
            default:
                return ObjectSnapshot(generation: 2, json: #"{"account":"\#(account)","target":{"kind":"email","id":"\#(emailID)"},"ended":false}"#)
            }
        }
        model.installFixtures(snapshot(generation: 1), items: [], engine: recovering)
        model.lifecycle = .active
        await model.openPushRoute(route)
        let recoveryAttempts = await recovering.callCount()
        XCTAssertEqual(recoveryAttempts, 3)
        XCTAssertNil(model.reminderEntry?.retryRoute)
        XCTAssertEqual(model.reminderEntry?.ended, false)
        XCTAssertEqual(model.reminderEntry?.target, .email(emailID))

        // LOCKED after returning to .inactive re-queues without displaying the error view.
        model.reminderEntry = nil
        let concealedDuringResolve = await StubPushEngine.make { _, _ in
            await MainActor.run { model.lifecycle = .inactive }
            throw MobileError.Failure(code: "LOCKED")
        }
        model.installFixtures(snapshot(generation: 2), items: [], engine: concealedDuringResolve)
        model.lifecycle = .active
        await model.openPushRoute(route)
        XCTAssertEqual(DMsgAppDelegate.pendingRoute, route)
        XCTAssertNil(model.reminderEntry)

        // The background transition also invalidates the epoch while a lookup is awaiting the core.
        let lockedState = snapshot(generation: 2, state: "locked")
        let backgroundDuringResolve = await StubPushEngine.make { _, attempt in
            if attempt == 1 {
                await MainActor.run {
                    model.installFixtures(lockedState, items: [])
                    model.background()
                }
                throw MobileError.Failure(code: "LOCKED")
            }
            return ObjectSnapshot(generation: 2, json: #"{"account":"\#(account)","target":{"kind":"email","id":null},"ended":false}"#)
        }
        DMsgAppDelegate.pendingRoute = nil
        model.installFixtures(lockedState, items: [], engine: backgroundDuringResolve)
        model.lifecycle = .active
        await model.openPushRoute(route)
        XCTAssertEqual(DMsgAppDelegate.pendingRoute, route)
        model.installFixtures(gen2, items: [], engine: backgroundDuringResolve)
        model.lifecycle = .active
        await model.openPendingPushRoute()
        XCTAssertNil(DMsgAppDelegate.pendingRoute)
        XCTAssertEqual(model.selectedTab, .messages)

        // Real network error exposes retryRoute and keeps the same ReminderEntry identity on repeated failure.
        DMsgAppDelegate.pendingRoute = nil
        let offline = await StubPushEngine.make { _, _ in throw MobileError.Failure(code: "NETWORK_UNAVAILABLE") }
        model.installFixtures(snapshot(generation: 2), items: [], engine: offline)
        model.lifecycle = .active
        await model.openPushRoute(route)
        let firstEntryID = try XCTUnwrap(model.reminderEntry?.id)
        XCTAssertEqual(model.reminderEntry?.retryRoute, route)
        await model.openPushRoute(route)
        XCTAssertEqual(model.reminderEntry?.id, firstEntryID)

        // Terminal NOT_FOUND marks the reminder ended rather than showing a retryable network error.
        let missing = await StubPushEngine.make { _, _ in throw MobileError.Failure(code: "NOT_FOUND") }
        model.installFixtures(snapshot(generation: 2), items: [], engine: missing)
        await model.openPushRoute(route)
        XCTAssertEqual(model.reminderEntry?.ended, true)
        XCTAssertNil(model.reminderEntry?.retryRoute)
    }

    @MainActor
    func testSuspendedRealEngineDoesNotProduceRetryRouteOnBackgroundNotificationTap() async throws {
        let previous = DMsgAppDelegate.pendingRoute
        defer { DMsgAppDelegate.pendingRoute = previous }
        DMsgAppDelegate.pendingRoute = nil
        let directory = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        try FileManager.default.createDirectory(at: directory, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: directory) }
        let engine = try await MobileEngine.open(directory: directory.appending(path: "account").path,
            staging: directory.appending(path: "imports").path, platform: CoreBridgeTests.NoHardware())

        let initial = try await engine.sessionState()
        let model = SessionModel()
        model.installFixtures(initial, items: [], engine: engine)
        model.lifecycle = .active

        // Backgrounding suspends the real Rust host (host.paused = true).
        model.background()
        let localRoute = "local:" + String(repeating: "c", count: 64)
        await model.openPushRoute(localRoute)
        XCTAssertEqual(DMsgAppDelegate.pendingRoute, localRoute)
        XCTAssertNil(model.reminderEntry, "Paused engine must not surface a fake connection failure")

        // Resuming restores the host. Even if self.engine still holds the pre-suspend handle,
        // openPendingPushRoute re-adopts the current generation and resolves cleanly to ended.
        let token = engine.controlGeneration()
        let resumed = try await engine.resume(expectedGeneration: token)
        model.lifecycle = .active
        await model.openPendingPushRoute()
        XCTAssertNil(DMsgAppDelegate.pendingRoute)
        XCTAssertNil(model.reminderEntry?.retryRoute)
        XCTAssertEqual(model.reminderEntry?.ended, true)
        XCTAssertEqual(model.session?.generation, resumed.generation)

        // Calling with the already-scoped handle resolves immediately as well.
        model.reminderEntry = nil
        let scoped = try engine.scoped(generation: resumed.generation)
        model.installFixtures(resumed, items: [], engine: scoped)
        await model.openPushRoute(localRoute)
        XCTAssertNil(model.reminderEntry?.retryRoute)
        XCTAssertEqual(model.reminderEntry?.ended, true)
        try await engine.shutdown()
    }

    @MainActor
    func testMailReceiveOnlyRunsAllQueuesOnExplicitRefreshWhenAutomaticSyncIsOff() async throws {
        let account = "040g2081040g2081040g"
        let engine = await StubEmailSyncEngine.make(account: account)
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: account,
            deviceId: "fixture-device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: true,
            loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil),
            items: [], engine: engine)
        model.lifecycle = .active
        model.manualSyncAccounts.insert(account)
        try await model.receiveMail(engine)
        for _ in 0..<50 {
            if await engine.mailPasses() == [false] { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        try await model.receiveMail(engine, everything: true)
        for _ in 0..<50 {
            if await engine.mailPasses().count >= 2 { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let passes = await engine.mailPasses()
        XCTAssertEqual(passes, [false, true])
    }

    @MainActor
    func testRemainingPlansRespectASettingChangedDuringDelivery() async {
        let account = "040g2081040g2081040g"
        let engine = await StubEmailSyncEngine.make(account: account)
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: account,
            deviceId: "fixture-device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: true,
            loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil),
            items: [], engine: engine)
        model.lifecycle = .active
        var results: [String: NotificationPresentationResult] = [:]
        engine.onResult = { [weak engine] id, result in
            results[id] = result
            engine?.alertsEnabled = false
        }
        await model.notifications.refresh(model)
        XCTAssertEqual(results["action"], .submitted)
        XCTAssertEqual(results["message"], .suppressed)
        XCTAssertEqual(model.notifications.presented?.deliveryId, "action")
    }

    @MainActor
    func testBackgroundDeliveryStopsWhenTheAppResumesBetweenPlans() async {
        let engine = await StubEmailSyncEngine.make(account: "040g2081040g2081040g")
        let model = SessionModel()
        model.lifecycle = .background
        engine.alertsEnabled = false
        var processed: [String] = []
        engine.onResult = { id, _ in
            processed.append(id)
            model.lifecycle = .active
        }
        await model.notifications.deliverInBackground(model, engine: engine)
        XCTAssertEqual(processed, ["action"])
    }

    @MainActor
    func testImmediateLockCanDeliverWithheldPushAfterClearingSession() async {
        let engine = await StubEmailSyncEngine.make(account: "040g2081040g2081040g")
        let model = SessionModel()
        model.lifecycle = .background
        let group = String(repeating: "a", count: 64)
        model.notifications.withhold(group)
        await model.notifications.deliverInBackground(model, engine: engine)
        await model.notifications.deliverInBackground(model, engine: engine)
        let batches = await engine.backgroundGroups()
        XCTAssertEqual(batches, [[group], []])
        XCTAssertNil(model.session)
    }

    @MainActor
    func testNotificationRefreshWithPendingEmailUpdatesMessagesAndAppBadgeWithoutOpeningEmail() async throws {
        let account = "040g2081040g2081040g"
        let engine = await StubEmailSyncEngine.make(account: account)
        let model = SessionModel()
        model.installFixtures(SessionSnapshot(generation: 1, sequence: 1, state: "unlocked", account: account,
            deviceId: "fixture-device", pendingSync: 0, conflicts: 0, approvalsWaiting: 0, fastUnlock: true,
            loginExpiresAtMs: nil, loginRenewable: false, passkeyAvailable: false, setupPending: false, lastSyncAtMs: nil, syncError: nil),
            items: [], engine: engine)
        model.selectedTab = .vault
        model.lifecycle = .active
        XCTAssertEqual(model.unreadMessagesCount, 0)

        await model.notifications.refresh(model, receive: true)
        for _ in 0..<50 {
            if model.unreadMessagesCount == 2 && model.notifications.status?.badge == 2 { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        XCTAssertEqual(model.selectedTab, .vault, "Badges must update without navigating into Email")
        XCTAssertEqual(model.emailCounts?.inboxUnread, 2)
        XCTAssertEqual(model.unreadMessagesCount, 2)
        XCTAssertEqual(model.notifications.status?.badge, 2)
        let syncCount = await engine.syncCalls()
        XCTAssertEqual(syncCount, 1)

        // Concurrent receive:true calls while notificationRefresh is in flight must be coalesced, not dropped.
        await engine.holdNextRefresh(true)
        let first = Task { await model.notifications.refresh(model, receive: true) }
        for _ in 0..<50 {
            if await engine.isRefreshHeld() { break }
            try await Task.sleep(for: .milliseconds(10))
        }
        await model.notifications.refresh(model, receive: true)
        await engine.releaseHeldRefresh()
        await first.value
        for _ in 0..<50 {
            if await engine.refreshCalls() >= 3 { break }
            try await Task.sleep(for: .milliseconds(20))
        }
        let totalRefreshes = await engine.refreshCalls()
        XCTAssertEqual(totalRefreshes, 3)
    }
}

private final class StubEmailSyncEngine: MobileEngine, @unchecked Sendable {
    @MainActor var alertsEnabled = true
    @MainActor var onResult: ((String, NotificationPresentationResult) -> Void)?

    private actor State {
        var account = ""
        var synced = false
        var syncCount = 0
        var mailPasses: [Bool] = []
        func recordPass(_ automatic: Bool) { mailPasses.append(automatic) }
        var refreshCount = 0
        var backgroundGroups: [[String]] = []
        func recordBackground(_ groups: [String]) { backgroundGroups.append(groups) }
        var holdNext = false
        var heldContinuation: CheckedContinuation<Void, Never>?
        func configure(account: String) { self.account = account }
        func setHold(_ value: Bool) { holdNext = value }
        func isHeld() -> Bool { heldContinuation != nil }
        func release() { let c = heldContinuation; heldContinuation = nil; c?.resume() }
        func beginRefresh() async -> Bool {
            refreshCount += 1
            if holdNext {
                holdNext = false
                await withCheckedContinuation { heldContinuation = $0 }
            }
            return !synced
        }
        func markSynced() -> Bool { syncCount += 1; let changed = !synced; synced = true; return changed }
        func unread() -> Int { synced ? 2 : 0 }
        func counts() -> (Int, Int) { (syncCount, refreshCount) }
    }
    private let state = State()

    static func make(account: String) async -> StubEmailSyncEngine {
        let engine = StubEmailSyncEngine(noHandle: .init())
        await engine.state.configure(account: account)
        return engine
    }

    func syncCalls() async -> Int { await state.counts().0 }
    func refreshCalls() async -> Int { await state.counts().1 }
    func backgroundGroups() async -> [[String]] { await state.backgroundGroups }
    override func controlGeneration() -> UInt64 { 1 }
    override func scoped(generation: UInt64) throws -> MobileEngine {
        guard generation == controlGeneration() else { throw MobileError.Failure(code: "LOCKED") }
        return self
    }
    func holdNextRefresh(_ value: Bool) async { await state.setHold(value) }
    func isRefreshHeld() async -> Bool { await state.isHeld() }
    func releaseHeldRefresh() async { await state.release() }

    override func notificationRefresh() async throws -> ObjectSnapshot {
        let pending = await state.beginRefresh()
        return ObjectSnapshot(generation: 1, json: #"{"changed":true,"email_pending":\#(pending ? "true" : "false")}"#)
    }

    override func notificationPreferences(selected: String?) async throws -> ObjectSnapshot {
        let account = await state.account
        let enabled = await alertsEnabled
        let json = #"{"global":{"revision":1,"enabled":\#(enabled),"paused_until":null,"quiet_hours":null,"security_exception":false,"badge":"all"},"account":{"revision":1,"enabled":true,"categories":{"security":{"enabled":true,"sound":true},"action":{"enabled":true,"sound":false},"message":{"enabled":true,"sound":false},"service":{"enabled":true,"sound":false}},"agent_mail":{},"remote_revision":1},"account_id":"\#(account)","remote_supported":true,"global_pending_sync":false,"global_conflict":false,"account_conflict":false,"registration_required":false}"#
        return ObjectSnapshot(generation: 1, json: json)
    }

    override func notificationStatus() async throws -> ObjectSnapshot {
        let account = await state.account
        let unread = await state.unread()
        let json = #"{"counts":{"actionable":0,"unread":\#(unread),"unverified":false},"accounts":[{"account":"\#(account)","enabled":true,"counts":{"actionable":0,"unread":\#(unread),"unverified":false}}],"badge":\#(unread),"enabled":true}"#
        return ObjectSnapshot(generation: 1, json: json)
    }

    override func notificationNext(context: NotificationPresentationContext) async throws -> ObjectSnapshot {
        if !context.foreground { await state.recordBackground(context.withheld) }
        if await MainActor.run(body: { self.onResult != nil }) {
            let account = await state.account
            let plans = ["action", "message"].map { kind in
                #"{"account":"\#(account)","system_id":"\#(kind)","delivery_id":"\#(kind)","category":"\#(kind)","target":{"kind":"summary","id":"\#(kind)"},"covered":[],"sound":false,"in_app":\#(context.foreground),"update":false}"#
            }
            return ObjectSnapshot(generation: 1, json: #"{"plans":[\#(plans.joined(separator: ","))],"remove":[]}"#)
        }
        return ObjectSnapshot(generation: 1, json: #"{"plans":[],"remove":[],"next_due":null}"#)
    }

    override func notificationResult(selected: String, systemId: String, deliveryId: String, result: NotificationPresentationResult) async throws {
        await MainActor.run { self.onResult?(deliveryId, result) }
    }

    func mailPasses() async -> [Bool] { await state.mailPasses }

    override func emailsRun(automatic: Bool) async throws -> DeliveryPass {
        await state.recordPass(automatic)
        return DeliveryPass(changed: false, due: nil)
    }

    override func emailsSync() async throws -> ObjectSnapshot {
        let changed = await state.markSynced()
        return ObjectSnapshot(generation: 1, json: #"{"synced_incoming":\#(changed ? 2 : 0),"synced_sent":0,"cursor":2,"changed":\#(changed ? "true" : "false")}"#)
    }

    override func emailCounts() async throws -> ObjectSnapshot {
        let unread = await state.unread()
        return ObjectSnapshot(generation: 1, json: #"{"inbox":\#(unread),"inbox_unread":\#(unread),"screener":0,"sent":0,"archive":0,"trash":0}"#)
    }
}

private final class StubPushEngine: MobileEngine, @unchecked Sendable {
    private actor State {
        var count = 0
        var handler: (@Sendable (String, Int) async throws -> ObjectSnapshot)?
        func configure(_ handler: @escaping @Sendable (String, Int) async throws -> ObjectSnapshot) { self.handler = handler }
        func next() -> (Int, (@Sendable (String, Int) async throws -> ObjectSnapshot)?) { count += 1; return (count, handler) }
    }
    private let state = State()

    static func make(_ handler: @escaping @Sendable (String, Int) async throws -> ObjectSnapshot) async -> StubPushEngine {
        let engine = StubPushEngine(noHandle: .init())
        await engine.state.configure(handler)
        return engine
    }

    func callCount() async -> Int { await state.count }

    override func notificationResolve(route: String) async throws -> ObjectSnapshot {
        let (attempt, handler) = await state.next()
        guard let handler else { throw MobileError.Failure(code: "UNAVAILABLE") }
        return try await handler(route, attempt)
    }

    override func sessionState() async throws -> SessionSnapshot {
        throw MobileError.Failure(code: "UNAVAILABLE")
    }
}
