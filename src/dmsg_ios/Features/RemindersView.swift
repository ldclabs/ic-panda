import SwiftUI
@preconcurrency import DMsgCore

struct RemindersView: View {
    let entry: ReminderEntry
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var items: [ReminderItem] = []
    /// What this device could not send without the person. What retries by itself
    /// stays with its mail or conversation.
    @State private var pending: [PendingItem] = []
    @State private var next: UInt32?
    @State private var loading = false
    @State private var failed = false
    @State private var destination: ReminderDestination?
    @State private var snoozing: ReminderItem?
    @State private var started = false
    @State private var request: UUID?
    @State private var itemScope = ""
    @State private var settingUp = false
    private var selected: String { model.session?.account ?? "" }
    private var scope: String { "\(model.unlocked):\(model.epoch):\(selected):\(started):\(destination == nil)" }
    private var category: ReminderCategory? {
        if selected == entry.account, case .summary(let category) = entry.target { return category }
        return nil
    }
    private var visibleItems: [ReminderItem] { items.filter { category == nil || $0.target.category == category } }

    var body: some View {
        List {
            if (model.notifications.status?.accounts.count ?? 0) > 1 {
                Section {
                    Label(model.accountIdentities[selected]?.name ?? selected, systemImage: "person.crop.circle")
                        .font(.subheadline).foregroundStyle(.secondary)
                        .accessibilityIdentifier("reminders.current-account")
                }.listRowBackground(Color.clear).listRowSeparator(.hidden)
            }
            if !model.unlocked, model.canUnlockWorkspace {
                Section {
                    Button { Task { await model.fastUnlock() } } label: {
                        HStack(spacing: 12) {
                            Image(systemName: "lock").accessibilityHidden(true)
                            Text(Biometry.unlockTitle).frame(maxWidth: .infinity, alignment: .leading)
                            if model.busy { ProgressView() }
                        }.frame(minHeight: 44)
                    }.disabled(model.busy).accessibilityIdentifier("reminders.unlock")
                }
            }
            if loading || failed || !visibleItems.isEmpty || pending.isEmpty {
                Section {
                    if loading && items.isEmpty { ProgressView("Loading…") }
                    if failed {
                        VStack(alignment: .leading, spacing: 12) {
                            Text("Connection unavailable. Your saved content stays on this device.").font(.subheadline)
                            Button("Retry") { Task { await load() } }.frame(minHeight: 44)
                        }
                    }
                    ForEach(visibleItems) { item in
                        Button {
                            if !model.openWorkspaceReminder(account: item.account, target: item.target) {
                                destination = ReminderDestination(account: item.account, target: item.target, item: item)
                            }
                        } label: {
                            ReminderRow(item: item, title: title(item))
                        }.buttonStyle(.plain).compactObjectRow().accessibilityIdentifier("reminders.item")
                            .swipeActions { itemActions(item) }
                            .contextMenu { itemActions(item) }
                            .accessibilityActions { itemActions(item) }
                    }
                    if !loading && !failed && visibleItems.isEmpty {
                        ContentUnavailableView {
                            Label(String(localized: "Nothing needs your attention"), systemImage: "bell")
                        }.listRowBackground(Color.clear)
                    }
                    if next != nil { LoadMoreRow(working: loading, trigger: items.count) { await load(more: true) } }
                }
            }
            if !pending.isEmpty {
                Section {
                    ForEach(pending) { row in
                        PendingWorkRow(item: row, changed: { await loadPending() }, open: { openPending(row) })
                    }
                }
            }
            NotificationSetupPrompt { settingUp = true }
        }
        .privateScreen().navigationTitle(NoticeCopy.text("noticeTitle"))
        .navigationBarTitleDisplayMode(typeSize.isAccessibilitySize ? .inline : .large)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) { Button("Done") { dismiss() } }
            ToolbarItem(placement: .primaryAction) {
                NavigationLink { NotificationSettingsView() } label: {
                    Label(NoticeCopy.text("noticeSettings"), systemImage: "gearshape")
                }.accessibilityIdentifier("reminders.settings")
            }
        }
        .task {
            guard !started else { return }
            if entry.ended || entry.retryRoute != nil || (entry.target != nil && (category == nil || entry.account != selected)) {
                destination = ReminderDestination(account: entry.account ?? selected, target: entry.target, ended: entry.ended, retryRoute: entry.retryRoute)
            }
            started = true
            await model.notifications.refresh(model)
        }
        .task(id: scope) { if started && destination == nil { await load() } }
        .task(id: "\(scope):\(model.emailRevision):\(model.contentRevision)") { await loadPending() }
        .refreshable { await model.notifications.refresh(model, receive: true); await load(); await loadPending() }
        .navigationDestination(item: $destination) { destination in ReminderDestinationView(destination: destination) }
        .navigationDestination(isPresented: $settingUp) { NotificationSettingsView() }
        .sheet(item: $snoozing) { item in NavigationStack { SnoozeReminderView(item: item) } }
        .accessibilityIdentifier("reminders.page")
    }

    @ViewBuilder private func itemActions(_ item: ReminderItem) -> some View {
        if item.open {
            if item.snoozedUntil != nil {
                Button(NoticeCopy.text("noticeUnsnooze")) { Task { await cancelLater(item) } }
            }
            Button(NoticeCopy.text("noticeLater")) { snoozing = item }.tint(Theme.forest)
        }
    }

    /// A request by its own name, once this device has read it.
    private func title(_ item: ReminderItem) -> String {
        if case .approval(let id) = item.target, let request = model.approvals.first(where: { $0.id == id }) { return approvalTitle(request.type) }
        return item.title
    }

    private func unnamed(_ item: ReminderItem) -> Bool {
        if case .approval(let id) = item.target { return !model.approvals.contains { $0.id == id } }
        return false
    }

    private func cancelLater(_ item: ReminderItem) async {
        do {
            try await model.engine?.notificationSnooze(selected: item.account, id: item.id, expectedVersion: item.version, until: nil)
            await model.notifications.refresh(model, receive: true); await load()
        } catch { model.report(error) }
    }

    private func loadPending() async {
        let current = scope
        let rows = ((try? await model.pendingWork()) ?? []).filter(\.attention)
        if scope == current && !Task.isCancelled { pending = rows }
    }

    private func openPending(_ row: PendingItem) {
        guard let account = model.session?.account else { return }
        _ = model.openWorkspaceReminder(account: account, target: row.channel.map { .channel($0) } ?? .email(nil))
    }

    private func load(more: Bool = false) async {
        guard !selected.isEmpty else { items = []; next = nil; return }
        guard !more || (!loading && next != nil) else { return }
        let current = scope, offset = more ? next ?? 0 : 0
        let token = UUID(); request = token
        if itemScope != selected { items = []; next = nil; itemScope = selected }
        loading = true; failed = false
        defer { if request == token { loading = false } }
        if model.uiTesting {
            items = model.notifications.fixtureItems.filter { $0.account == selected }
            next = nil
            return
        }
        do {
            guard let engine = model.engine else { return }
            let page: ReminderPage = try model.decode(try await engine.notificationItems(selected: selected, offset: offset))
            guard scope == current, request == token, !Task.isCancelled else { return }
            if more {
                let existing = Set(items.map(\.id))
                items += page.items.filter { !existing.contains($0.id) }
            } else {
                items = page.items
            }
            next = page.next
            if model.unlocked && items.contains(where: unnamed) { await model.loadApprovals() }
        } catch { if scope == current && request == token && !Task.isCancelled { failed = true } }
    }
}

private struct ReminderRow: View {
    let item: ReminderItem
    let title: String
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            if !typeSize.isAccessibilitySize { ObjectIcon(name: item.target.symbol) }
            VStack(alignment: .leading, spacing: 5) {
                Text(title).font(.headline).foregroundStyle(.primary)
                    .frame(maxWidth: .infinity, alignment: .leading)
                if let detail = item.detail {
                    Text(detail).font(.subheadline).foregroundStyle(.secondary).lineLimit(typeSize.isAccessibilitySize ? nil : 2)
                }
                if let deadline = item.deadlineText { Text(deadline).font(.footnote).foregroundStyle(.primary) }
                if let until = item.snoozedUntil {
                    Text(verbatim: NoticeCopy.text("noticeLater") + " · " + ConversationTimeline.date(until).formatted(date: .abbreviated, time: .shortened))
                        .font(.footnote).foregroundStyle(.secondary)
                }
                Text(verbatim: listDateText(ConversationTimeline.date(item.updatedAt))).font(.footnote).foregroundStyle(.secondary)
            }
            if !typeSize.isAccessibilitySize {
                Image(systemName: "chevron.forward").font(.footnote).foregroundStyle(.tertiary).padding(.top, 12).accessibilityHidden(true)
            }
        }.padding(.vertical, 6).contentShape(Rectangle()).accessibilityElement(children: .combine)
    }
}

private struct SnoozeReminderView: View {
    let item: ReminderItem
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var working = false
    private var choices: [(String, UInt64)] {
        let now = NotificationTime.now
        let zone = model.notifications.preferences?.global.quietHours?.timezone
        return [("noticePause15", now + 900_000), ("noticePauseHour", now + 3_600_000), ("noticePauseTomorrow", NotificationTime.tomorrow(timezone: zone))]
    }
    var body: some View {
        List {
            ForEach(choices, id: \.0) { choice($0.0, until: $0.1) }
            if let deadline = item.deadline, choices.contains(where: { $0.1 >= deadline }) { NoticeBar(text: NoticeCopy.text("noticeLate")) }
        }.navigationTitle(NoticeCopy.text("noticeLater"))
            .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Cancel") { dismiss() } } }
    }
    private func choice(_ key: String, until: UInt64) -> some View {
        Button(NoticeCopy.text(key)) { Task {
            working = true; defer { working = false }
            do {
                try await model.engine?.notificationSnooze(selected: item.account, id: item.id, expectedVersion: item.version, until: until)
                await model.notifications.refresh(model, receive: true); dismiss()
            } catch { model.report(error) }
        } }.disabled(working || item.deadline.map { until >= $0 } == true)
    }
}
