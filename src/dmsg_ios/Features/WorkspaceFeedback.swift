import SwiftUI

struct WorkspaceStatus {
    let key: String
    let title: LocalizedStringKey
    let symbol: String
    var urgent = false
    var count: UInt64 = 0
    var presentsFeedback = true

    @MainActor static func current(_ model: SessionModel, at date: Date) -> WorkspaceStatus? {
        guard model.session?.account != nil else { return nil }
        if model.recoveryWarning?.pending == true {
            return WorkspaceStatus(key: "recovery:" + (model.recoveryWarning?.digest ?? "pending"), title: "Account recovery is pending", symbol: "exclamationmark.shield", urgent: true)
        }
        if let count = model.session?.conflicts, count > 0 {
            return WorkspaceStatus(key: "conflicts:\(count)", title: "Review sync conflicts", symbol: "arrow.triangle.branch", urgent: true, count: count)
        }
        if ContentSyncPolicy.needsAttention(model.contentSync), let error = model.contentSync?.error {
            return WorkspaceStatus(key: "sync-error:" + error, title: "Sync paused", symbol: "exclamationmark.triangle", urgent: true, count: model.session?.pendingSync ?? 0, presentsFeedback: false)
        }
        if model.unlocked && model.contentSync?.initialized != true {
            return WorkspaceStatus(key: "initial-sync", title: model.contentSync?.running == true ? "First sync" : "Waiting for first sync", symbol: "arrow.triangle.2.circlepath")
        }
        // With automatic sync on, waiting versions leave by themselves; a failure
        // that lasts is reported above, with their count.
        if !model.automaticSyncEnabled, let count = model.session?.pendingSync, count > 0 {
            return WorkspaceStatus(key: "pending:\(count)", title: model.contentSync?.running == true ? "Syncing…" : "Waiting to sync", symbol: "arrow.triangle.2.circlepath", count: count)
        }
        // A slow start or a short time offline is not a problem worth a badge.
        if let warning = model.recoveryWarning, warning.isLongUnconfirmed(at: date) {
            return WorkspaceStatus(key: "recovery-check", title: "Check recovery status", symbol: "shield.lefthalf.filled")
        }
        return nil
    }
}

struct WorkspaceStatusView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { timeline in
            List {
                if RecoveryNotice.isVisible(model, at: timeline.date) { RecoveryNotice(date: timeline.date) }
                if model.unlocked {
                    ContentSyncStatusView()
                    Button("Sync now") { Task { await model.synchronize() } }.disabled(model.busy || model.syncCoolingDown).accessibilityIdentifier("sync.retry")
                    if (model.session?.conflicts ?? 0) > 0 { NavigationLink("Review sync conflicts") { ConflictsView() } }
                }
            }
        }.privateScreen().navigationTitle("Account synchronization").navigationBarTitleDisplayMode(.inline)
            .toolbar { ToolbarItem(placement: .confirmationAction) { Button("Done") { dismiss() }.accessibilityIdentifier("workspace.status.done") } }
    }
}

/// Brief feedback uses an overlay, while the activity menu keeps all
/// pending work reachable. Sync failures stay in that entry's details instead
/// of interrupting browsing with an automatic notice or VoiceOver announcement.
struct WorkspaceFeedback: View {
    let bottomInset: CGFloat
    @Environment(SessionModel.self) private var model
    @State private var active: String?
    @State private var dismissed: String?
    @State private var showing = false
    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { timeline in
            let status = WorkspaceStatus.current(model, at: timeline.date).flatMap { $0.presentsFeedback ? $0 : nil }
            let shown = status.flatMap { status in active == status.key && dismissed != status.key && !model.concealed
                && model.notice == nil && model.notifications.presented == nil ? status : nil }
            ZStack {
                if let status = shown {
                    HStack(spacing: 10) {
                        Image(systemName: status.symbol).foregroundStyle(status.urgent ? .orange : Theme.forest).accessibilityHidden(true)
                        Button { showing = true; dismissed = status.key } label: {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(status.title).font(.subheadline.weight(.medium))
                                if status.count > 0 { Text(status.count.formatted()).font(.footnote.monospacedDigit()) }
                            }.frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                        }.buttonStyle(.plain)
                        Button("Dismiss", systemImage: "xmark") { dismissed = status.key }
                            .labelStyle(.iconOnly).frame(width: 44, height: 44)
                    }.padding(.leading, 14).padding(.trailing, 4).padding(.vertical, 4)
                        .background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.radius))
                        .shadow(color: .black.opacity(0.08), radius: 8, y: 2)
                        .padding(.horizontal, 16).padding(.bottom, bottomInset)
                        .accessibilityIdentifier("workspace.feedback")
                        .rising()
                }
            }.arrivals(of: shown?.key).allowsHitTesting(shown != nil).accessibilityHidden(shown == nil)
            .task(id: status?.key) {
                active = status?.key
                if status?.urgent == true {
                    let message = model.recoveryWarning?.pending == true ? String(localized: "Account recovery is pending")
                        : String(localized: "Review sync conflicts")
                    UIAccessibility.post(notification: .announcement, argument: message)
                }
                if status?.urgent != true {
                    try? await Task.sleep(for: .seconds(4))
                    if !Task.isCancelled { active = nil }
                }
            }
        }.sheet(isPresented: $showing) { NavigationStack { WorkspaceStatusView() } }
    }
}

/// Placed in the active screen, including presented sheets, so copies and saves
/// cannot report success underneath the sheet where the action took place.
struct TransientNotice: View {
    @Environment(SessionModel.self) private var model
    var body: some View {
        let revision = model.noticeRevision
        let shown = model.notice.flatMap { !model.concealed && model.notifications.presented == nil ? $0 : nil }
        ZStack {
            if let notice = shown {
                noticeBar(notice, revision: revision).rising()
            }
        }.arrivals(of: shown).opacity(model.concealed ? 0 : 1).accessibilityHidden(shown == nil)
    }

    private func noticeBar(_ notice: String, revision: UInt64) -> some View {
        let action = model.noticeAction
        return HStack(spacing: 12) {
            Label(notice, systemImage: "info.circle")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, alignment: .leading)
            if let action {
                Button(action.label) {
                    let perform = action.perform
                    model.notice = nil
                    perform()
                }
                .font(.footnote.weight(.semibold))
                .foregroundStyle(Theme.forest)
                .buttonStyle(.plain)
                .accessibilityIdentifier("workspace.notice.action")
            }
        }
        .padding(12)
        .background(Theme.fill, in: RoundedRectangle(cornerRadius: Theme.radius))
        .background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.radius))
        .shadow(color: .black.opacity(0.08), radius: 8, y: 2)
        .padding(12)
        .allowsHitTesting(action != nil)
        .accessibilityElement(children: action != nil ? .contain : .ignore)
        .accessibilityLabel(notice)
        .accessibilityAddTraits(action == nil ? .isStaticText : [])
        .accessibilityIdentifier("workspace.notice")
        .onChange(of: revision, initial: true) { _, _ in UIAccessibility.post(notification: .announcement, argument: notice) }
        .task(id: revision) {
            // Long enough to read; bytes treat CJK text as the slower read it is.
            let base = max(4, min(8, notice.utf8.count / 15))
            try? await Task.sleep(for: .seconds(action == nil ? base : max(base, 6)))
            if !Task.isCancelled && model.noticeRevision == revision { model.notice = nil }
        }
    }
}
