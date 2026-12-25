import Foundation
import Observation
import SwiftUI
import UIKit
import UserNotifications
@preconcurrency import DMsgCore

/// Native presentation only. Classification, phases, preferences and budgets
/// come from the shared core. There is no second Swift notification policy.
@MainActor @Observable
final class NativeNotifications {
    private(set) var status: ReminderStatus?
    private(set) var preferences: NoticePreferences?
    private(set) var permission: UNAuthorizationStatus = .notDetermined
    private(set) var working = false
    private(set) var fixtureItems: [ReminderItem] = []
    var presented: ReminderPlan?
    private var wake: Task<Void, Never>?
    private var retry = false
    private var receiveAgain = false
    private var receivePending = false
    private var receiving = false
    /// System groups whose push reached the open app since it last left the
    /// foreground. What it did not show there may still alert once from here.
    private var withheld: Set<String> = []
    /// Coarse route override for pushed detail screens; suppresses alerts without advancing `notified`.
    private var activeTargets: [(UUID, ReminderTarget)] = []

    func clearVisibility() { activeTargets.removeAll(); wake?.cancel(); wake = nil; presented = nil }

    func setActiveTarget(_ owner: UUID, target: ReminderTarget) {
        activeTargets.removeAll { $0.0 == owner }
        activeTargets.append((owner, target))
    }

    func clearActiveTarget(_ owner: UUID) {
        activeTargets.removeAll { $0.0 == owner }
    }

    func withhold(_ systemId: String) {
        guard withheld.count < 256, systemId.utf8.count == 64,
              systemId.utf8.allSatisfy({ ($0 >= 48 && $0 <= 57) || ($0 >= 97 && $0 <= 102) }) else { return }
        withheld.insert(systemId)
    }

    func refresh(_ model: SessionModel, receive: Bool = false) async {
        guard !model.localAccount else { return }
        guard !model.uiTesting else { return }
        guard let engine = model.engine else { return }
        if working { retry = true; receiveAgain = receiveAgain || receive; return }
        working = true
        let epoch = model.epoch
        if receive {
            if receiving {
                receivePending = true
            } else {
                receiving = true
                let generation = model.session?.generation
                Task {
                    let snapshot = try? await engine.notificationRefresh()
                    struct RefreshReport: Decodable { let emailPending: Bool? }
                    let report: RefreshReport? = snapshot.flatMap { try? model.decode($0) }
                    receiving = false
                    let again = receivePending || model.epoch != epoch || model.session?.generation != generation
                    receivePending = false
                    if report?.emailPending == true, model.epoch == epoch {
                        model.requestEmailSync()
                    }
                    await refresh(model, receive: again)
                }
            }
        }
        defer {
            working = false
            if retry { let receive = receiveAgain; retry = false; receiveAgain = false; Task { await self.refresh(model, receive: receive) } }
        }
        do {
            permission = await UNUserNotificationCenter.current().notificationSettings().authorizationStatus
            let nextPreferences: NoticePreferences = try model.decode(try await engine.notificationPreferences(selected: model.session?.account))
            let nextStatus: ReminderStatus = try model.decode(try await engine.notificationStatus())
            guard model.epoch == epoch, !Task.isCancelled else { return }
            let previousRegistrationRequired = preferences?.registrationRequired == true
            preferences = nextPreferences; status = nextStatus
            if !previousRegistrationRequired, nextPreferences.registrationRequired == true,
               model.cloudAccount, model.unlocked, !model.concealed {
                Task { await model.push.refresh(model) }
            }
            let allowed = [.authorized, .provisional, .ephemeral].contains(permission)
            let foreground = UIApplication.shared.applicationState == .active && !model.concealed
            let currentTarget = foreground && model.unlocked ? (activeTargets.last?.1 ?? model.activeNotificationTarget) : nil
            let activeTargetJson = try currentTarget.map(NoticeEncoding.json)
            let batch: ReminderBatch = try model.decode(try await engine.notificationNext(context: NotificationPresentationContext(
                allowed: allowed, foreground: foreground, quietUntil: NotificationTime.quietUntil(nextPreferences.global), activeTargetJson: activeTargetJson, withheld: [])))
            // The core has forgotten these groups, so they are closed whatever changed since.
            let center = UNUserNotificationCenter.current()
            close(batch.remove, in: center)
            guard model.epoch == epoch, !Task.isCancelled else { return }
            if !nextStatus.counts.unverified || nextStatus.badge > 0 || nextPreferences.global.badge == "off" {
                try? await UNUserNotificationCenter.current().setBadgeCount(Int(min(nextStatus.badge, UInt64(Int32.max))))
            }
            if let cutoffs = batch.remoteRemoveBefore, !cutoffs.isEmpty {
                let delivered = await center.deliveredNotifications()
                guard model.epoch == epoch, !Task.isCancelled else { return }
                let resolved = delivered.filter { notice in
                    guard notice.request.trigger is UNPushNotificationTrigger,
                          let cutoff = cutoffs[notice.request.content.threadIdentifier] else { return false }
                    return notice.date.timeIntervalSince1970 * 1000 < Double(cutoff)
                }
                center.removeDeliveredNotifications(withIdentifiers: resolved.map { $0.request.identifier })
            }
            var preferencesByAccount: [String: NoticePreferences] = [:]
            if let account = model.session?.account { preferencesByAccount[account] = nextPreferences }
            for plan in batch.plans {
                guard model.epoch == epoch, !Task.isCancelled else { return }
                let current: NoticePreferences
                if let cached = preferencesByAccount[plan.account] {
                    current = cached
                } else {
                    let loaded: NoticePreferences = try model.decode(try await engine.notificationPreferences(selected: plan.account))
                    preferencesByAccount[plan.account] = loaded
                    current = loaded
                }
                guard model.epoch == epoch, !Task.isCancelled else { return }
                if !enabled(plan, in: current) {
                    try await engine.notificationResult(selected: plan.account, systemId: plan.systemId, deliveryId: plan.deliveryId, result: .suppressed)
                    continue
                }
                if plan.inApp {
                    let active = UIApplication.shared.applicationState == .active && !model.concealed
                    if active && (presented == nil || plan.category == .security || presented?.category != .security) {
                        model.notice = nil; presented = plan
                    }
                    try await engine.notificationResult(selected: plan.account, systemId: plan.systemId, deliveryId: plan.deliveryId, result: active ? .submitted : .suppressed)
                    continue
                }
                await post(plan, in: center, engine: engine)
            }
            wake?.cancel(); wake = nil
            if let due = batch.nextDue, foreground {
                wake = Task { [weak self, weak model] in
                    do { try await Task.sleep(for: .milliseconds(max(1, Int64(clamping: due) - Int64(clamping: NotificationTime.now)))) } catch { return }
                    guard let self, let model, model.epoch == epoch else { return }
                    await self.refresh(model)
                }
            }
        } catch {
            // A failed read preserves the last trusted counts and reminder state.
            // Explicit settings/registration actions show their own retry state.
        }
    }

    /// Deliver what only this device reminds of, and the pushes the open app
    /// took without showing them, while the app leaves the foreground.
    func deliverInBackground(_ model: SessionModel, engine owner: MobileEngine) async {
        guard model.lifecycle == .background, !model.localAccount, !model.uiTesting else { return }
        // Immediate lock clears the UI session and fences its engine. Bind only
        // this delivery pass to the new generation, without restoring the UI.
        let generation = model.session?.generation ?? owner.controlGeneration()
        guard let engine = try? owner.scoped(generation: generation) else { return }
        func decode<T: Decodable>(_ snapshot: ObjectSnapshot) throws -> T {
            guard !Task.isCancelled, snapshot.generation == generation, model.lifecycle == .background,
                  owner.controlGeneration() == generation else { throw CancellationError() }
            return try CoreJSON.decode(T.self, from: snapshot.json)
        }
        let center = UNUserNotificationCenter.current()
        let allowed = [.authorized, .provisional, .ephemeral].contains(await center.notificationSettings().authorizationStatus)
        let taken = withheld
        do {
            let current: NoticePreferences = try decode(try await engine.notificationPreferences(selected: nil))
            let batch: ReminderBatch = try decode(try await engine.notificationNext(context: NotificationPresentationContext(
                allowed: allowed, foreground: false, quietUntil: NotificationTime.quietUntil(current.global), activeTargetJson: nil, withheld: Array(taken))))
            withheld.subtract(taken)
            close(batch.remove, in: center)
            var preferencesByAccount: [String: NoticePreferences] = [:]
            for plan in batch.plans {
                let preferences: NoticePreferences
                if let cached = preferencesByAccount[plan.account] {
                    preferences = cached
                } else {
                    let loaded: NoticePreferences = try decode(try await engine.notificationPreferences(selected: plan.account))
                    preferencesByAccount[plan.account] = loaded
                    preferences = loaded
                }
                if !plan.inApp, enabled(plan, in: preferences) {
                    await post(plan, in: center, engine: engine)
                } else {
                    try await engine.notificationResult(selected: plan.account, systemId: plan.systemId, deliveryId: plan.deliveryId, result: .suppressed)
                }
            }
        } catch {
            // The next foreground pass reads the same durable reminders.
        }
    }

    private func close(_ groups: [String], in center: UNUserNotificationCenter) {
        center.removePendingNotificationRequests(withIdentifiers: groups)
        center.removeDeliveredNotifications(withIdentifiers: groups)
    }

    /// Settings may have changed since the core prepared the plan.
    private func enabled(_ plan: ReminderPlan, in current: NoticePreferences) -> Bool {
        return current.global.enabled && current.account?.enabled == true && current.account?.categories[plan.category.rawValue]?.enabled == true
    }

    private func post(_ plan: ReminderPlan, in center: UNUserNotificationCenter, engine: MobileEngine) async {
        let content = UNMutableNotificationContent()
        content.title = "dMsg"; content.body = plan.body
        content.categoryIdentifier = "dmsg." + plan.category.rawValue
        content.threadIdentifier = plan.systemId
        content.userInfo = ["dmsg": ["version": 1, "local": plan.systemId]]
        if plan.sound { content.sound = .default }
        do {
            try await center.add(UNNotificationRequest(identifier: plan.systemId, content: content, trigger: nil))
            try await engine.notificationResult(selected: plan.account, systemId: plan.systemId, deliveryId: plan.deliveryId, result: .submitted)
        } catch {
            try? await engine.notificationResult(selected: plan.account, systemId: plan.systemId, deliveryId: plan.deliveryId, result: .failed)
        }
    }

    #if DEBUG
    func installFixtures(account: String) {
        // --ui-notification-setup: this account has not opted in; another local account has.
        let setup = ProcessInfo.processInfo.arguments.contains("--ui-notification-setup")
        let categories = Dictionary(uniqueKeysWithValues: ReminderCategory.allCases.map { ($0.rawValue, NoticeCategoryPreference(enabled: true, sound: $0 == .security)) })
        preferences = NoticePreferences(global: NoticeGlobalPreference(revision: 1, enabled: true, pausedUntil: nil, quietHours: nil, securityException: false, badge: "all"), account: NoticeAccountPreference(revision: setup ? 0 : 1, enabled: !setup, categories: categories, agentMail: [:], remoteRevision: setup ? 0 : 1), accountId: account, remoteSupported: true)
        let now = NotificationTime.now
        fixtureItems = [
            ReminderItem(id: String(repeating: "a", count: 64), account: account, target: .recovery(String(repeating: "b", count: 64)), version: "1", open: true, unread: nil, firstAt: now, updatedAt: now, deadline: now + 86_400_000, stage: 1, snoozedUntil: nil),
            ReminderItem(id: String(repeating: "c", count: 64), account: account, target: .task("conflicts:1"), version: "1", open: true, unread: nil, firstAt: now, updatedAt: now, deadline: nil, stage: 1, snoozedUntil: nil)
        ]
        if ProcessInfo.processInfo.arguments.contains("--ui-reminder-empty") {
            fixtureItems = []
            status = ReminderStatus(counts: .init(actionable: 0, unread: 0, unverified: false), accounts: [], badge: 0, enabled: true)
            return
        }
        if ProcessInfo.processInfo.arguments.contains("--ui-reminder-services") {
            let other = "040g2082040g2082040g"
            fixtureItems = [
                ReminderItem(id: "network", account: account, target: .service("network:1"), version: "1", open: true, unread: nil, firstAt: now, updatedAt: now, deadline: nil, stage: 1, snoozedUntil: nil),
                ReminderItem(id: "registration", account: account, target: .service("registration:1"), version: "1", open: true, unread: nil, firstAt: now, updatedAt: now, deadline: nil, stage: 1, snoozedUntil: nil),
                ReminderItem(id: "other-message", account: other, target: .channel(String(repeating: "e", count: 64)), version: "1", open: true, unread: 1, firstAt: now, updatedAt: now, deadline: nil, stage: 1, snoozedUntil: nil)
            ]
            if ProcessInfo.processInfo.arguments.contains("--ui-reminder-other-account") {
                fixtureItems.append(ReminderItem(id: "other-registration", account: other, target: .service("registration:2"), version: "1", open: true, unread: nil, firstAt: now, updatedAt: now, deadline: nil, stage: 1, snoozedUntil: nil))
            }
            preferences?.registrationRequired = true
            status = ReminderStatus(counts: .init(actionable: 2, unread: 1, unverified: false), accounts: [
                .init(account: account, enabled: true, counts: .init(actionable: 2, unread: 0, unverified: false)),
                .init(account: other, enabled: true, counts: .init(actionable: 0, unread: 1, unverified: false))
            ], badge: 3, enabled: true)
            return
        }
        let other: [ReminderStatus.Account] = setup ? [.init(account: "040g2082040g2082040g", enabled: true, counts: .init(actionable: 0, unread: 0, unverified: false))] : []
        if ProcessInfo.processInfo.arguments.contains("--ui-account-reminders") {
            fixtureItems = []
            status = ReminderStatus(counts: .init(actionable: 2, unread: 120, unverified: false), accounts: [
                .init(account: account, enabled: true, counts: .init(actionable: 0, unread: 0, unverified: false)),
                .init(account: "040g2082040g2082040g", enabled: true, counts: .init(actionable: 2, unread: 120, unverified: false))
            ], badge: 122, enabled: true)
            return
        }
        status = ReminderStatus(counts: ReminderCounts(actionable: 2, unread: 0, unverified: false), accounts: [.init(account: account, enabled: !setup, counts: .init(actionable: 2, unread: 0, unverified: false))] + other, badge: 2, enabled: true)
    }
    func saveFixture(_ value: NoticePreferences) { preferences = value }
    #endif

    func test() async throws {
        let center = UNUserNotificationCenter.current()
        let content = UNMutableNotificationContent(); content.title = "dMsg"; content.body = NoticeCopy.text("noticeTest")
        try await center.add(UNNotificationRequest(identifier: "dmsg-test", content: content, trigger: nil))
    }
}

private struct ActiveNotificationTargetModifier: ViewModifier {
    let target: ReminderTarget
    @Environment(SessionModel.self) private var model
    @State private var owner = UUID()

    func body(content: Content) -> some View {
        content
            .onAppear { model.notifications.setActiveTarget(owner, target: target) }
            .onChange(of: target) { _, next in model.notifications.setActiveTarget(owner, target: next) }
            .onDisappear {
                model.notifications.clearActiveTarget(owner)
                Task { await model.notifications.refresh(model) }
            }
    }
}

extension View {
    func activeNotificationTarget(_ target: ReminderTarget) -> some View {
        modifier(ActiveNotificationTargetModifier(target: target))
    }
}
