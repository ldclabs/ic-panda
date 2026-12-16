import Foundation
import Security
import Observation
import SwiftUI
import AuthenticationServices
import FileProvider
@preconcurrency import DMsgCore

extension SessionModel {
    func setDraft(channel: String, text: String) {
        guard drafts[channel] != text else { return }
        drafts[channel] = text
        if text.utf8.count <= ComposerQueue.maxTextBytes { dirtyDrafts[channel] = text }
    }

    func draftSaved(channel: String, text: String) {
        if dirtyDrafts[channel] == text { dirtyDrafts[channel] = nil }
    }

    func draftForAutosave(channel: String) -> String? {
        // Each queue batch clears the core's text slot. Keep later edits dirty until the send settles.
        guard !queuingChannels.contains(channel) else { return nil }
        return dirtyDrafts[channel]
    }

    func saveEditedDraft(channel: String, epoch stamp: UInt64) async {
        guard epoch == stamp, let text = draftForAutosave(channel: channel), let engine else { return }
        do {
            try await engine.saveDraft(channel: channel, text: text)
            if epoch == stamp { draftSaved(channel: channel, text: text) }
        } catch { if epoch == stamp, drafts[channel] == text { report(error) } }
    }

    func clearQueuedDraft(channel: String, sent: String) {
        if drafts[channel] == sent { drafts[channel] = ""; dirtyDrafts[channel] = nil }
        else if let current = drafts[channel], current.utf8.count <= ComposerQueue.maxTextBytes { dirtyDrafts[channel] = current }
        else if dirtyDrafts[channel] == sent { dirtyDrafts[channel] = nil }
    }

    static func unreadConversationCount(_ channels: [ChannelItem]) -> Int {
        channels.reduce(0) { total, channel in
            guard !channel.muted, channel.status != "left", channel.status != "archived" else { return total }
            let count = Int(clamping: channel.unread)
            return total > Int.max - count ? Int.max : total + count
        }
    }

    var unreadConversations: Int { Self.unreadConversationCount(channels) }

    var unreadMessagesCount: Int {
        let conversations = unreadConversations
        let unread = emailCounts?.inboxUnread ?? 0
        return conversations > Int.max - unread ? Int.max : conversations + unread
    }

    func loadEmailCounts() async {
        let current = epoch
        guard let engine = mailContactsEngine, let value = try? await engine.emailCounts(),
              let counts: EmailCountsData = try? decode(value), current == epoch, !Task.isCancelled else { return }
        emailCounts = counts
    }

    /// Synchronizes native PQ email in the background so message/email badges
    /// update before the user visits Email. Coalesces concurrent requests.
    func requestEmailSync(refreshNotifications: Bool = true) {
        guard cloudAccount, unlocked, !concealed, !uiTesting, engine != nil else { return }
        if syncingEmail { syncEmailAgain = true; syncEmailEpoch = epoch; return }
        syncingEmail = true
        let current = epoch
        Task { await runEmailSync(epoch: current, refreshNotifications: refreshNotifications) }
    }

    private func runEmailSync(epoch current: UInt64, refreshNotifications: Bool) async {
        defer {
            syncingEmail = false
            if syncEmailAgain {
                let target = syncEmailEpoch
                syncEmailAgain = false
                if epoch == target { requestEmailSync(refreshNotifications: refreshNotifications) }
            }
        }
        guard current == epoch, cloudAccount, unlocked, !concealed, let engine else { return }
        struct EmailSyncReport: Decodable { let changed: Bool? }
        let changed: Bool
        do {
            let report: EmailSyncReport = try decode(try await engine.emailsSync())
            changed = report.changed == true
        } catch {
            return
        }
        guard current == epoch, !Task.isCancelled else { return }
        if changed { emailRevision &+= 1 }
        let previousUnread = emailCounts?.inboxUnread
        await loadEmailCounts()
        guard current == epoch, !Task.isCancelled else { return }
        if refreshNotifications && (changed || emailCounts?.inboxUnread != previousUnread) {
            await notifications.refresh(self)
        }
    }

    /// Coarse route target used solely to suppress duplicate foreground alerts without advancing `notified`.
    var activeNotificationTarget: ReminderTarget? {
        guard unlocked, !localAccount, reminderEntry == nil else { return nil }
        guard selectedTab == .messages else { return nil }
        switch route.messagesMode {
        case .conversations:
            guard let id = route.message, validHexID(id) else { return nil }
            return .channel(id)
        case .email:
            return .email(nil)
        }
    }

    /// Route a message/email/inbox target for the currently unlocked account directly
    /// in the main Messages workspace instead of stacking a second copy inside
    /// the modal Reminders sheet.
    @discardableResult
    func openWorkspaceReminder(account: String, target: ReminderTarget?, emailVerified: Bool = false) -> Bool {
        guard unlocked, !localAccount, session?.account == account, let target else { return false }
        switch target {
        case .channel(let id):
            reminderEntry = nil
            selectedTab = .messages
            route.messagesMode = .conversations
            route.message = id
            if !channels.contains(where: { $0.id == id }) {
                Task { await loadChannels() }
            }
            return true
        case .inbox(let id):
            reminderEntry = nil
            selectedTab = .messages
            route.messagesMode = .email
            route.emailFolder = .inbox
            route.message = id.map { "email:legacy:" + $0 }
            return true
        case .email(let id):
            guard id == nil || emailVerified else { return false }
            let wasBrowsingEmail = route.messagesMode == .email
            reminderEntry = nil
            selectedTab = .messages
            route.messagesMode = .email
            route.emailFolder = .inbox
            route.message = id.map { "email:" + $0 }
            if id == nil && wasBrowsingEmail { inboxHints &+= 1 }
            return true
        case .summary(.message):
            reminderEntry = nil
            selectedTab = .messages
            route.messagesMode = .conversations
            route.message = nil
            return true
        default:
            return false
        }
    }

    /// The read position follows to this account's other devices, once reading pauses.
    func channelRead(_ channel: String, through: UInt64) async {
        #if DEBUG
        if uiTesting, let i = channels.firstIndex(where: { $0.id == channel }) {
            let row = channels[i]
            channels[i] = ChannelItem(id: row.id, name: row.name, unread: UInt64(fixtureChannelMessages.filter { $0.sequence > through && $0.account != session?.account }.count),
                                      draft: row.draft, preview: row.preview, lastAt: row.lastAt, muted: row.muted, status: row.status,
                                      canPublish: row.canPublish, canInvite: row.canInvite, pendingSends: row.pendingSends, readThrough: through, news: row.news)
            return
        }
        #endif
        guard let engine else { return }
        let current = epoch
        try? await engine.markRead(channel: channel, through: through)
        guard current == epoch else { return }
        await loadChannels()
        await notifications.refresh(self)
        guard current == epoch else { return }
        pendingCursorChannels.insert(channel)
        cursorReports[channel]?.cancel()
        cursorReports[channel] = Task {
            do { try await Task.sleep(for: .seconds(3)) } catch { return }
            guard current == self.epoch else { return }
            self.pendingCursorChannels.remove(channel)
            _ = try? await coreOperation { try await engine.reportChannelCursor(channel: channel, operation: $0) }
        }
    }

    /// Leaving a conversation flushes its pending remote read cursor immediately.
    func flushChannelCursor(_ channel: String) async {
        guard let engine, unlocked, pendingCursorChannels.remove(channel) != nil else { return }
        cursorReports.removeValue(forKey: channel)?.cancel()
        _ = try? await coreOperation { try await engine.reportChannelCursor(channel: channel, operation: $0) }
    }

    func setMessageHidden(channel: String, sequence: UInt64, hidden: Bool) async throws {
        guard let engine else { return }
        let current = epoch
        try await engine.hideMessage(channel: channel, sequence: sequence, hidden: hidden)
        if current == epoch { messageSearchRevision &+= 1 }
    }

    func deliverMessage(channel: String, item: OutgoingMessage) {
        #if DEBUG
        if uiTesting {
            messageSending.start(channel: channel, item: item, work: {
                try await self.sendConversationFixture(item)
            })
            return
        }
        #endif
        guard let engine, unlocked, !concealed else { return }
        messageSending.start(channel: channel, item: item, work: {
            let result = try await coreOperation { try await engine.sendMessage(channel: channel, messageId: item.id, operation: $0) }
            return result.message
        }, finished: { [weak self] error in
            guard let self else { return }
            self.contentRevision &+= 1
            if let error, let failure = error as? MobileError, case .Failure(let code) = failure, code == "DEVICE_NOT_APPROVED" { self.report(error) }
            Task { await self.loadChannels() }
        })
    }

    func openPendingPushRoute() async {
        guard let route = DMsgAppDelegate.pendingRoute else { return }
        await openPushRoute(route)
    }

    func openPushRoute(_ route: String) async {
        DMsgAppDelegate.pendingRoute = route
        guard !localAccount else { return }
        automaticUnlock.suppress()
        guard !concealed, session != nil, engine != nil else { return }
        let current = epoch
        if let resolvingPushRoute, resolvingPushRoute.route == route, resolvingPushRoute.epoch == current { return }
        pushRouteGeneration &+= 1
        let attemptID = pushRouteGeneration
        resolvingPushRoute = (route, current)
        defer { if pushRouteGeneration == attemptID { resolvingPushRoute = nil } }
        func currentRequest() -> Bool {
            pushRouteGeneration == attemptID && DMsgAppDelegate.pendingRoute == route &&
                current == epoch && !concealed && !localAccount && !Task.isCancelled
        }
        if let files { try? push.load(files) }
        for attempt in 0..<3 {
            guard currentRequest(), let activeEngine = engine else { return }
            do {
                let snapshot = try await activeEngine.notificationResolve(route: route)
                guard currentRequest() else { return }
                let destination: ReminderRoute = try decode(snapshot)
                if destination.ended || !openWorkspaceReminder(account: destination.account, target: destination.target) {
                    reminderEntry = ReminderEntry(account: destination.account, target: destination.target, ended: destination.ended)
                }
                DMsgAppDelegate.pendingRoute = nil
                return
            } catch {
                guard currentRequest() else { return }
                let code: String?
                if case MobileError.Failure(let reason) = error { code = reason } else { code = nil }
                if attempt < 2 && (code == "LOCKED" || code == "CANCELLED" || error is CancellationError) {
                    if code == "LOCKED" { try? await Task.sleep(for: .milliseconds(100)) }
                    guard currentRequest() else { return }
                    if let state = try? await activeEngine.sessionState(), currentRequest() { try? adopt(state) }
                    continue
                }
                DMsgAppDelegate.pendingRoute = nil
                // Legacy routes identify only an original account; they never select
                // another pending request or silently switch the active workspace.
                if let code, ["NOT_FOUND", "FORBIDDEN", "AUTH_REQUIRED", "DEVICE_NOT_APPROVED", "INVALID_INPUT"].contains(code) {
                    reminderEntry = ReminderEntry(account: push.account(for: route), ended: true)
                } else if reminderEntry?.retryRoute != route {
                    reminderEntry = ReminderEntry(account: push.account(for: route), retryRoute: route)
                }
                return
            }
        }
    }

    func watchHints() async {
        guard cloudAccount else { return }
        guard let engine else { return }
        let current = epoch
        let (events, continuation) = AsyncStream.makeStream(of: HintBridge.Event.self)
        let listening = Task {
            // A foreground that is still resuming refuses the first attempt.
            while !Task.isCancelled {
                _ = try? await coreOperation { try await engine.listenHints(observer: HintBridge(continuation), operation: $0) }
                try? await Task.sleep(for: .seconds(2))
            }
            continuation.finish()
        }
        defer { listening.cancel(); hintsConnected = false }
        for await event in events {
            guard current == epoch, !Task.isCancelled else { return }
            switch event {
            case .connected(let connected):
                hintsConnected = connected
                // Hints sent while it was down are lost: catch up.
                if connected { await hintChannelConnected() }
            case let .hint(kind, resource, news):
                receiveHint(kind: kind, resource: resource, news: news)
            }
        }
    }

    /// The latest conversations, for the list: how far each reaches, at most
    /// once a minute, without their messages.
    func checkChannels() async {
        guard let engine, unlocked, !concealed else { return }
        let current = epoch, now = ContinuousClock.now
        let due = channels.prefix(20).map(\.id).filter { channelChecked[$0].map { $0.duration(to: now) >= .seconds(60) } ?? true }
        for id in due { channelChecked[id] = now }
        if !due.isEmpty {
            await withTaskGroup(of: Void.self) { group in
                var iterator = due.makeIterator()
                for _ in 0..<4 {
                    guard let id = iterator.next() else { break }
                    group.addTask { _ = try? await coreOperation { try await engine.readChannelControls(channel: id, operation: $0) } }
                }
                while await group.next() != nil {
                    guard current == epoch, !Task.isCancelled else { group.cancelAll(); return }
                    if let id = iterator.next() {
                        group.addTask { _ = try? await coreOperation { try await engine.readChannelControls(channel: id, operation: $0) } }
                    }
                }
            }
            guard current == epoch, !Task.isCancelled else { return }
        }
        await readChannelsAhead(reloadAfter: false)
        guard current == epoch, !Task.isCancelled else { return }
        await loadChannels()
    }

    /// While on screen, a conversation with news that is not muted has its
    /// latest page read ahead, at most every 30 seconds.
    private func readChannelsAhead(reloadAfter: Bool = true) async {
        guard let engine, unlocked, !concealed, isForeground else { return }
        let current = epoch, now = ContinuousClock.now
        let due = channels.filter { channel in
            channel.news && !channel.muted && channel.id != activeChannel
                && (channelReadAhead[channel.id].map { $0.duration(to: now) >= .seconds(30) } ?? true)
        }
        let batch = Array(due.prefix(8))
        guard !batch.isEmpty else { return }
        for channel in batch { channelReadAhead[channel.id] = now }
        await withTaskGroup(of: Void.self) { group in
            var iterator = batch.makeIterator()
            for _ in 0..<4 {
                guard let channel = iterator.next() else { break }
                group.addTask { _ = try? await coreOperation { try await engine.readChannelTail(channel: channel.id, operation: $0) } }
            }
            while await group.next() != nil {
                guard current == epoch, !Task.isCancelled else { group.cancelAll(); return }
                if let channel = iterator.next() {
                    group.addTask { _ = try? await coreOperation { try await engine.readChannelTail(channel: channel.id, operation: $0) } }
                }
            }
        }
        guard current == epoch, !Task.isCancelled else { return }
        if reloadAfter { await loadChannels() }
    }

    private func hintChannelConnected() async {
        await networkReturned(redial: false)
        await checkChannels()
        if let activeChannel { channelHints[activeChannel, default: 0] &+= 1 }
        await refreshHintedInbox(email: true, legacy: true)
    }

    func receiveHint(kind: String, resource: String?, news: Bool) {
        let current = epoch
        // The relay hints at most every five seconds: coalesce follow-ups per key.
        func again(key: String, _ work: @escaping @MainActor () async -> Void) {
            hintFollowups[key]?.cancel()
            hintFollowups[key] = Task { [weak self] in
                do { try await Task.sleep(for: .seconds(6)) } catch { return }
                guard let self, current == self.epoch, !self.concealed else { return }
                self.hintFollowups.removeValue(forKey: key)
                await work()
            }
        }
        switch kind {
        case "content":
            if news { engine?.requestContentSync() }
            again(key: "content") { self.engine?.requestContentSync() }
        case "channel":
            guard let resource else { return }
            Task { await refreshHintedChannel(resource) }
            channelHints[resource, default: 0] &+= 1
            again(key: "channel:\(resource)") {
                self.channelHints[resource, default: 0] &+= 1
                await self.refreshHintedChannel(resource)
            }
        case "read":
            // Another device of this account read further: the channel's head says how far.
            guard let resource, let engine else { return }
            Task {
                _ = try? await coreOperation { try await engine.readChannelControls(channel: resource, operation: $0) }
                if current == epoch {
                    await loadChannels()
                    await notifications.refresh(self)
                }
            }
        case "inbox":
            inboxHints &+= 1
            Task { await refreshHintedInbox(email: false, legacy: true) }
        case "email":
            Task { await refreshHintedInbox(email: true, legacy: false, receive: news) }
        case "notification":
            Task { await notifications.refresh(self, receive: true) }
        case "connect":
            Task { await maintenancePass() }
        default: break
        }
    }

    private func refreshHintedInbox(email: Bool = false, legacy: Bool = false, receive: Bool = true) async {
        guard let engine, unlocked, !concealed else { return }
        let current = epoch
        if legacy, (try? await engine.inbox(refresh: true)) != nil, current == epoch {
            // Legacy letters also appear in the email list, independently of native email changes.
            emailRevision &+= 1
        }
        if email {
            struct EmailSyncReport: Decodable { let changed: Bool? }
            if let snapshot = try? await engine.emailsSync(), current == epoch {
                let report: EmailSyncReport? = try? decode(snapshot)
                if report?.changed != false { emailRevision &+= 1 }
            }
        }
        guard current == epoch, !Task.isCancelled else { return }
        await loadEmailCounts()
        if current == epoch { await notifications.refresh(self, receive: receive) }
    }

    /// The delayed read also updates the list when no conversation is open.
    private func refreshHintedChannel(_ channel: String) async {
        guard let engine, unlocked, !concealed else { return }
        let current = epoch
        _ = try? await coreOperation { try await engine.readChannelControls(channel: channel, operation: $0) }
        guard current == epoch, !Task.isCancelled else { return }
        await loadChannels()
        await readChannelsAhead()
        if current == epoch { await notifications.refresh(self) }
    }

    /// Sends an interruption left open leave again, under their own IDs and in
    /// their original order per channel.
    func recoverMessages() async {
        guard let engine else { return }
        let current = epoch
        let changed = try? await coreOperation { try await engine.recoverMessages(operation: $0) }
        guard changed == true, current == epoch, unlocked, !concealed, !Task.isCancelled else { return }
        messageSending.recovered()
        contentRevision &+= 1
        await loadChannels()
    }

    func loadChannels() async {
        guard let engine, unlocked else { return }; let current = epoch
        do {
            if blockedAccountsEpoch != current { await loadBlockedAccounts() }
            guard current == epoch, !Task.isCancelled else { return }
            let result = try await engine.channels()
            guard current == epoch, !Task.isCancelled else { return }; channels = result.items
            await loadEmailCounts()
        } catch { if current == epoch { reportBackground(error) } }
    }
}
