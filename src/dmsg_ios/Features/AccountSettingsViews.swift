import SwiftUI

struct SyncSettingsView: View {
    @Environment(SessionModel.self) private var model
    @State private var local: LocalOnly?

    var body: some View {
        Form {
            Section {
                Toggle("Automatic foreground sync", isOn: Binding(get: { model.automaticSyncEnabled }, set: { model.setAutomaticSync($0) }))
                ContentSyncStatusView()
                SettingsAction(LocalizedStringKey(model.synchronizing ? "Syncing…" : "Sync now"), systemImage: "arrow.triangle.2.circlepath") {
                    Task { await model.synchronize(); local = await LocalOnly.load(model) }
                }.disabled(model.busy || model.syncCoolingDown).accessibilityIdentifier("account.sync")
            } footer: {
                Text("Sync checks account content and cloud backups. Open channels or the inbox to receive messages; restore files separately.")
            }
            LocalOnlySection(value: local, always: true)
            Section("Cloud backups") {
                NavigationLink("Cloud backups") { List { CloudBackupSection() }.privateScreen().navigationTitle("Cloud backups").task { await model.loadCloudBackups(refresh: true) } }
                if model.loadingCloudBackups { ProgressView() }
                else if model.cloudBackupsFailed { NoticeBar(text: String(localized: "Cloud backup list could not be refreshed. Retry in Files.")) }
                else if model.cloudBackupsKnown {
                    LabeledContent("Backups found", value: model.cloudBackups.count.formatted())
                }
            }
        }.privateScreen().navigationTitle("Account synchronization")
            .task { local = await LocalOnly.load(model) }
    }
}

struct AdvancedAccountView: View {
    var body: some View {
        List {
            NavigationLink { AgentsView() } label: { Label("Agents", glyph: .agents) }
            NavigationLink { BrowserConnectionsView() } label: { Label("Connected browsers", glyph: .browser) }
            NavigationLink { HardwareSecurityView() } label: { Label("Hardware security", systemImage: "cpu") }.accessibilityIdentifier("account.hardware")
            NavigationLink { SecretActivityView() } label: { Label("Activity on this device", glyph: .audit) }
            NavigationLink { DisplayCacheView() } label: { Label("Cached data", systemImage: "internaldrive") }.accessibilityIdentifier("account.cache")
        }.privateScreen().navigationTitle("Advanced")
    }
}

struct AboutDMsgView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.openURL) private var openURL

    var body: some View {
        List {
            Section {
                Text("Post-quantum end-to-end encrypted private workspace").font(.headline)
                    .accessibilityIdentifier("about.positioning")
                Text("Keep passwords, keys, notes and contacts in your post-quantum vault. Exchange encrypted email verified against ICP keys, share files by expiring link, and collect browser uploads from anyone on Plus or above.")
                    .foregroundStyle(.secondary)
                Text("A product of ICPanda DAO.").font(.footnote).foregroundStyle(.secondary)
                Link("See how dMsg works", destination: URL(string: "https://dmsg.net/")!)
                    .accessibilityIdentifier("about.website")
                Link("See who controls the rules", destination: URL(string: "https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai")!)
                    .accessibilityIdentifier("about.governance")
            } footer: {
                Text("A proposal the DAO adopts can upgrade the on-chain code, so governance is part of what you trust. The apps and the cloud service are released and operated outside that vote.")
            }
            Section {
                LabeledContent("Version", value: "\(Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "") (\(Bundle.main.object(forInfoDictionaryKey: "CFBundleVersion") as? String ?? ""))")
                if let update = model.appUpdates.update {
                    if update.required {
                        NoticeBar(text: String(localized: "This version of dMsg is no longer supported. Update to version \(update.version) on the App Store."))
                    }
                    Button {
                        model.acknowledgeAppUpdateOpen()
                        openURL(update.storeURL)
                    } label: {
                        Label(String(localized: "Update to \(update.version)"), systemImage: "arrow.down.circle")
                    }.accessibilityIdentifier("about.update-store")
                }
                Button {
                    model.checkAppUpdateManually()
                } label: {
                    HStack {
                        Label(model.appUpdates.checking ? String(localized: "Checking for updates…") : String(localized: "Check for updates"), systemImage: "arrow.triangle.2.circlepath")
                        if model.appUpdates.checking {
                            Spacer()
                            ProgressView().controlSize(.small).accessibilityHidden(true)
                        }
                    }
                }.disabled(model.appUpdates.checking).accessibilityIdentifier("about.check-updates")
                NavigationLink("Privacy policy") { PrivacyPolicyView() }
                Link("Terms of service", destination: URL(string: "https://dmsg.net/_/terms")!)
                Link("Contact support", destination: URL(string: "https://dmsg.net/_/support")!)
            } footer: {
                if model.appUpdates.checkFailed {
                    Text("Could not check for updates.")
                } else if model.appUpdates.state == .upToDate {
                    Text("You are using the latest version.")
                } else if let update = model.appUpdates.update, !update.required {
                    Text(String(localized: "dMsg \(update.version) is available on the App Store."))
                }
            }
        }.privateScreen().navigationTitle("About dMsg")
    }
}

struct LocalAccountRemovalView: View {
    @Environment(SessionModel.self) private var model
    @State private var local: LocalOnly?
    @State private var counts: [String: Int]?
    @State private var working = false
    @State private var confirming = false

    var body: some View {
        Form {
            if model.localAccount {
                Text("Saved on this device")
                if let counts {
                    LabeledContent("Vault", value: (counts["vault"] ?? 0).formatted())
                    LabeledContent("Files", value: (counts["files"] ?? 0).formatted())
                }
            } else { Text("Remove this device's encrypted workspace and saved login. Your service account and other devices remain available. Unsynced changes and files without a backup will be lost.") }
            LocalOnlySection(value: local, always: true)
            if local == nil { SettingsAction("Retry") { Task { local = await LocalOnly.load(model) } } }
            SettingsAction("Remove this account's local data", role: .destructive) { confirming = true }
                .disabled(working || local == nil || (model.localAccount && counts == nil)).accessibilityIdentifier("account.remove-local")
                .confirmationDialog("Remove this account's data from this device?", isPresented: $confirming) {
                    Button("Remove local data", role: .destructive) { Task {
                        guard !working else { return }; working = true
                        await model.removeLocalAccount(); working = false
                    } }
                } message: { Text("Anything that exists only in this copy, such as files that were never backed up, is lost for good.") }
            if working { ProgressView() }
        }.privateScreen().navigationTitle("Remove local data")
            .task {
                local = await LocalOnly.load(model)
                if model.localAccount, let engine = model.engine {
                    do { counts = try model.decode(try await engine.localAccountCounts()) } catch { model.report(error) }
                }
            }
    }
}
