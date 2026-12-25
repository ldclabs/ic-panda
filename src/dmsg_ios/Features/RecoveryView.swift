import SwiftUI

struct RecoveryView: View {
    @Environment(SessionModel.self) private var model
    @State private var display = DisplayLoad()
    @State private var confirming = false
    @State private var confirmingResetRoot = false
    @State private var pqKitCard = ""
    @State private var recovery: RecoveryState?
    @State private var working = false
    @State private var failed = false
    @State private var visible = true
    @State private var request: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    struct RecoveryState: Decodable {
        let enabled: Bool
        let ready: Bool
        let member: Bool
        struct Pending: Decodable { let opId: String; let executeAfter: UInt64; let expiresAt: UInt64; let thisDevice: Bool }
        var pending: Pending? = nil
        var recoveryDelayMs: UInt64? = nil
        var contentRecovery: String? = nil
        var offlineRecoveryEnabled: Bool? = nil
        var pqLock: Bool? = nil
        var canResetContentRoot: Bool? = nil

        func canRequest(at now: Date) -> Bool {
            guard enabled, !member else { return false }
            return pending.map { Double($0.expiresAt) <= now.timeIntervalSince1970 * 1000 } ?? true
        }

        func canComplete(at now: Date) -> Bool {
            // Takeover clears the pending request before root recovery and
            // rotation finish. Completion is safe to repeat for a member.
            guard enabled else { return false }
            if member { return true }
            guard let pending, pending.thisDevice else { return false }
            let milliseconds = now.timeIntervalSince1970 * 1000
            return milliseconds >= Double(pending.executeAfter) && milliseconds < Double(pending.expiresAt)
        }
    }
    private var timelineDates: [Date] {
        guard let pending = recovery?.pending else { return [] }
        return [
            Date(timeIntervalSince1970: Double(pending.executeAfter) / 1000),
            Date(timeIntervalSince1970: Double(pending.expiresAt) / 1000),
        ].sorted()
    }

    var body: some View {
        let now = Date.now
        let future = timelineDates.filter { $0 > now }
        Group {
            if future.isEmpty {
                recoveryContent(at: now)
            } else {
                TimelineView(.explicit([now] + future)) { timeline in
                    recoveryContent(at: timeline.date)
                }
            }
        }.activeNotificationTarget(.recovery(String(repeating: "0", count: 64))).privateScreen().navigationTitle("Account recovery")
            .onAppear { visible = true }
            .onDisappear { visible = false; pqKitCard = "" }
            .onChange(of: model.concealed) { _, concealed in if concealed { pqKitCard = "" } }
            .onChange(of: model.epoch) { _, _ in pqKitCard = "" }
            .task(id: model.contentRevision) { await refresh() }
            .approvalDestination($request, receipts: receipts, model: model)
    }

    private func recoveryContent(at now: Date) -> some View {
        List {
            if model.unlocked { DisplayLoadStatus(state: display) { Task { await refresh(force: true) } } }
            if recovery?.enabled == false { NoticeBar(text: String(localized: "Keep an authorized device you can unlock to move to a new device. If all authorized devices are lost, recovering your login will not recover cloud content.")) }
            NoticeBar(text: String(localized: "Only when on-chain recovery is enabled can a bound login take over after the waiting period."))
            Text("Recovery uses your bound login and a waiting period. An authorized device can cancel the recovery request. Unsynced local content cannot be recovered.")
                .font(.footnote).foregroundStyle(.secondary)
            if let recovery {
                Section {
                    LabeledContent("On-chain recovery", value: String(localized: recovery.enabled ? "Enabled" : "Disabled"))
                    if let delay = recovery.recoveryDelayMs { LabeledContent("Waiting period", value: String(localized: "\(delay / 86_400_000) days")) }
                    if recovery.pending == nil {
                        if recovery.member { Label("This device is authorized", systemImage: "checkmark.circle") }
                        Text("No recovery request")
                    }
                }
                if let pending = recovery.pending {
                    Section("Pending account recovery") {
                        LabeledContent("Waiting period ends") { Text(Date(timeIntervalSince1970: Double(pending.executeAfter) / 1000), format: .dateTime) }
                        LabeledContent("Expires") { Text(Date(timeIntervalSince1970: Double(pending.expiresAt) / 1000), format: .dateTime) }
                        if Double(pending.expiresAt) <= now.timeIntervalSince1970 * 1000 { Text("Expired").foregroundStyle(.secondary) }
                        if model.unlocked && recovery.member {
                            SettingsAction("Cancel this recovery request", role: .destructive) { Task { await cancelRecovery(pending.opId) } }
                                .disabled(working || receipts["recovery.cancel"] != nil).accessibilityIdentifier("recovery.cancel")
                            ApprovalReceiptRow(receipts: receipts, key: "recovery.cancel") { request = $0 }
                        }
                    }
                }
                if recovery.canRequest(at: now) {
                    SettingsAction("Request account recovery") { confirming = true }.disabled(working)
                        .accessibilityIdentifier("recovery.request")
                        .confirmationDialog("Start account recovery?", isPresented: $confirming) {
                            Button("Request recovery") { Task {
                                guard !working else { return }; working = true; defer { working = false }
                                let epoch = model.epoch
                                do { _ = try await model.engine?.requestRecovery(); if epoch == model.epoch { await refresh(force: true) } }
                                catch { if epoch == model.epoch { model.report(error) } }
                            } }
                        }
                }
                if recovery.canComplete(at: now) && (!recovery.member || model.session?.state == "root_required") {
                    if recovery.offlineRecoveryEnabled == true || recovery.contentRecovery == "offline_pq_kit" {
                        SettingsField("PQ Recovery Kit card (optional)") {
                            TextField("Enter your DMSG-PQK1-... paper card if this account uses offline post-quantum recovery.", text: $pqKitCard, axis: .vertical)
                                .lineLimit(2...4).textInputAutocapitalization(.characters).autocorrectionDisabled().environment(\.layoutDirection, .leftToRight)
                        }
                    }
                    SettingsAction("Complete recovery after waiting period", prominent: true) { Task { await complete() } }.disabled(working)
                        .accessibilityIdentifier("recovery.complete")
                }
                if recovery.canResetContentRoot == true {
                    SettingsAction("Reset content root", role: .destructive) { confirmingResetRoot = true }.disabled(working)
                        .accessibilityIdentifier("recovery.reset-root")
                        .confirmationDialog("Reset content root", isPresented: $confirmingResetRoot, titleVisibility: .visible) {
                            Button("Reset content root", role: .destructive) { Task { await resetContentRoot() } }
                        } message: {
                            Text("If your paper card is lost or no content recovery was configured, you can permanently abandon previously encrypted history and start a fresh content root while keeping your account ID and identity.")
                        }
                }
            }
            if model.unlocked {
                NavigationLink("On-chain recovery") { AccountSecurityView(page: .recovery) }
                    .accessibilityIdentifier("recovery.policy")
            }
            SettingsLoadStatus(loading: working, failed: failed) { Task { await refresh(force: true) } }
        }.refreshable { await refresh(force: true) }
    }
    private func refresh(force: Bool = false) async {
        let epoch = model.epoch; failed = false
        #if DEBUG
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-recovery-expired") {
            let now = UInt64(Date.now.timeIntervalSince1970 * 1000)
            recovery = RecoveryState(enabled: true, ready: true, member: false,
                pending: .init(opId: String(repeating: "a", count: 64), executeAfter: now - 86_400_000, expiresAt: now - 1, thisDevice: true))
            return
        }
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-member-security") {
            let now = UInt64(Date.now.timeIntervalSince1970 * 1000)
            recovery = RecoveryState(enabled: true, ready: false, member: true,
                pending: .init(opId: String(repeating: "a", count: 64), executeAfter: now + 259200000, expiresAt: now + 864000000, thisDevice: false), recoveryDelayMs: 259200000)
            return
        }
        #endif
        if model.unlocked {
            await display.load(model, kind: "recovery", force: force) { (next: RecoveryState) in
                recovery = next
            }
            await receipts.settle(model)
            return
        }
        do { if let result = try await model.engine?.recoveryStatus() {
            guard epoch == model.epoch, !Task.isCancelled else { return }
            recovery = try JSONDecoder().decode(RecoveryState.self, from: Data(result.json.utf8))
        } }
        catch { if epoch == model.epoch, !Task.isCancelled { failed = true } }
    }

    private func cancelRecovery(_ operation: String) async {
        guard model.unlocked, recovery?.member == true, !working else { return }
        let epoch = model.epoch
        working = true; model.activity(); defer { working = false }
        do {
            let value = try await receipts.request("recovery.cancel", model: model) { try await $0.disputeRecovery(operation: operation) }
            guard let value, epoch == model.epoch, visible, !Task.isCancelled else { return }
            request = value
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }
    private func complete() async {
        guard !working else { return }; working = true; defer { working = false }
        let epoch = model.epoch
        let trimmed = pqKitCard.trimmingCharacters(in: .whitespacesAndNewlines)
        do {
            if !trimmed.isEmpty { _ = try await model.engine?.completeRecoveryWithPqKit(cardText: trimmed) }
            else { _ = try await model.engine?.completeRecovery() }
            if epoch == model.epoch { pqKitCard = ""; await model.updateSession(); await refresh(force: true) }
        }
        catch { if epoch == model.epoch { model.report(error) } }
    }

    private func resetContentRoot() async {
        guard !working else { return }; working = true; defer { working = false }
        let epoch = model.epoch
        do {
            _ = try await model.engine?.resetContentRootAfterRecovery()
            if epoch == model.epoch { await model.updateSession(); await refresh(force: true) }
        } catch { if epoch == model.epoch { model.report(error) } }
    }
}
