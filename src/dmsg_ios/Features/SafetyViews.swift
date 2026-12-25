import SwiftUI
@preconcurrency import DMsgCore
import StoreKit

struct MessageSettingsView: View {
    var body: some View {
        List {
            NavigationLink("Inbox settings") { InboxSettingsView() }
            NavigationLink("Blocked accounts") { BlockedAccountsView() }.accessibilityIdentifier("messages.blocked")
            NavigationLink("Your reports") { ReportsView() }.accessibilityIdentifier("messages.reports")
        }.privateScreen().navigationTitle("Message settings")
    }
}

struct BlockedAccountsView: View {
    @Environment(SessionModel.self) private var model
    @State private var loading = false
    @State private var failed = false
    @State private var working = false

    var body: some View {
        List {
            SettingsLoadStatus(loading: loading, failed: failed) { Task { await load() } }
            ForEach(model.blockedAccounts.sorted(), id: \.self) { account in
                VStack(alignment: .leading, spacing: 8) {
                    FingerprintRow(title: "Account ID", value: account)
                    Button("Unblock") { Task { await unblock(account) } }.disabled(working)
                }
            }
            if !loading && !failed && model.blockedAccounts.isEmpty { ContentUnavailableView("No blocked accounts", systemImage: "person.slash") }
            Text("Blocked senders are hidden on this device. Online blocks also prevent new direct contact and invitations; existing shared copies are not recalled.")
                .font(.footnote).foregroundStyle(.secondary)
        }.privateScreen().navigationTitle("Blocked accounts").task { await load() }.refreshable { await load() }
    }

    private func load() async {
        guard !loading else { return }; loading = true
        failed = !(await model.loadBlockedAccounts()); loading = false
    }

    private func unblock(_ account: String) async {
        guard !working else { return }; working = true; defer { working = false }
        if await model.blockAccount(account, blocked: false) { model.notice = String(localized: "Saved") }
    }
}

struct ReportsView: View {
    @Environment(SessionModel.self) private var model
    @State private var reports: [Report] = []
    @State private var loading = false
    @State private var failed = false
    @State private var working = false
    struct Report: Decodable, Identifiable { let id: String; let state: String; let resolution: String? }

    var body: some View {
        List {
            SettingsLoadStatus(loading: loading, failed: failed) { Task { await load() } }
            ForEach(reports) { report in
                VStack(alignment: .leading, spacing: 6) {
                    Text(LocalizedStringKey(report.state == "reviewed" ? "Reviewed" : report.state == "pending" ? "Waiting to submit" : "Received for review"))
                    FingerprintRow(title: "Request ID", value: report.id)
                    if let resolution = report.resolution { Text(resolution).font(.footnote) }
                    if report.state == "pending" { Button("Retry this report") { Task { await retry(report) } }.disabled(working) }
                }
            }
            if !loading && !failed && reports.isEmpty { ContentUnavailableView("No reports", systemImage: "flag") }
        }.privateScreen().navigationTitle("Your reports").task { await load() }.refreshable { await load() }
    }

    private func load() async {
        guard !loading else { return }; loading = true; failed = false
        let epoch = model.epoch; defer { loading = false }
        if model.uiTesting { return }
        do {
            guard let engine = model.engine else { throw CancellationError() }
            let local: [Report] = try model.decode(try await engine.reportHistory(refresh: false))
            guard epoch == model.epoch, !Task.isCancelled else { return }; reports = local
            let remote: [Report] = try model.decode(try await engine.reportHistory(refresh: true))
            guard epoch == model.epoch, !Task.isCancelled else { return }
            let ids = Set(remote.map(\.id)); reports = remote + reports.filter { !ids.contains($0.id) }
        } catch { if epoch == model.epoch, !Task.isCancelled { failed = true } }
    }

    private func retry(_ report: Report) async {
        guard let engine = model.engine, !working else { return }
        let epoch = model.epoch; working = true; defer { working = false }
        do {
            _ = try await coreOperation { try await engine.submitReport(id: report.id, operation: $0) }
            if epoch == model.epoch { await load() }
        } catch { if epoch == model.epoch { model.report(error) } }
    }
}

struct AccountDeletionView: View {
    @Environment(SessionModel.self) private var model
    @State private var preview: Preview?
    @State private var job: Job?
    @State private var confirmation = ""
    @State private var reviewedWallets = false
    @State private var confirming = false
    @State private var removingLocal = false
    @State private var managingSubscriptions = false
    @State private var working = false
    @State private var requestID: String?
    struct Preview: Decodable {
        struct Details: Decodable { let account: String; let pendingSync: UInt64; let pendingAccountOperation: Bool; let ownedChannels: [Channel]; let wallets: [Wallet]; let walletsAvailable: Bool }
        struct Channel: Decodable, Identifiable { let id: String; let name: String }
        struct Wallet: Decodable, Identifiable { let wallet: String; let name: String; var id: String { wallet } }
        let digest: String; let details: Details
    }
    struct Job: Decodable { let id: String; let state: String }
    struct Status: Decodable { let deletion: Job? }
    var body: some View {
        Form {
            NoticeBar(text: String(localized: "Deleting your dMsg service account permanently removes its cloud ciphertext, private service data, device notification registrations and public avatar origin copies. It cannot erase blockchain records, other recipients' copies, or data held by other services."))
            Button("Manage Apple subscriptions") { managingSubscriptions = true }
            Text("Deleting your dMsg account does not cancel an Apple subscription. Cancel it in your Apple account settings to stop renewal.").font(.footnote).foregroundStyle(.secondary)
            if let job {
                Section("Deletion status") {
                    Text(LocalizedStringKey(job.state == "deleted" ? "Cloud deletion completed" : "Deletion is in progress"))
                    FingerprintRow(title: "Request ID", value: job.id)
                    SettingsAction("Check deletion status") { Task { await checkStatus() } }
                }
                if job.state == "deleted" {
                    SettingsAction("Remove this account's local data", role: .destructive) { removingLocal = true }
                        .confirmationDialog("Remove this account's data from this device?", isPresented: $removingLocal) {
                            Button("Remove local data", role: .destructive) { Task { await model.removeLocalAccount() } }
                        }
                }
            } else if let preview {
                FingerprintRow(title: "Account ID", value: preview.details.account)
                if preview.details.pendingSync > 0 { NoticeBar(text: String(localized: "This device has changes that have not synced. Save anything you need before deleting the account.")) }
                if preview.details.pendingAccountOperation { NoticeBar(text: String(localized: "Resolve the pending account operation before deleting this account.")) }
                if !preview.details.ownedChannels.isEmpty {
                    Section("Transfer or archive owned channels first") {
                        ForEach(preview.details.ownedChannels) { channel in NavigationLink(channel.name) { ChannelSettingsView(channel: channel.id) } }
                    }
                }
                if !preview.details.wallets.isEmpty || !preview.details.walletsAvailable {
                    Section("Wallet access") {
                        if !preview.details.walletsAvailable { NoticeBar(text: String(localized: "Wallet access could not be checked. Verify it independently before deleting.")) }
                        ForEach(preview.details.wallets) { wallet in Text(wallet.name) }
                        Toggle("I have secured my wallet access and external credentials", isOn: $reviewedWallets)
                        Text("Deletion does not transfer funds. Removing local keys and cloud copies can permanently remove this device's access to wallets and external credentials.").font(.footnote).foregroundStyle(.secondary)
                    }
                }
                TextField("Type this account ID to confirm", text: $confirmation).textInputAutocapitalization(.never).autocorrectionDisabled().environment(\.layoutDirection, .leftToRight)
                SettingsAction("Request account deletion", role: .destructive) { confirming = true }
                    .disabled(working || confirmation != preview.details.account || preview.details.pendingAccountOperation || !preview.details.ownedChannels.isEmpty || ((!preview.details.wallets.isEmpty || !preview.details.walletsAvailable) && !reviewedWallets))
                    .confirmationDialog("Permanently delete this dMsg service account?", isPresented: $confirming) {
                        Button("Delete account", role: .destructive) { Task { await request() } }
                    } message: { Text("This cannot be undone. Signing out alone does not delete an account.") }
            } else if working { ProgressView() }
            else { SettingsAction("Review deletion") { Task { await load() } } }
            NavigationLink("Privacy policy") { PrivacyPolicyView() }
        }.privateScreen().navigationTitle("Delete account").task { await load() }
            .refreshable { await load() }.manageSubscriptionsSheet(isPresented: $managingSubscriptions)
    }
    private func checkStatus() async {
        do { if let value = try await model.engine?.accountDeletionStatus() { let status: Status = try model.decode(value); job = status.deletion } }
        catch { model.report(error) }
    }
    private func load() async {
        guard !working else { return }; working = true; defer { working = false }
        await checkStatus()
        guard job == nil else { return }
        do { if let value = try await model.engine?.accountDeletionPreview() { preview = try model.decode(value) } }
        catch { model.report(error) }
    }
    private func request() async {
        guard let preview, let engine = model.engine, !working else { return }; let epoch = model.epoch
        working = true; model.activity(); defer { working = false }
        if requestID == nil { requestID = NativeApple.requestID() }
        guard let requestID else { return }
        do {
            let result = try await engine.requestAccountDeletion(digest: preview.digest, walletAccessReviewed: reviewedWallets, requestId: requestID)
            guard epoch == model.epoch else { return }; job = try model.decode(result)
        } catch { if epoch == model.epoch { await checkStatus(); model.report(error) } }
    }
}
