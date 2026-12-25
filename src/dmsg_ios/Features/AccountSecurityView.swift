import SwiftUI
@preconcurrency import DMsgCore

enum AccountSecurityPage { case overview, logins, recovery }

/// The overview holds what people change often; logins and recovery policy
/// each have their own page, sharing this view's loading and review flow.
struct AccountSecurityView: View {
    var page = AccountSecurityPage.overview
    @Environment(SessionModel.self) private var model
    @Environment(\.isPresented) private var isPresented
    @State private var visible = true
    @State private var display = DisplayLoad()
    @State private var deviceDisplay = DisplayLoad()
    @State private var security: SecurityInfo?
    @State private var request: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    @State private var token = ""
    @State private var delay = 3
    @State private var recoveryEnabled = false
    @State private var contentRecovery = "none"
    @State private var pqLock = false
    @State private var generatedKit: (card: GeneratedPqKit, qr: UIImage?)?
    @State private var kitVerifyInput = ""
    @State private var kitVerified = false
    @State private var actionBusy = false
    @State private var bindingInternetIdentity = false
    @State private var resettingPasskey = false
    @State private var passkeyBinding = PasskeyBinding()
    @State private var passkeyChoices = false
    #if DEBUG
    @State private var fixtureCompletions = 0
    #endif
    private var busy: Bool { actionBusy || passkeyBinding.working }
    @State private var settingUp = false
    @State private var canManage: Bool?
    @State private var permissionFailed = false
    @State private var scope: UInt64 = 0
    struct Draft: Codable { let token: String; let delay: Int; let enabled: Bool; var contentRecovery: String = "none"; var pqLock: Bool = false }
    struct GeneratedPqKit: Decodable { let kitId: String; let suite: String; let rkPub: String; let digest: String; let cardText: String }
    struct PqInfo: Decodable {
        let pqLock: Bool
        let pqRootStrict: Bool
        let pqSinceGeneration: UInt64?
        let contentRecovery: String
        let offlineKitId: String?
        let offlineRkPub: String?
        let offlineRecoveryReady: Bool
        let rootSuite: String?
        let allVaultDevicesPq: Bool
        let devicesWithoutPq: UInt64
    }
    private var currentContentRecovery: String {
        security?.pq?.contentRecovery ?? (security?.recoveryEnabled == true ? "vetkd_classic" : "none")
    }
    private var currentPqLock: Bool { security?.pq?.pqLock ?? false }
    private var keepingExistingKit: Bool {
        contentRecovery == "offline_pq_kit" && generatedKit == nil && currentContentRecovery == "offline_pq_kit"
            && security?.pq?.offlineKitId != nil && security?.pq?.offlineRkPub != nil
    }
    private var kitReady: Bool {
        contentRecovery != "offline_pq_kit" || keepingExistingKit || (generatedKit != nil && kitVerified)
    }
    private var recoveryDirty: Bool {
        guard let security else { return false }
        return recoveryEnabled != security.recoveryEnabled
            || (recoveryEnabled && delay != Int(security.recoveryDelayMs / 86_400_000))
            || contentRecovery != currentContentRecovery
            || pqLock != currentPqLock
            || (contentRecovery == "offline_pq_kit" && generatedKit != nil)
    }
    private var dirty: Bool { !token.isEmpty || recoveryDirty }
    struct Login: Decodable, Identifiable { let principal: String; let current: Bool; var id: String { principal } }
    struct SecurityInfo: Decodable { let logins: [Login]; let recoveryDelayMs: UInt64; let recoveryEnabled: Bool; let recoveryUpdating: Bool; var pq: PqInfo? = nil }
    var body: some View {
        Form {
            if page == .overview { overview }
            DisplayLoadStatus(state: display) { Task { await load(force: true) } }
            if page != .overview {
                if security != nil && canManage == false { NoticeBar(text: String(localized: "An administrator device is required to change account security.")) }
                SettingsLoadStatus(loading: security != nil && canManage == nil && !permissionFailed, failed: permissionFailed) { Task { await load(force: true) } }
            }
            if page == .logins { logins }
            if page == .recovery { recoveryPolicy }
            if page == .overview {
                Section {
                    NavigationLink("Account recovery") { RecoveryView() }.accessibilityIdentifier("security.recovery")
                    NavigationLink("Remove local data") { LocalAccountRemovalView() }.accessibilityIdentifier("account.local-data")
                    NavigationLink("Delete account") { AccountDeletionView() }.foregroundStyle(.red).accessibilityIdentifier("account.delete")
                }
            }
            if actionBusy && !bindingInternetIdentity && !resettingPasskey { ProgressView() }
        }.privateScreen().onAppear { visible = true }.navigationTitle(title).confirmLeavingDraft(dirty)
            .task(id: model.contentRevision) { scope = model.viewGeneration; await load(force: true) }
            .refreshable { await load(force: true) }
            .approvalDestination($request, receipts: receipts, model: model)
            .navigationDestination(isPresented: $settingUp) { NotificationSettingsView() }
            .onChange(of: model.concealed) { _, concealed in
                if concealed { clearGeneratedKit() }
            }
            .onChange(of: model.epoch) { _, _ in
                clearGeneratedKit()
            }
            .onDisappear {
                visible = false
                if dirty {
                    model.keepFormDraft("security", value: Draft(token: token, delay: delay, enabled: recoveryEnabled, contentRecovery: contentRecovery, pqLock: pqLock), generation: scope)
                }
                if !isPresented {
                    clearGeneratedKit()
                }
                if passkeyBinding.working || passkeyBinding.hasPending || bindingInternetIdentity || resettingPasskey {
                    model.passkeyLogin.cancel(); model.webLogin.cancel(); model.engine?.cancelLogin()
                    passkeyBinding.cancel()
                }
            }
            .onChange(of: model.session?.generation) {
                // The core binds the attempt to the session it began in. After a
                // background pause or lock, offer the saved passkey instead of Continue.
                if passkeyBinding.hasPending && !passkeyBinding.working { passkeyBinding.cancel(); model.engine?.cancelLogin() }
            }
    }
    private var title: LocalizedStringKey {
        switch page {
        case .overview: "Account security"
        case .logins: "Login identities"
        case .recovery: "On-chain recovery"
        }
    }

    @ViewBuilder private var overview: some View {
        @Bindable var model = model
        Section {
            Toggle(Biometry.quickUnlockTitle, isOn: Binding(get: { model.session?.fastUnlock ?? false }, set: { enabled in Task { await model.setFastUnlock(enabled: enabled) } })).disabled(model.busy)
        } header: { Text("Privacy") } footer: {
            Text("Device authentication unlocks local content even after your Internet Identity login expires.")
        }
        Section {
            Toggle("Lock immediately in background", isOn: $model.immediateBackgroundLock)
        } footer: { Text("Otherwise, dMsg locks after 3 minutes away. Device lock always locks your workspace immediately.") }
        Section {
            NavigationLink("Hardware security") { HardwareSecurityView() }.accessibilityIdentifier("account.hardware")
            NavigationLink("Login identities") { AccountSecurityView(page: .logins) }.accessibilityIdentifier("security.logins")
        }
        Section { NotificationSetupPrompt { settingUp = true } }
    }

    @ViewBuilder private var logins: some View {
        Section {
            ForEach(security?.logins ?? []) { login in
                VStack(alignment: .leading, spacing: 8) {
                    HStack {
                        FingerprintRow(title: "Login identity", value: login.principal)
                        Spacer(minLength: 8)
                        IDCopyButton(value: login.principal, label: "Copy")
                            .accessibilityIdentifier("security.copy-login.\(login.principal)")
                    }
                    if login.current { Text("Current login").font(.footnote).foregroundStyle(Theme.forest) }
                    Button("Review removing this login", role: .destructive) { Task { await remove(login.principal) } }
                        .buttonStyle(.borderless).disabled(busy || canManage != true || login.current || (security?.logins.count ?? 0) <= 1)
                }
            }
            SettingsAction("Bind another Internet Identity", working: bindingInternetIdentity) { Task { await bind() } }
                .disabled(busy || canManage != true).accessibilityIdentifier("security.bind-ii")
            if model.session?.passkeyAvailable == true {
                SettingsAction(passkeyBinding.hasSavedCredential && !passkeyBinding.working ? "Continue adding this passkey" : "Add a passkey login", working: passkeyBinding.working) {
                    if let saved = passkeyBinding.savedOperation { Task { await bind(passkey: saved, resuming: true) } }
                    else { passkeyChoices = true }
                }.disabled(busy || canManage != true).accessibilityIdentifier("security.bind-passkey")
                    .confirmationDialog("Add a passkey login", isPresented: $passkeyChoices, titleVisibility: .visible) {
                        Button("Use an existing passkey") { Task { await bind(passkey: .bindExisting) } }.accessibilityIdentifier("security.use-passkey")
                        Button("Create a passkey") { Task { await bind(passkey: .bind) } }.accessibilityIdentifier("security.create-passkey")
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text("Use a saved passkey if you already created one. Create a new passkey only if you need another login identity.")
                    }
                if passkeyBinding.hasSavedCredential && !passkeyBinding.working {
                    NoticeBar(text: String(localized: "The passkey is saved. Retry to finish linking it to this account; no new passkey will be created."))
                        .accessibilityIdentifier("security.passkey-pending")
                }
                if passkeyBinding.limitedCredential != nil {
                    NoticeBar(text: String(localized: "This passkey has too many signed-in devices. Sign out its devices to continue. Other passkeys and saved content are not affected."))
                        .accessibilityIdentifier("security.passkey-capacity")
                    SettingsAction("Sign out this passkey’s devices and continue", role: .destructive, working: resettingPasskey) {
                        Task { await resetPasskeySessions() }
                    }.disabled(busy || canManage != true).accessibilityIdentifier("security.reset-passkey")
                }
            }
            if model.session?.loginRenewable == true {
                SettingsAction("Sign out all devices", role: .destructive) { passkeyBinding.cancel(); Task { await model.login(passkeyOperation: .logoutAll) } }
                    .disabled(busy || model.busy).accessibilityIdentifier("security.logout-all")
            }
        } footer: {
            if model.session?.loginRenewable == true {
                Text("Existing login authorizations may remain valid for up to 12 hours. Your content devices stay authorized.")
            }
        }
        Section("Approve a binding request") {
            SettingsField("Paste binding request") { TextField("Paste binding request", text: $token, axis: .vertical).lineLimit(2...4).textInputAutocapitalization(.never).autocorrectionDisabled().environment(\.layoutDirection, .leftToRight) }
            SettingsAction("Review binding") { Task { await action { try await $0.reviewBinding(token: token.trimmingCharacters(in: .whitespacesAndNewlines)) } } }.disabled(token.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
        }
        .disabled(busy || canManage != true)
    }

    private func contentRecoveryLabel(_ mode: String) -> String {
        switch mode {
        case "offline_pq_kit": String(localized: "PQ Recovery Kit (paper card)")
        case "vetkd_classic": String(localized: "Classic on-chain")
        default: String(localized: "None")
        }
    }

    @ViewBuilder private var recoveryPolicy: some View {
        let submitted = receipts["recovery.policy"] != nil
        if let pq = security?.pq {
            Section("Post-quantum protection") {
                LabeledContent("Post-quantum protection", value: String(localized: pq.pqRootStrict ? "Strict post-quantum active" : "Standard mode"))
                if let gen = pq.pqSinceGeneration {
                    Text(String(localized: "Protected since root generation \(Int64(gen))")).font(.footnote).foregroundStyle(.secondary)
                }
                LabeledContent("Post-quantum lock", value: String(localized: pq.pqLock ? "Enabled" : "Disabled"))
                LabeledContent("Content recovery", value: contentRecoveryLabel(pq.contentRecovery))
                if pq.contentRecovery == "offline_pq_kit" {
                    Text(String(localized: pq.offlineRecoveryReady ? "Paper card recovery active" : "Setup incomplete — waiting for root update"))
                        .font(.footnote).foregroundStyle(pq.offlineRecoveryReady ? Theme.forest : .secondary)
                }
                if pq.devicesWithoutPq > 0 {
                    NoticeBar(text: String(localized: "\(Int64(pq.devicesWithoutPq)) authorized device(s) have not registered a post-quantum key yet. Update them before turning on the post-quantum lock."))
                }
                if pq.allVaultDevicesPq, let suite = pq.rootSuite, suite != "dmsg-root-v4", security?.recoveryUpdating != true {
                    SettingsAction("Upgrade content root to post-quantum") { Task { await upgradePqRoot() } }.disabled(busy || canManage != true)
                }
            }
        }
        Section {
            Toggle("Allow delayed login takeover", isOn: Binding(
                get: { recoveryEnabled },
                set: { next in
                    recoveryEnabled = next
                    if !next && contentRecovery == "vetkd_classic" { contentRecovery = "none" }
                }
            )).disabled(busy || security == nil || submitted)
            if recoveryEnabled {
                NoticeBar(text: String(localized: "After the waiting period, a bound login will replace all devices, remove other bound logins, and clear the hardware approval policy."))
                Stepper("\(delay) days", value: $delay, in: 1...7).disabled(busy || submitted)
            }
            Picker("Content recovery", selection: Binding(
                get: { contentRecovery },
                set: { next in
                    contentRecovery = next
                    if next == "vetkd_classic" { pqLock = false }
                    if next != "offline_pq_kit" { generatedKit = nil; kitVerifyInput = ""; kitVerified = false }
                }
            )) {
                Text("None").tag("none")
                Text("PQ Recovery Kit (paper card)").tag("offline_pq_kit")
                if recoveryEnabled && !pqLock { Text("Classic on-chain").tag("vetkd_classic") }
            }.disabled(busy || security == nil || submitted)
            if contentRecovery == "offline_pq_kit" {
                SettingsAction("Generate paper card") { Task { await generatePqKit() } }.disabled(busy || submitted)
                if let (kit, qr) = generatedKit {
                    NoticeBar(text: String(localized: "Write down or print this card and store it offline. The secret seed is never saved on this device."))
                    if let qr {
                        ZoomableQRCodeView(image: qr, label: String(localized: "PQ Recovery Kit (paper card)"), maxWidth: 220)
                    }
                    FingerprintRow(title: "PQ Recovery Kit (paper card)", value: kit.cardText)
                    CopyButton("Copy", value: kit.cardText, centered: true)
                    SettingsField("Confirm paper card") {
                        TextField("Re-enter or paste the card text (DMSG-PQK1-...) to verify your copy before submitting.", text: Binding(
                            get: { kitVerifyInput },
                            set: { kitVerifyInput = $0; kitVerified = false }
                        ), axis: .vertical).lineLimit(2...4).textInputAutocapitalization(.characters).autocorrectionDisabled().environment(\.layoutDirection, .leftToRight)
                    }
                    SettingsAction("Verify card") { verifyPqKit() }.disabled(busy || submitted || kitVerifyInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    if kitVerified { Text("Paper card verified").font(.footnote).foregroundStyle(Theme.forest) }
                }
            }
            Toggle("Post-quantum lock", isOn: Binding(
                get: { pqLock },
                set: { next in
                    pqLock = next
                    if next && contentRecovery == "vetkd_classic" { contentRecovery = "none" }
                }
            )).disabled(busy || security == nil || submitted || security?.pq?.allVaultDevicesPq != true || contentRecovery == "vetkd_classic")
            Text("Blocks classic on-chain recovery and future classical root downgrades. Turning it off later requires high-risk approval.")
                .font(.footnote).foregroundStyle(.secondary)
            if currentPqLock && !pqLock {
                NoticeBar(text: String(localized: "Turning off the post-quantum lock allows future classical roots, which can expose post-quantum history and synced channel keys."))
            }
            if security?.recoveryUpdating == true { Text("Finishing the security update. New content waits until it completes.").font(.footnote) }
            SettingsAction("Review request") { Task { await reviewRecovery() } }
                .disabled(busy || security == nil || submitted || !recoveryDirty || !kitReady)
            ApprovalReceiptRow(receipts: receipts, key: "recovery.policy") { request = $0 }
        } header: { Text("Post-quantum recovery policy") } footer: {
            Text("Prepare while you still have access: add another authorized device and review the optional on-chain recovery settings. On-chain recovery is off by default for new accounts and must be enabled in advance from an authorized administrator device that can still unlock.")
                .accessibilityIdentifier("recovery.preparation")
        }
        .disabled(busy || canManage != true)
    }

    private func load(force: Bool = false) async {
        #if DEBUG
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-passkey-binding") {
            security = SecurityInfo(logins: [Login(principal: "rrkah-fqaaa-aaaaa-aaaaq-cai", current: true)], recoveryDelayMs: 259200000, recoveryEnabled: false, recoveryUpdating: false)
            canManage = true; return
        }
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-member-security") {
            security = SecurityInfo(logins: [Login(principal: "rrkah-fqaaa-aaaaa-aaaaq-cai", current: true), Login(principal: "ryjl3-tyaaa-aaaaa-aaaba-cai", current: false)], recoveryDelayMs: 259200000, recoveryEnabled: true, recoveryUpdating: false)
            recoveryEnabled = true; canManage = false; return
        }
        #endif
        let epoch = model.epoch
        await display.load(model, kind: "account", force: force) { (next: SecurityInfo) in
            let editing = recoveryDirty
            if let previous = security, next.logins.count > previous.logins.count, let account = model.session?.account {
                model.setNotificationSetupDismissed(false, account: account)
            }
            security = next
            if !editing {
                delay = Int(next.recoveryDelayMs / 86_400_000)
                recoveryEnabled = next.recoveryEnabled
                contentRecovery = next.pq?.contentRecovery ?? (next.recoveryEnabled ? "vetkd_classic" : "none")
                pqLock = next.pq?.pqLock ?? false
            }
        }
        guard epoch == model.epoch, visible, !Task.isCancelled else { return }
        if page != .overview, let restored = model.formDraft("security", as: Draft.self) {
            token = restored.token; delay = restored.delay; recoveryEnabled = restored.enabled
            contentRecovery = restored.contentRecovery; pqLock = restored.pqLock
            model.settingsDrafts.removeValue(forKey: "security")
        }
        await deviceDisplay.load(model, kind: "account-summary", force: force) { (state: DevicesView.AccountDevices) in
            guard epoch == model.epoch && visible else { return }
            canManage = state.devices.contains { $0.current && $0.managesAccount }
        }
        permissionFailed = deviceDisplay.failed
        await receipts.settle(model)
    }
    private func generatePqKit() async {
        guard let engine = model.engine, !busy else { return }
        actionBusy = true; let epoch = model.epoch; defer { actionBusy = false }
        do {
            let value = try await engine.generatePqRecoveryKit()
            guard epoch == model.epoch && visible else { return }
            let kit: GeneratedPqKit = try model.decode(value)
            generatedKit = (kit, QRCode.image(kit.cardText))
            kitVerifyInput = ""; kitVerified = false
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func clearGeneratedKit() {
        generatedKit = nil
        kitVerifyInput = ""
        kitVerified = false
    }

    private func verifyPqKit() {
        guard let engine = model.engine, let kit = generatedKit?.card else { return }
        do {
            kitVerified = try engine.verifyPqRecoveryKit(
                cardText: kitVerifyInput.trimmingCharacters(in: .whitespacesAndNewlines),
                kitId: kit.kitId,
                rkPub: kit.rkPub
            )
        } catch { kitVerified = false; model.report(error) }
    }

    private func upgradePqRoot() async {
        guard let engine = model.engine, !busy else { return }
        actionBusy = true; let epoch = model.epoch; defer { actionBusy = false }
        do {
            _ = try await engine.upgradePqRootIfReady()
            guard epoch == model.epoch && visible else { return }
            await load(force: true)
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func reviewRecovery() async {
        guard !busy, let security, kitReady else { return }
        actionBusy = true
        let epoch = model.epoch
        defer { actionBusy = false }
        do {
            let days = recoveryEnabled ? delay : Int(security.recoveryDelayMs / 86_400_000)
            let kitId = contentRecovery == "offline_pq_kit" ? (generatedKit?.card.kitId ?? security.pq?.offlineKitId) : nil
            let rkPub = contentRecovery == "offline_pq_kit" ? (generatedKit?.card.rkPub ?? security.pq?.offlineRkPub) : nil
            let value = try await receipts.request("recovery.policy", model: model) {
                try await $0.changePqRecoveryPolicy(
                    takeoverEnabled: recoveryEnabled,
                    days: UInt32(days),
                    contentRecovery: contentRecovery,
                    kitId: kitId,
                    rkPub: rkPub,
                    pqLock: pqLock
                )
            }
            guard let value, epoch == model.epoch && visible, !Task.isCancelled else { return }
            generatedKit = nil; kitVerifyInput = ""; kitVerified = false
            request = value
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }
    private func remove(_ principal: String) async {
        await action { try await $0.removeLogin(principal: principal) }
    }

    private func action(_ operation: @MainActor (MobileEngine) async throws -> ObjectSnapshot) async {
        guard let engine = model.engine, !busy else { return }
        let epoch = model.epoch; actionBusy = true; model.activity(); defer { actionBusy = false }
        do {
            let value = try await operation(engine)
            guard epoch == model.epoch && visible, !Task.isCancelled else { return }; request = try model.decode(value)
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func bind(passkey: PasskeyOperation? = nil, resuming: Bool = false, credentialID: Data? = nil) async {
        #if DEBUG
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-passkey-binding"), let passkey {
            await bindFixture(passkey, resuming: resuming, credentialID: credentialID); return
        }
        #endif
        guard let engine = model.engine, !busy else { return }
        model.activity()
        let epoch = model.epoch
        do {
            let result: ObjectSnapshot
            if let passkey {
                result = try await passkeyBinding.run(resuming: resuming) {
                    try await engine.beginPasskey(operation: passkey, credentialId: credentialID)
                } authenticate: { started in
                    try await model.passkeyLogin.authenticate(started)
                } complete: { started, response in
                    await model.waitUntilActive()
                    guard epoch == model.epoch && visible else { throw CancellationError() }
                    return try await engine.completePasskeyBinding(state: started.state, response: response)
                }
            } else {
                actionBusy = true; bindingInternetIdentity = true
                defer { actionBusy = false; bindingInternetIdentity = false }
                passkeyBinding.cancel()
                let started = try await engine.beginBinding()
                guard let url = URL(string: started.url) else { throw CancellationError() }
                let callback = try await model.webLogin.authenticate(url: url)
                await model.waitUntilActive()
                guard epoch == model.epoch && visible else { return }
                result = try await engine.completeBinding(callback: callback.absoluteString)
            }
            guard epoch == model.epoch && visible else { return }; request = try model.decode(result)
        } catch { if epoch == model.epoch && visible {
            if !passkeyBinding.hasSavedCredential { engine.cancelLogin() }
            reportBindingFailure(error, operation: passkey)
        } }
    }

    private func reportBindingFailure(_ error: Error, operation: PasskeyOperation?) {
        if operation == .bindExisting, case MobileError.Failure(code: "NOT_FOUND") = error {
            model.error = String(localized: "This passkey is not registered with dMsg. Choose another passkey. If an earlier creation failed, remove that unused passkey from your password manager before creating a new one.")
        } else if passkeyBinding.limitedCredential != nil {
            model.error = String(localized: "This passkey has too many signed-in devices. Sign out its devices to continue. Other passkeys and saved content are not affected.")
        } else { model.report(error) }
    }

    private func resetPasskeySessions() async {
        guard let credential = passkeyBinding.limitedCredential, !busy else { return }
        #if DEBUG
        if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-passkey-capacity") {
            await resetFixture(credential); return
        }
        #endif
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        model.activity()
        do {
            actionBusy = true; resettingPasskey = true
            defer { actionBusy = false; resettingPasskey = false }
            let started = try await engine.beginPasskey(operation: .resetSessions, credentialId: credential)
            let response = try await model.passkeyLogin.authenticate(started)
            await model.waitUntilActive()
            guard epoch == model.epoch && visible else { return }
            _ = try await engine.completePasskey(state: started.state, response: response)
            guard epoch == model.epoch && visible else { return }
            passkeyBinding.cancel()
        } catch {
            if epoch == model.epoch && visible { engine.cancelLogin(); model.report(error) }
            return
        }
        // The reset does not end the current account's session. Authenticate the
        // same saved credential again, keeping this operation an account binding.
        await bind(passkey: .bindExisting, credentialID: credential)
    }

    #if DEBUG
    /// The real retry controller with a deterministic post-authentication outage.
    private func bindFixture(_ operation: PasskeyOperation, resuming: Bool, credentialID: Data? = nil) async {
        guard !busy else { return }
        let capacity = ProcessInfo.processInfo.arguments.contains("--ui-passkey-capacity")
        do {
            let value = try await passkeyBinding.run(resuming: resuming) {
                precondition(fixtureCompletions == 0 || (capacity && operation == .bindExisting && credentialID == Data([3])), "Retry must keep the selected credential and binding intent")
                return PasskeyStart(state: Data(repeating: 1, count: 32), challenge: Data(repeating: 2, count: 32), userId: Data(repeating: 3, count: 32), credentialId: nil, operation: operation, deadlineMs: UInt64(Date.now.timeIntervalSince1970 * 1000) + 300_000)
            } authenticate: { _ in
                NativePasskeyResponse(credentialId: Data([3]), clientDataJson: Data([4]), authenticatorData: Data([5]), signature: Data())
            } complete: { _, _ in
                fixtureCompletions += 1
                try await Task.sleep(for: .seconds(3))
                if fixtureCompletions == 1 { throw MobileError.Failure(code: capacity ? "SESSION_LIMIT_EXCEEDED" : "NETWORK_UNAVAILABLE") }
                return ObjectSnapshot(generation: model.session?.generation ?? 0, json: "{\"id\":\"fixture-passkey-binding\",\"digest\":\"fixture\",\"type\":\"account\",\"state\":\"awaiting_user\",\"source\":\"gui\",\"risk\":\"high\",\"expires_at\":1999999999999,\"mobile_supported\":true}")
            }
            guard visible else { return }
            request = try model.decode(value)
        } catch { if visible { reportBindingFailure(error, operation: operation) } }
    }

    private func resetFixture(_ credential: Data) async {
        precondition(credential == Data([3]) && model.session?.loginRenewable == false)
        actionBusy = true; resettingPasskey = true
        try? await Task.sleep(for: .seconds(3))
        actionBusy = false; resettingPasskey = false
        guard visible else { return }
        passkeyBinding.cancel()
        await bindFixture(.bindExisting, resuming: false, credentialID: credential)
    }
    #endif
}
