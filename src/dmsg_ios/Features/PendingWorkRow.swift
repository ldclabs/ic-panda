import SwiftUI
@preconcurrency import DMsgCore

/// Something this device still has to send, or that waits for the person. Mail
/// shows its own entries above the list; the to-do list shows those that need the person.
struct PendingWorkRow: View {
    let item: PendingItem
    /// Reloads the list that shows this row.
    let changed: () async -> Void
    /// Opens the conversation or mailbox, where Mail itself does not show the row.
    var open: (() -> Void)?
    @Environment(SessionModel.self) private var model
    @State private var working = false
    @State private var dismissing = false

    private var title: String {
        if item.kind == .contacts { return String(localized: "Contacts") }
        return item.subject.isEmpty ? String(localized: "No subject") : item.subject
    }

    private var reason: String? {
        switch item.error {
        case "VERSION_CONFLICT" where item.kind == .mark: String(localized: "Conflicting version")
        case "INTEGRITY_FAILED" where item.kind == .mail: String(localized: "This queued message can no longer be read. Remove it and write it again.")
        case "EXECUTION_UNKNOWN" where item.kind == .mail: String(localized: "Delivery is unconfirmed. Check Sent before sending again.")
        case let code? where item.kind == .channel: MessageFailure.text(code)
        case let code?: CoreErrorMessage.message(MobileError.Failure(code: code), context: item.kind == .mail ? .email : .generic)
        case nil: item.state == "paused" ? nil : String(localized: "Waiting to sync")
        }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 6) {
            Text(verbatim: title).font(.body)
            if item.state == "paused" { Text("Paused").rowSubtitle() }
            if let reason { Text(verbatim: reason).rowSubtitle() }
            if item.kind == .mark, let remote = EmailFolderKind(rawValue: item.remoteFolder ?? ""),
               let target = EmailFolderKind(rawValue: item.folder ?? "") {
                HStack { Text(remote.title); Image(systemName: "arrow.forward").accessibilityHidden(true); Text(target.title) }.rowSubtitle()
            }
            ViewThatFits(in: .horizontal) {
                HStack(spacing: 20) { actions }
                VStack(alignment: .leading, spacing: 12) { actions }
            }.buttonStyle(.borderless).disabled(working)
        }
        .padding(.vertical, 4)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("pending.\(item.kind.rawValue)")
    }

    @ViewBuilder private var actions: some View {
        switch item.kind {
        case .mark:
            Button("Keep remote version") { decide("keep_remote") }
            Button("Retry") { decide("retry_change") }
        case .channel:
            if let open { Button("Open", action: open) }
        case .contacts:
            Button("Sync now") { run { _ = try await $0.syncContactProjections() } }
        case .mail:
            if item.canEdit == true {
                if let open { Button("Open", action: open) }
                else { Button("Edit") { run { _ in try await model.mailEditor.returnToDraft(item.id, model: model) } } }
            }
            if item.canResume == true { Button("Resume") { decide("resume") } }
            if item.canPause == true { Button("Pause") { decide("pause") } }
            if item.canSettle == true { Button("Treat as sent") { decide("sent") } }
            if item.canCancel == true {
                Button("Cancel", role: .destructive) { run { try await $0.emailCancelQueued(id: item.id) } }
            } else if item.canDismiss == true {
                Button("Stop and remove", role: .destructive) { dismissing = true }.accessibilityIdentifier("pending.dismiss")
                    .confirmationDialog("Stop and remove", isPresented: $dismissing, titleVisibility: .visible) {
                        Button("Stop and remove", role: .destructive) { decide("dismiss") }
                    } message: {
                        Text("The message may already have been delivered. Removing it here does not recall it.")
                    }
            }
        }
    }

    private func decide(_ action: String) {
        run { try await $0.emailJobAction(id: item.id, action: action) }
    }

    /// Records the decision; the mailbox's own pass carries it out.
    private func run(_ action: @escaping (MobileEngine) async throws -> Void) {
        guard !working, let engine = model.mailContactsEngine else { return }
        let epoch = model.epoch
        working = true
        Task {
            defer { working = false }
            do {
                try await action(engine)
                guard epoch == model.epoch, model.unlocked, !model.concealed else { return }
                await changed()
                model.requestMailWork()
            } catch { if epoch == model.epoch { model.report(error) } }
        }
    }
}
