import XCTest
import UIKit
import UserNotifications
@preconcurrency import DMsgCore
@testable import dMsg

final class NotificationTests: XCTestCase {
    func testServiceAndPlanRemindersComputeDynamicActionability() throws {
        let network = try decode(#"{"id":"network","account":"a","target":{"kind":"service","id":"network:1"},"version":"9","sync_seq":"9","open":true,"first_at":1,"updated_at":1,"stage":1}"#, as: ReminderItem.self)
        XCTAssertTrue(network.isActionable(at: 100))
        let registration = try decode(#"{"id":"registration","account":"a","target":{"kind":"service","id":"registration:1"},"version":"1","sync_seq":"1","open":true,"first_at":1,"updated_at":1,"stage":1}"#, as: ReminderItem.self)
        XCTAssertNotEqual(network.title, registration.title)
        XCTAssertNotEqual(network.body, registration.body)
        let plan = try decode(#"{"id":"plan","account":"a","target":{"kind":"plan","id":"\#(String(repeating: "b", count: 64))"},"version":"1","open":true,"first_at":1,"updated_at":1,"deadline":100000000,"stage":1}"#, as: ReminderItem.self)
        XCTAssertFalse(plan.isActionable(at: 100_000_000 - 86_400_001))
        XCTAssertTrue(plan.isActionable(at: 100_000_000 - 86_400_000))
        let email = try decode(#"{"id":"email","account":"a","target":{"kind":"email","id":null},"version":"2","sync_seq":"3","hint_id":"\#(String(repeating: "c", count: 64))","open":true,"unread":2,"first_at":1,"updated_at":1,"stage":0}"#, as: ReminderItem.self)
        XCTAssertFalse(email.isActionable(at: 100))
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
        let batch = try decode(try await engine.notificationNext(context: .init(allowed: true, foreground: true, quietUntil: nil, activeTargetJson: nil)).json, as: ReminderBatch.self)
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
        let letters = [
            InboxLetter(orderId: "1", sender: "peer", state: "visible", text: "Unread", createdAt: 1, read: false, archived: false, abortReason: nil),
            InboxLetter(orderId: "2", sender: "me", state: "visible", text: "Self", createdAt: 2, read: false, archived: false, abortReason: nil),
            InboxLetter(orderId: "3", sender: "peer", state: "pending", text: "Pending", createdAt: 3, read: false, archived: false, abortReason: nil),
            InboxLetter(orderId: "4", sender: "peer", state: "aborted", text: "Aborted", createdAt: 4, read: false, archived: false, abortReason: nil),
            InboxLetter(orderId: "5", sender: "blocked", state: "visible", text: "Blocked", createdAt: 5, read: false, archived: false, abortReason: nil),
            InboxLetter(orderId: "6", sender: "peer", state: "visible", text: "Read", createdAt: 6, read: true, archived: false, abortReason: nil),
            InboxLetter(orderId: "7", sender: "peer", state: "visible", text: "Archived", createdAt: 7, read: false, archived: true, abortReason: nil),
        ]
        XCTAssertEqual(SessionModel.unreadLetterCount(letters, account: "me", blocked: ["blocked"]), 1)
        XCTAssertEqual(SessionModel.unreadLetterCount(letters, account: "me", blocked: []), 2)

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
}
