import SwiftUI

struct RootView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @Environment(\.openURL) private var openURL
    @State private var showApprovals = false
    @State private var showIncoming = false
    @State private var showGlobalSearch = false
    private var unreadMessages: Int { model.unreadMessagesCount }

    var body: some View {
        @Bindable var model = model
        @Bindable var connect = ConnectNavigation.shared
        @Bindable var channelNavigation = ChannelNavigation.shared
        VStack(spacing: 0) {
            if model.environment == "staging" {
                Text("Test environment · Separate accounts and test purchases").font(.footnote.weight(.semibold)).padding(8).frame(maxWidth: .infinity).background(.orange.opacity(0.12))
            }
            Group {
                if let failure = model.keychainPreparationFailure {
                    ContentUnavailableView {
                        Label("dMsg", systemImage: "lock.shield")
                    } description: {
                        Text(failure.message)
                    } actions: {
                        Button("Retry") { Task { await model.start(retrying: true) } }.disabled(model.opening)
                            .accessibilityIdentifier("keychain.retry")
                    }
                } else if model.unlocked {
                    TabView(selection: $model.selectedTab) {
                        VaultView().tabItem { Label(AppTab.vault.title, glyph: AppTab.vault.icon) }.tag(AppTab.vault)
                        if !model.localAccount { MessagesView().tabItem { Label(AppTab.messages.title, glyph: AppTab.messages.icon) }.tag(AppTab.messages).badge(unreadMessages) }
                        FilesView().tabItem { Label(AppTab.files.title, glyph: AppTab.files.icon) }.tag(AppTab.files)
                        Group { if model.localAccount { LocalAccountSettings() } else { AccountWorkspace() } }.tabItem { Label(AppTab.account.title, glyph: AppTab.account.icon) }.tag(AppTab.account)
                    }
                    .onChange(of: model.selectedTab) { _, _ in model.activity(); Task { await model.refreshSelectedTab() } }
                    .environment(\.openApprovals, { showApprovals = true })
                    .background {
                        Button { showGlobalSearch = true } label: { EmptyView() }
                            .keyboardShortcut("k", modifiers: .command)
                            .accessibilityHidden(true)
                    }
                    .sheet(isPresented: $showGlobalSearch) { GlobalSearchSheet() }
                    .sheet(isPresented: $showApprovals) { NavigationStack { ApprovalsView(showsDone: true) } }
                    .id(model.viewGeneration)
                } else if model.session?.state == "moved" { NavigationStack { MovedView() } }
                else { NavigationStack { AccessView() } }
            }.frame(maxWidth: .infinity, minHeight: 0, maxHeight: .infinity)
        }.frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .top)
        .modifier(WorkspaceOverlays())
        .background(TouchActivityProbe { model.activity() })
        .modifier(VaultEditorPresentation())
        .sheet(item: Binding(get: { model.unlocked ? model.mailEditor.active : nil }, set: { value in
            if value == nil, !model.concealed { model.mailEditor.close(model) }
        })) { composition in
            NavigationStack { EmailComposeSheet(composition: composition) }
        }
        .task(id: "mail-editor:\(model.unlocked):\(model.concealed):\(model.viewGeneration)") {
            if !model.localAccount { await model.mailEditor.load(model) }
        }
        .task(id: "vault-editor:\(model.unlocked):\(model.concealed):\(model.viewGeneration)") {
            await model.vaultEditing.load(model)
        }
        .sheet(item: $connect.pending) { link in NavigationStack { ConnectLandingView(link: link) } }
        .sheet(item: $model.reminderEntry) { entry in NavigationStack { RemindersView(entry: entry) } }
        .sheet(item: Binding(get: { model.unlocked ? channelNavigation.pending : nil }, set: { if model.unlocked { channelNavigation.pending = $0 } })) { invitation in
            NavigationStack { ConversationSetupView(invitation: invitation.value) { _ in model.selectedTab = .messages } }
        }
        .onChange(of: connect.pending) { _, _ in showApprovals = false; showIncoming = false }
        .sheet(isPresented: Binding(
            get: { showIncoming && !model.showingJoinAccount },
            set: { if !model.showingJoinAccount { showIncoming = $0 } }
        )) {
            NavigationStack { IncomingSharesView(showsDone: true) }
                .id(model.incomingSharesArrived)
                .opacity(model.unlocked ? 1 : 0)
                .allowsHitTesting(model.unlocked)
        }
        .sheet(isPresented: $model.showingJoinAccount) {
            NavigationStack {
                DesktopPairingView().toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Close") { model.showingJoinAccount = false } }
                }
            }
        }
        // Only one sheet shows at a time: close the reminder or browser request that asked to join.
        .onChange(of: model.showingJoinAccount) { _, joining in
            if joining { ConnectNavigation.shared.pending = nil; model.reminderEntry = nil }
        }
        .task { routeIntent() }
        .onChange(of: IntentNavigation.shared.destination) { _, _ in routeIntent() }
        .onChange(of: model.unlocked) { _, unlocked in if unlocked { routeIntent() } }
        .task(id: "\(model.epoch):\(scenePhase == .active && model.unlocked && !model.concealed)") {
            if scenePhase == .active && model.unlocked && !model.concealed { Task { await model.announceIncomingShares() } }
        }
        .onChange(of: model.incomingSharesArrived) { _, _ in model.selectedTab = .files; showIncoming = true }
        .onChange(of: model.epoch) { _, _ in
            if showIncoming { model.announcedShares.removeAll() }
            showApprovals = false; showIncoming = false; showGlobalSearch = false
        }
        .alert(
            model.appUpdates.prompt?.required == true ? String(localized: "Update required") : String(localized: "Update available"),
            isPresented: Binding(
                get: { model.unlocked && !model.concealed && model.cloudAccount && !model.showingJoinAccount && model.appUpdates.prompt != nil },
                set: { presented in if !presented { model.appUpdates.prompt = nil } }
            ),
            presenting: model.appUpdates.prompt
        ) { prompt in
            Button("Update") {
                model.acknowledgeAppUpdateOpen()
                openURL(prompt.storeURL)
            }
            Button("Later", role: .cancel) {
                model.dismissAppUpdatePrompt()
            }
        } message: { prompt in
            if prompt.required {
                Text(String(localized: "This version of dMsg is no longer supported. Update to version \(prompt.version) on the App Store."))
            } else {
                Text(String(localized: "dMsg \(prompt.version) is available on the App Store."))
            }
        }
    }
    private func routeIntent() {
        guard model.unlocked, let destination = IntentNavigation.shared.destination else { return }
        IntentNavigation.shared.destination = nil
        switch destination {
        case .vault: model.selectedTab = .vault
        case .messages: if !model.localAccount { model.selectedTab = .messages }
        case .files: model.selectedTab = .files
        case .approvals: model.selectedTab = .account; showApprovals = true
        case .imports: model.selectedTab = .files; showIncoming = true
        }
    }

}

/// Keep transient presentation state from rebuilding the workspace's navigation bindings.
private struct WorkspaceOverlays: ViewModifier {
    @Environment(SessionModel.self) private var model
    @State private var rootBottomInset: CGFloat = 0
    private var bottomInset: CGFloat { (model.overlay.noticeHosts.isEmpty ? rootBottomInset : model.overlay.screenBottomInset) + 8 }

    /// An in-app reminder rises from the bottom edge and leaves the same way.
    private func reminder(_ plan: ReminderPlan) -> some View {
        VStack {
            Spacer()
            HStack(alignment: .top, spacing: 12) {
                Image(systemName: plan.category == .security ? "shield" : "bell").foregroundStyle(Theme.forest)
                Text(plan.body).font(.callout).frame(maxWidth: .infinity, alignment: .leading)
                Button("Open") {
                    guard !model.concealed, model.notifications.presented?.id == plan.id else { return }
                    model.notifications.presented = nil
                    if !model.openWorkspaceReminder(account: plan.account, target: plan.target) {
                        model.reminderEntry = ReminderEntry(account: plan.account, target: plan.target)
                    }
                }
            }.padding(14).background(Theme.card, in: RoundedRectangle(cornerRadius: Theme.radius)).padding(.horizontal, 16).padding(.bottom, bottomInset)
        }.ignoresSafeArea(.all, edges: .bottom)
            .accessibilityIdentifier("notifications.toast")
            .task(id: plan.id) {
                try? await Task.sleep(for: .seconds(6))
                if !Task.isCancelled, model.notifications.presented?.id == plan.id { model.notifications.presented = nil }
            }
            .rising()
    }

    func body(content: Content) -> some View {
        let shown = model.concealed ? nil : model.notifications.presented
        ZStack {
            content
            ZStack {
                if let plan = shown {
                    reminder(plan)
                }
            }.arrivals(of: shown?.id).allowsHitTesting(shown != nil).accessibilityHidden(shown == nil)
        }
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.bottom } action: { rootBottomInset = $0 }
        .overlay(alignment: .bottom) {
            Group {
                WorkspaceFeedback(bottomInset: bottomInset)
                if model.overlay.noticeHosts.isEmpty { TransientNotice().padding(.bottom, bottomInset) }
            }.ignoresSafeArea(.all, edges: .bottom)
        }
        .accessibilityHidden(model.concealed)
        .overlay {
            if model.concealed {
                Theme.paper.ignoresSafeArea()
                Image(systemName: "lock.shield").font(.largeTitle).foregroundStyle(Theme.forest)
                    .accessibilityLabel("Private workspace hidden").accessibilityIdentifier("workspace.privacy-shield")
            }
        }
        .workspaceAlert(presenting: model.overlay.noticeHosts.isEmpty)
    }
}

private struct LocalAccountSettings: View {
    @Environment(SessionModel.self) private var model

    var body: some View {
        NavigationStack {
            List {
                Section("Saved on this device") {
                    NavigationLink { AccountsView() } label: {
                        Label("Switch account", glyph: .account)
                    }.accessibilityIdentifier("account.switch")
                    Button("Lock workspace", systemImage: "lock") { Task { await model.lock() } }
                        .accessibilityIdentifier("account.lock")
                }
                Section {
                    NavigationLink { LocalAccountRemovalView() } label: {
                        Label("Remove local data", systemImage: "trash").foregroundStyle(.red)
                    }.accessibilityIdentifier("account.local-data")
                }
            }.privateScreen().navigationTitle("Local account")
        }
    }
}

/// On a wide screen the account's pages open beside its list.
private struct AccountWorkspace: View {
    @Environment(\.horizontalSizeClass) private var sizeClass
    /// The account lives in the sidebar, so portrait iPads show it instead of the bare placeholder.
    @State private var columns = NavigationSplitViewVisibility.all

    var body: some View {
        if sizeClass == .compact { NavigationStack { AccountView() } }
        else {
            NavigationSplitView(columnVisibility: $columns) { AccountView(inSplitView: true) } detail: {
                ContentUnavailableView("Account", image: AppGlyph.account.assetName)
            }.navigationSplitViewStyle(.balanced)
        }
    }
}

private struct ApprovalActionKey: EnvironmentKey { static let defaultValue: @MainActor () -> Void = {} }
extension EnvironmentValues {
    var openApprovals: @MainActor () -> Void {
        get { self[ApprovalActionKey.self] }
        set { self[ApprovalActionKey.self] = newValue }
    }
}

/// One toolbar entry for what waits on the person: approvals, other to-dos and sync.
/// Its place never changes, so status transitions do not move the toolbar.
struct ActivityButton: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.openApprovals) private var openApprovals
    @State private var showingStatus = false

    var body: some View {
        TimelineView(.periodic(from: .now, by: 30)) { timeline in
            let status = WorkspaceStatus.current(model, at: timeline.date)
            let approvals = model.session?.approvalsWaiting ?? 0
            let accountCounts = model.notifications.status?.accounts.first(where: { $0.account == model.session?.account })?.counts
            let reminderCount = accountCounts?.actionable ?? 0
            let decisions = approvals > 0 || reminderCount > 0 || accountCounts?.unverified == true
            let syncFirst = !model.localAccount && status != nil && (status?.urgent == true || !decisions)
            Menu {
                if syncFirst { syncEntry(status) }
                if approvals > 0 || reminderCount == 0 { approvalEntry(approvals) }
                if !model.localAccount { Button { model.reminderEntry = ReminderEntry(account: model.session?.account) } label: {
                    Text(NoticeCopy.text("noticeTitle"))
                    if reminderCount > 0 { Text(reminderCount.formatted()) }
                    Image(systemName: "clock")
                }.accessibilityIdentifier("reminders.open") }
                if approvals == 0 && reminderCount > 0 { approvalEntry(approvals) }
                if !syncFirst && !model.localAccount { syncEntry(status) }
            } label: {
                Image(systemName: syncFirst ? status?.symbol ?? "bell" : "bell")
                    .foregroundStyle(status?.urgent == true ? .orange : Theme.forest)
                    .frame(minWidth: 44, minHeight: 44)
                    .overlay(alignment: .topTrailing) {
                        if decisions { Circle().fill(.orange).frame(width: 7, height: 7).padding(.top, 8).accessibilityHidden(true) }
                    }
            }.accessibilityLabel(syncFirst ? status?.title ?? "Activity" : "Activity")
                .accessibilityValue([
                    approvals > 0 ? String(localized: "Approvals") + " " + approvals.formatted() : nil,
                    reminderCount > 0 ? NoticeCopy.text("noticeTitle") + " " + reminderCount.formatted() : nil
                ].compactMap { $0 }.joined(separator: ", "))
                .accessibilityIdentifier("activity.open")
        }.sheet(isPresented: $showingStatus) { NavigationStack { WorkspaceStatusView() } }
    }
    private func approvalEntry(_ count: UInt64) -> some View {
        Button(action: openApprovals) {
            Text("Approvals")
            if count > 0 { Text(count.formatted()) }
            AppGlyph.approvals.image
        }.accessibilityIdentifier("approvals.open")
    }

    private func syncEntry(_ status: WorkspaceStatus?) -> some View {
        Button { showingStatus = true } label: {
            Text(status?.title ?? "Account synchronization")
            if let count = status?.count, count > 0 { Text(count.formatted()) }
            Image(systemName: status?.symbol ?? "arrow.triangle.2.circlepath")
        }.accessibilityIdentifier("workspace.status")
    }

}

struct ReminderButton: View {
    @Environment(SessionModel.self) private var model
    var body: some View {
        Button { model.reminderEntry = ReminderEntry(account: model.session?.account) } label: {
            Label(NoticeCopy.text("noticeTitle"), systemImage: "clock")
                .overlay(alignment: .topTrailing) {
                    if model.notifications.status?.hasReminders(for: model.session?.account) == true {
                        Circle().fill(.orange).frame(width: 7, height: 7)
                    }
                }
        }.accessibilityIdentifier("reminders.open")
    }
}

struct AccessView: View {
    @Environment(SessionModel.self) private var model
    @State private var signingIn = false
    @State private var initializationIsSlow = false
    @State private var copies: [MovedCopy] = []
    private var fastUnlock: Bool { model.canUnlockWorkspace }
    private var needsSetup: Bool { !model.signingIntoAnotherAccount && model.needsAccountSetup }
    private var needsAuthorization: Bool { !model.signingIntoAnotherAccount && !needsSetup && (model.session?.state == "pairing_required" || model.session?.state == "root_required") }
    private var resumingSetup: Bool { model.session?.setupPending == true }
    private var guidance: String {
        if model.signingIntoAnotherAccount {
            return String(localized: "Use a login already linked to the account you want to open.")
        }
        if model.initializingAccount {
            return initializationIsSlow
                ? String(localized: "The network is taking longer than usual. Still waiting for confirmation; your setup progress is kept.")
                : String(localized: "Setting up your encrypted workspace. Please keep dMsg open.")
        }
        if needsSetup {
            return resumingSetup
                ? String(localized: "Create your encrypted workspace to start saving passwords, notes and files.")
                : String(localized: "Scan or paste an invitation from an authorized device.")
        }
        if model.session?.state == "root_required" { return String(localized: "Approved. Preparing your vault…") }
        if needsAuthorization {
            return String(localized: "To use your existing account on this iPhone, approve this device from one of your authorized devices.")
        }
        if model.session?.account != nil {
            return fastUnlock
                ? String(localized: "Use system authentication to unlock the encrypted workspace on this iPhone.")
                : String(localized: "Sign in again to unlock your encrypted workspace on this iPhone.")
        }
        return String(localized: "You can start on this device without signing in.")
    }

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 28) {
                // The mark, greeting and whose workspace this is sit centred, as on Android.
                VStack(spacing: 16) {
                    Image("BrandMark").resizable().scaledToFit().frame(width: 64, height: 64).accessibilityHidden(true)
                    Text(LocalizedStringKey(model.signingIntoAnotherAccount ? "Sign in to another account" : needsSetup || model.session?.account == nil ? "Keep what matters private." : "Welcome back."))
                        .font(.largeTitle.bold()).fixedSize(horizontal: false, vertical: true)
                    if needsSetup {
                        Text(guidance).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                            .accessibilityIdentifier("login.setup-guidance")
                    } else if returning, let account = model.session?.account {
                        returningAccount(account)
                    } else {
                        Text("Sync your post-quantum vault, encrypted email and contacts across devices you authorize. Local files stay on this device until you back them up or share a copy.")
                            .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    }
                }.multilineTextAlignment(.center).frame(maxWidth: .infinity)
                VStack(spacing: 12) {
                    // One filled action: unlocking for a returning account, otherwise opening an existing one.
                    if fastUnlock {
                        Button { Task {
                            await model.fastUnlock()
                        } } label: {
                            AccessActionLabel(Biometry.unlockTitle, symbol: "lock.open", working: model.unlocking)
                        }.modifier(AccessActionStyle(prominent: true)).accessibilityIdentifier("login.unlock")
                    }
                    if !needsAuthorization && model.session?.setupPending != true {
                        Button { model.showingJoinAccount = true } label: {
                            AccessActionLabel("Open an existing account", symbol: "person.crop.circle")
                        }.modifier(AccessActionStyle(prominent: !fastUnlock && (needsSetup || model.session?.account == nil)))
                            .accessibilityIdentifier("login.join")
                    }
                    if needsSetup {
                        Button { Task { await model.initializeAccount() } } label: {
                            AccessActionLabel(model.initializingAccount ? "Preparing your workspace…" : resumingSetup ? "Get started" : "Create a separate account", symbol: "arrow.forward", working: model.initializingAccount)
                        }.modifier(AccessActionStyle(prominent: resumingSetup))
                            .accessibilityIdentifier("login.initialize")
                    } else if needsAuthorization {
                        NavigationLink { PairView() } label: {
                            AccessActionLabel(model.session?.state == "root_required" ? "Check authorization" : "Authorize this device", symbol: "checkmark.shield")
                        }.modifier(AccessActionStyle(prominent: !fastUnlock)).accessibilityIdentifier("login.authorize")
                        if model.session?.state == "pairing_required" {
                            NavigationLink { SuccessionRequestView() } label: {
                                AccessActionLabel("Replace a device", symbol: "arrow.left.arrow.right")
                            }.modifier(AccessActionStyle(prominent: false)).accessibilityIdentifier("login.succession")
                        }
                    }
                    if model.session?.state == "logged_out" {
                        Button { Task { await model.openLocalAccount() } } label: { AccessActionLabel("Use only on this device", symbol: "lock") }
                            .modifier(AccessActionStyle(prominent: false)).accessibilityIdentifier("login.local")
                    }
                    if model.localAccount {
                        NavigationLink("Accounts") { AccountsView() }
                    } else if !needsSetup { signInActions }
                }.disabled(model.busy)
                // A pending authorization is a step to wait for; elsewhere the guidance is a plain note,
                // and the unlock button already says what a returning account does.
                if needsAuthorization { NoticeBar(text: guidance) }
                else if !needsSetup && !(returning && fastUnlock) {
                    Text(guidance).font(.footnote).foregroundStyle(.secondary).multilineTextAlignment(.center)
                        .fixedSize(horizontal: false, vertical: true).frame(maxWidth: .infinity)
                }
                MovedCopiesSection(copies: copies) { await loadCopies() }
                AccessFooter()
            }.padding(24).frame(maxWidth: 520).frame(maxWidth: .infinity)
        }.frame(maxWidth: .infinity).background(Theme.paper).navigationTitle("dMsg")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    if model.signingIntoAnotherAccount {
                        Button("Cancel") { model.signingIntoAnotherAccount = false }
                            .disabled(model.busy).accessibilityIdentifier("login.cancel-account")
                    }
                }
                ToolbarItem(placement: .primaryAction) {
                    if needsSetup {
                        Button("Switch account") { model.signingIntoAnotherAccount = true }
                            .disabled(model.busy).accessibilityIdentifier("login.switch-account")
                    } else if model.notifications.status?.hasReminders(for: model.session?.account) == true {
                        ReminderButton()
                    }
                }
            }
            .task(id: model.session?.generation) { await loadCopies() }
            .task(id: model.initializingAccount) {
                initializationIsSlow = false
                guard model.initializingAccount else { return }
                do { try await Task.sleep(for: .seconds(15)) } catch { return }
                guard model.initializingAccount, !Task.isCancelled else { return }
                initializationIsSlow = true
            }
    }

    private var returning: Bool { model.session?.account != nil && !needsSetup && !model.signingIntoAnotherAccount }

    private func returningAccount(_ account: String) -> some View {
        let identity = model.accountIdentities[account]
        return HStack(spacing: 12) {
            Avatar(identity?.name ?? account, seed: account, image: identity?.avatar.flatMap(UIImage.init(data:)))
            if let name = identity?.name { Text(name).font(.title3.weight(.semibold)).lineLimit(1) }
            else { Text(account).font(.body.monospaced()).lineLimit(1).truncationMode(.middle).frame(maxWidth: 240) }
        }.accessibilityElement(children: .combine).accessibilityIdentifier("login.account")
    }

    @ViewBuilder private var signInActions: some View {
        if model.session?.passkeyAvailable == true {
            let welcome = model.session?.account == nil && !model.signingIntoAnotherAccount
            if welcome {
                NavigationLink { PasskeyAccessView(intent: .create) } label: {
                    AccessActionLabel("Create a separate account", symbol: "person.crop.circle.badge.plus")
                }.modifier(AccessActionStyle(prominent: false)).disabled(model.engine == nil && !model.uiTesting)
                    .accessibilityIdentifier("login.new-workspace")
            }
            NavigationLink { PasskeyAccessView(intent: welcome ? .existing : .choose) } label: {
                AccessActionLabel("Continue with a passkey", symbol: "key")
            }.modifier(AccessActionStyle(prominent: !welcome && !fastUnlock && !needsAuthorization, quiet: fastUnlock || needsAuthorization))
                .disabled(model.engine == nil && !model.uiTesting).accessibilityIdentifier("login.start")
            Button { Task { await model.login(usingInternetIdentity: true) } } label: {
                AccessActionLabel("Continue with Internet Identity", symbol: "person.crop.circle")
            }.modifier(AccessActionStyle(prominent: false, quiet: true)).accessibilityIdentifier("login.ii")
        } else {
            Button { Task {
                signingIn = true; defer { signingIn = false }
                await model.login(usingInternetIdentity: true)
            } } label: {
                AccessActionLabel("Continue with Internet Identity", symbol: "person.crop.circle", working: signingIn)
            }.modifier(AccessActionStyle(prominent: !fastUnlock && !needsAuthorization, quiet: fastUnlock || needsAuthorization))
                .disabled(model.engine == nil && !model.uiTesting).accessibilityIdentifier("login.start")
        }
    }

    private func loadCopies() async {
        guard let engine = model.engine else { return }
        do { copies = try model.decode(try await engine.movedCopies()) }
        catch { model.report(error) }
    }
}

private struct PasskeyAccessView: View {
    enum Intent { case create, existing, choose }
    let intent: Intent
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var creating = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                if intent != .create {
                    Text("Use an existing passkey").font(.title.bold()).fixedSize(horizontal: false, vertical: true)
                    Text("Use a login already linked to the account you want to open.")
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    Button { Task { await model.login() } } label: {
                        AccessActionLabel("Continue with a passkey", symbol: "key", working: model.busy && !creating)
                    }.modifier(AccessActionStyle(prominent: true)).accessibilityIdentifier("passkey.login")
                    if model.canResetPasskeySessions {
                        Button { Task { await model.login(passkeyOperation: .resetSessions) } } label: {
                            AccessActionLabel("Sign out this passkey’s devices and continue", symbol: "rectangle.portrait.and.arrow.right")
                        }.modifier(AccessActionStyle(prominent: false, quiet: true)).accessibilityIdentifier("login.reset-devices")
                    }
                    if intent == .existing {
                        Text("To use your existing account on this iPhone, approve this device from one of your authorized devices.")
                            .font(.footnote).foregroundStyle(.secondary)
                    }
                }
                if intent != .existing {
                    if intent == .choose { Divider() }
                    Text("Create a passkey").font(intent == .create ? .title.bold() : .headline)
                    Text("Each new passkey creates a separate login identity. To add one to your current account, use Add a passkey login in account security.")
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                    Button { Task {
                        creating = true; defer { creating = false }
                        await model.login(passkeyOperation: .register)
                    } } label: {
                        AccessActionLabel("Create a passkey", symbol: "person.crop.circle.badge.plus", working: creating)
                    }.modifier(AccessActionStyle(prominent: intent == .create)).accessibilityIdentifier("login.create-passkey")
                }
            }.disabled(model.busy || (model.engine == nil && !model.uiTesting))
                .padding(24).frame(maxWidth: 520).frame(maxWidth: .infinity)
        }.background(Theme.paper).navigationTitle(intent == .create ? "Set up a new workspace" : intent == .existing ? "Open an existing account" : "Continue with a passkey").navigationBarTitleDisplayMode(.inline)
            .navigationBarBackButtonHidden(model.busy)
            .onChange(of: model.session?.generation) { _, _ in
                if model.session?.state == "no_account" || model.session?.state == "pairing_required" || model.session?.state == "root_required" { dismiss() }
            }
            .onChange(of: model.session?.passkeyAvailable) { _, available in
                if available != true { dismiss() }
            }
    }
}

/// A workspace copied here from another iPhone never acts as the old device.
/// Setting it aside keeps it, read-only, for import and makes this iPhone a
/// new device of the account.
struct MovedView: View {
    @Environment(SessionModel.self) private var model
    @State private var working = false

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 24) {
                VStack(alignment: .leading, spacing: 16) {
                    Image(systemName: "iphone").font(.largeTitle).foregroundStyle(Theme.forest).accessibilityHidden(true)
                    Text("Workspace copied from another iPhone").font(.title.bold()).fixedSize(horizontal: false, vertical: true)
                    Text("This workspace was made on another iPhone and copied here, for example by a restored backup or a device transfer. To protect your account it never acts as the old device: it does not unlock here, and nothing in it is erased.")
                        .foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                }
                Button { Task { await setAside() } } label: {
                    AccessActionLabel("Set up this iPhone as a new device", symbol: "iphone", working: working)
                }.modifier(AccessActionStyle(prominent: true)).disabled(working || model.busy).accessibilityIdentifier("moved.setAside")
                NoticeBar(text: String(localized: "The copy stays on this iPhone, read-only, for importing. This iPhone then joins your account as a new device: sign in, then approve it from another device or recover the account. The old iPhone keeps working."))
                Text("To replace the old iPhone instead, set the copy aside and sign in, then choose Replace the old iPhone on the copy; once this iPhone has joined, import the copy's files in Devices.")
                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }.padding(24).frame(maxWidth: 520).frame(maxWidth: .infinity)
        }.frame(maxWidth: .infinity).background(Theme.paper).navigationTitle("dMsg")
            .navigationBarTitleDisplayMode(.inline)
    }

    private func setAside() async {
        working = true; defer { working = false }
        do { _ = try await model.engine?.setAsideMoved(); await model.updateSession() }
        catch { model.report(error) }
    }
}

/// The copies set aside on this iPhone, kept for import until deleted. A
/// copy of this account's administrator device can approve this iPhone in
/// its place before it joins.
private struct MovedCopiesSection: View {
    let copies: [MovedCopy]
    let reload: @MainActor () async -> Void
    @Environment(SessionModel.self) private var model
    @State private var deleting: MovedCopy?
    @State private var working = false
    @State private var request: ApprovalView?

    var body: some View {
        if !copies.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                Text("Copies from other iPhones").font(.headline)
                Text("Read-only copies kept for importing. Deleting one does not affect the old iPhone or your account.")
                    .font(.footnote).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                ForEach(copies) { copy in
                    HStack(spacing: 12) {
                        VStack(alignment: .leading, spacing: 2) {
                            if let account = copy.account { Text(verbatim: account).font(.footnote.monospaced()) }
                            Text(verbatim: String(copy.deviceId.prefix(8))).font(.footnote.monospaced()).foregroundStyle(.secondary)
                            Text(Date(timeIntervalSince1970: TimeInterval(copy.movedAt) / 1000), style: .date).font(.footnote).foregroundStyle(.secondary)
                        }
                        Spacer()
                        VStack(alignment: .trailing, spacing: 8) {
                            if copy.account != nil && copy.account == model.session?.account && model.session?.state == "pairing_required" {
                                Button("Replace the old iPhone") { Task { await replace(copy) } }
                                    .disabled(working).accessibilityIdentifier("moved.replace")
                            }
                            Button("Delete copy", role: .destructive) { deleting = copy }.accessibilityIdentifier("moved.delete")
                                .confirmationDialog("Delete copy", isPresented: $deleting.holds(\.id, copy.id)) {
                                    Button("Delete copy", role: .destructive) { Task { await discard(copy) } }
                                    Button("Cancel", role: .cancel) { deleting = nil }
                                } message: { Text("Anything that exists only in this copy, such as files that were never backed up, is lost for good.") }
                        }
                    }
                }
            }
            .navigationDestination(isPresented: Binding(get: { request != nil }, set: { if !$0 { request = nil } })) {
                if let request { ApprovalDetailView(request: request) }
            }
        }
    }

    /// The copy's device approves this iPhone as its successor, once the person approves here.
    private func replace(_ copy: MovedCopy) async {
        guard let engine = model.engine, !working else { return }
        working = true; defer { working = false }
        do { request = try model.decode(try await engine.movedApproveSuccessor(id: copy.id)) }
        catch { model.report(error) }
    }

    private func discard(_ copy: MovedCopy) async {
        deleting = nil
        do { _ = try await model.engine?.discardMoved(id: copy.id) }
        catch { model.report(error) }
        await reload()
    }
}

private struct AccessFooter: View {
    var body: some View {
        ViewThatFits(in: .horizontal) {
            HStack(spacing: 24) { links }.fixedSize(horizontal: true, vertical: false)
            VStack(spacing: 0) { links }
        }.font(.footnote).multilineTextAlignment(.center).frame(maxWidth: .infinity)
    }

    @ViewBuilder private var links: some View {
        LanguageSettingsLink().frame(minHeight: 44)
        NavigationLink(NoticeCopy.text("noticeSettings")) { NotificationSettingsView() }
            .frame(minHeight: 44).accessibilityIdentifier("access.notifications")
        NavigationLink("Privacy policy") { PrivacyPolicyView() }
            .frame(minHeight: 44).accessibilityIdentifier("access.privacy")
    }
}

private struct AccessActionLabel: View {
    let title: LocalizedStringKey
    let symbol: String
    var working = false

    init(_ title: LocalizedStringKey, symbol: String, working: Bool = false) {
        self.title = title; self.symbol = symbol; self.working = working
    }

    var body: some View {
        HStack(spacing: 10) {
            if working { ProgressView().accessibilityHidden(true) }
            else { Image(systemName: symbol).accessibilityHidden(true) }
            Text(title).multilineTextAlignment(.center).fixedSize(horizontal: false, vertical: true)
        }.font(.body.weight(.semibold)).frame(maxWidth: .infinity, minHeight: 28).padding(.vertical, 4)
    }
}

private struct AccessActionStyle: ViewModifier {
    @Environment(\.isEnabled) private var isEnabled
    let prominent: Bool
    var quiet = false

    @ViewBuilder
    func body(content: Content) -> some View {
        Group {
            if prominent { content.buttonStyle(.borderedProminent).foregroundStyle(isEnabled ? Theme.paper : Color.primary) }
            else if quiet { content.buttonStyle(.borderless) }
            else { content.buttonStyle(.bordered) }
        }.controlSize(.large).buttonBorderShape(.roundedRectangle(radius: 16))
    }
}
