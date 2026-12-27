import SwiftUI
import DMsgCore

/// A single invitation or one-step active QR follows the login through account selection and authorization.
struct DesktopPairingView: View {
    private enum JoinMode: String, CaseIterable, Identifiable {
        case scan
        case show
        var id: String { rawValue }
    }

    struct ReplaceableDevice: Decodable, Identifiable {
        let deviceId: String
        let role: String
        var label: String?
        var platform: String?
        var id: String { deviceId }
    }

    struct QuotaInfo: Decodable {
        var plan: String?
        var deviceCount: Int?
        var deviceLimit: Int?
        var quotaFull: Bool?
        var replaceableDevices: [ReplaceableDevice]?
    }

    struct Preview: Decodable {
        var stage: String
        var account: String
        var currentAccount: String?
        var principal: String?
        var deviceId: String?
        var code: String?
        var singleEnroll: Bool?
        var needsPresence: Bool?
        var expiresAt: UInt64
    }

    struct ActiveJoin: Decodable {
        var stage: String
        var token: String?
        var code: String?
        var deviceId: String?
        var account: String
        var handle: String?
        var principal: String?
        var replaces: String?
        var expiresAt: UInt64?
        var needsPresence: Bool?
        var autoUnlock: Bool?
        var quota: QuotaInfo?
    }

    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @Environment(\.scenePhase) private var scenePhase
    @State private var mode: JoinMode = .scan
    @State private var invitation = ""
    @State private var preview: Preview?
    @State private var targetQuery = ""
    @State private var replaceTarget = ""
    @State private var activeJoin: ActiveJoin?
    @State private var activeQr: UIImage?
    @State private var working = false
    @State private var paused = false
    @State private var expired = false
    @State private var retryContinuation = false
    @State private var failure: String?

    private var token: String { invitation.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var targetText: String { targetQuery.trimmingCharacters(in: .whitespacesAndNewlines) }
    /// A login the account already knows needs no @handle or account ID.
    private var linked: Bool { model.session?.state == "pairing_required" }
    private var waiting: Bool {
        if mode == .show { return ["waiting_approval", "waiting_root"].contains(activeJoin?.stage ?? "") }
        return ["waiting_login", "waiting_device", "waiting_root", "authorized"].contains(preview?.stage ?? "")
    }

    var body: some View {
        Form {
            if preview == nil && activeJoin == nil {
                Section {
                    Picker("Join mode", selection: $mode) {
                        Text("Scan invitation").tag(JoinMode.scan)
                        Text("Show this iPhone QR").tag(JoinMode.show)
                    }.pickerStyle(.segmented).accessibilityIdentifier("pair.desktop.mode")
                }
            }
            if mode == .scan {
                scanContent
            } else {
                showContent
            }
            if expired { NoticeBar(text: String(localized: "This request has expired")) }
            if let failure { NoticeBar(text: failure) }
            if mode == .scan && preview?.stage != "ready_to_unlock" && ((paused && !expired) || failure != nil) {
                Button("Retry") { Task { paused = false; await check(continueJoin: retryContinuation) } }
            }
            if mode == .scan && preview != nil {
                Button("Use another invitation") { preview = nil; failure = nil; expired = false; paused = false; invitation = "" }
            }
            if working { ProgressView().accessibilityIdentifier("pair.desktop.working") }
        }
        .disabled(working || model.busy)
        .interactiveDismissDisabled(working)
        .privateScreen()
        .navigationTitle("Open an existing account")
        .navigationBarTitleDisplayMode(.inline)
        .onChange(of: mode) { _, _ in
            failure = nil; expired = false; paused = false
        }
        .onChange(of: model.session?.principal) { _, principal in
            if mode == .show, principal != nil, activeJoin == nil, !targetText.isEmpty, !working && !model.busy {
                Task { await generateActiveQr() }
            } else if mode == .scan, let previous = preview?.principal, previous != principal, !working && !model.busy {
                paused = true
                Task { await check() }
            }
        }
        .task {
            if let saved = try? await model.engine?.savedAccountInvitation() { invitation = saved; await check() }
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(3)) } catch { return }
                guard scenePhase == .active, waiting, !paused, !working, !model.busy else { continue }
                if mode == .show { await pollActiveJoin() }
                else { await check(continueJoin: true) }
            }
        }
    }

    @ViewBuilder private var scanContent: some View {
        if let preview {
            Section("Account") {
                FingerprintRow(title: "Account ID", value: preview.account)
                if preview.stage == "bind_login", let principal = preview.principal {
                    FingerprintRow(title: "Login identity", value: principal)
                }
                if let code = preview.code {
                    FingerprintRow(title: "Comparison code", value: code)
                    Text("Check that both devices show the same code before approving.")
                }
                if let device = preview.deviceId {
                    FingerprintRow(title: "Device ID", value: groupedFingerprint(device))
                        .accessibilityIdentifier("pair.desktop.device")
                }
            }
            switch preview.stage {
            case "sign_in", "other_account", "linked_login_required":
                if preview.stage == "other_account" {
                    NoticeBar(text: String(localized: "This login belongs to another account. Choose a different login."))
                    if let account = preview.currentAccount { FingerprintRow(title: "Account ID", value: account) }
                } else if preview.stage == "linked_login_required" {
                    NoticeBar(text: String(localized: "Use a login already linked to the account you want to open."))
                }
                signInButtons(allowRegister: preview.stage != "linked_login_required") { await check() }
            case "ready_to_unlock":
                NoticeBar(text: String(localized: "Device approved. Confirm your identity to unlock your workspace."))
                Button("Unlock workspace") { Task { await unlockJoinedWorkspace() } }
                    .accessibilityIdentifier("pair.desktop.unlock")
            case "bind_login", "device":
                Button(LocalizedStringKey(preview.stage == "bind_login" ? "Use this login for this account and add this device" : "Send device request")) {
                    Task { await check(continueJoin: true) }
                }.accessibilityIdentifier("pair.desktop.confirm")
            default:
                if preview.stage == "waiting_device" && preview.singleEnroll != true {
                    LabeledContent("Login identity") { Label("Completed", systemImage: "checkmark") }
                }
                Text(LocalizedStringKey((preview.stage == "waiting_root" || model.session?.state == "root_required") ? "Approved. Preparing your vault…" : preview.stage == "waiting_login" ? "Waiting for login approval" : "Waiting for device approval"))
            }
        } else {
            Section {
                QRCodeScanButton { text in
                    invitation = text
                    Task { await check() }
                }
            } footer: {
                Text("Scan or paste an invitation from an authorized device.")
            }
            Section("Paste invitation") {
                TextField("Paste invitation", text: $invitation, axis: .vertical).lineLimit(3...6)
                    .textInputAutocapitalization(.never).autocorrectionDisabled().accessibilityIdentifier("pair.desktop.invitation")
                Button("Review") { Task { await check() } }.disabled(token.isEmpty).accessibilityIdentifier("pair.desktop.send")
            }
            if model.session?.state == "no_account" {
                NavigationLink("Create binding request") { LoginBindingRequestView() }
            }
        }
    }

    @ViewBuilder private var showContent: some View {
        Section {
            TextField("Account ID or @handle", text: $targetQuery)
                .textInputAutocapitalization(.never).autocorrectionDisabled()
                .onChange(of: targetQuery) { _, _ in activeJoin = nil; activeQr = nil; replaceTarget = ""; failure = nil }
                .accessibilityIdentifier("pair.desktop.target")
            if model.session?.state == "logged_out" {
                signInButtons(allowRegister: true) {
                    if !targetText.isEmpty || linked { await generateActiveQr() }
                }
            } else if activeJoin == nil {
                Button("Show join QR code") { Task { await generateActiveQr() } }
                    .disabled(targetText.isEmpty && !linked)
                    .accessibilityIdentifier("pair.desktop.generate")
            }
        } footer: {
            Text(LocalizedStringKey(model.session?.state == "logged_out"
                ? "Sign in first, then show this iPhone’s QR code for an authorized device to scan."
                : "Enter your @handle or 20-character account ID to show a one-step join QR code."))
        }
        if let active = activeJoin {
            if active.stage == "other_account" || active.stage == "linked_login_required" {
                NoticeBar(text: active.stage == "other_account"
                    ? String(localized: "This login belongs to another account. Choose a different login.")
                    : String(localized: "Use a login already linked to the account you want to open."))
                signInButtons(allowRegister: active.stage == "other_account") { await generateActiveQr() }
            } else if active.stage == "ready_to_unlock" {
                NoticeBar(text: String(localized: "Device approved. Confirm your identity to unlock your workspace."))
                Button("Unlock workspace") { Task { await unlockJoinedWorkspace() } }
                    .accessibilityIdentifier("pair.desktop.unlock")
            } else {
                Section("Account") {
                    if let handle = active.handle, !handle.isEmpty {
                        LabeledContent("Name", value: "@" + handle)
                    }
                    FingerprintRow(title: "Account ID", value: active.account)
                    if let code = active.code {
                        FingerprintRow(title: "Comparison code", value: code)
                    }
                    if let used = active.quota?.deviceCount, let limit = active.quota?.deviceLimit {
                        LabeledContent("Devices", value: String(localized: "\(used) of \(limit) devices active"))
                    }
                }
                if active.quota?.quotaFull == true, let devices = active.quota?.replaceableDevices, !devices.isEmpty {
                    NoticeBar(text: String(localized: "Your plan has reached its active device limit. Select an active device below to replace it directly."))
                    Section("Replaces device") {
                        Picker("Choose a device to replace", selection: Binding(
                            get: { replaceTarget },
                            set: { next in
                                replaceTarget = next
                                activeJoin = nil
                                activeQr = nil
                                Task { await generateActiveQr() }
                            }
                        )) {
                            Text("Add as a new device").tag("")
                            ForEach(devices) { dev in
                                Text(replaceableLabel(dev)).tag(dev.deviceId)
                            }
                        }
                    }
                }
                Section {
                    if let image = activeQr {
                        ZoomableQRCodeView(image: image, label: String(localized: "Device pairing request QR code"))
                    }
                    if let activeToken = active.token {
                        ShareLink(item: activeToken) { Label("Share request", systemImage: "square.and.arrow.up") }
                        CopyButton("Copy pairing request", value: activeToken, centered: true)
                    }
                    Button("Refresh") { Task { await generateActiveQr() } }
                } footer: {
                    Text("Check that both devices show the same code before approving.")
                }
            }
        }
    }

    @ViewBuilder private func signInButtons(allowRegister: Bool, after: @escaping () async -> Void) -> some View {
        if model.session?.passkeyAvailable == true {
            Button("Use an existing passkey") { Task { if await model.login(passkeyOperation: .login) { await after() } } }
            if allowRegister {
                Button("Create a passkey") { Task { if await model.login(passkeyOperation: .register) { await after() } } }
            }
        }
        Button("Continue with Internet Identity") { Task { if await model.login(usingInternetIdentity: true) { await after() } } }
    }

    /// Nobody can approve this request any more; one approved in time is no longer waiting.
    private func hasExpired(_ deadline: UInt64?) -> Bool {
        deadline.map { $0 <= UInt64(Date.now.timeIntervalSince1970 * 1000) } ?? false
    }

    private func replaceableLabel(_ dev: ReplaceableDevice) -> String {
        let base = dev.label ?? deviceRoleTitle(dev.role)
        let plat = dev.platform.map { " (\($0))" } ?? ""
        return "\(base)\(plat) · \(dev.deviceId.prefix(8))"
    }

    private func unlockJoinedWorkspace() async {
        guard !working, let engine = model.engine else { return }
        working = true; defer { working = false }
        failure = nil
        do {
            _ = try await engine.refreshAccount()
            await model.updateSession()
            if model.unlocked { dismiss() }
        } catch {
            await model.updateSession()
            model.report(error)
            failure = model.error
        }
    }

    private func generateActiveQr() async {
        guard !working, let engine = model.engine else { return }
        working = true; defer { working = false }
        failure = nil; paused = false
        do {
            let query = targetText.isEmpty ? nil : targetText
            let replaces = replaceTarget.isEmpty ? nil : replaceTarget
            let snapshot = try await engine.activeJoinRequest(target: query, replaces: replaces)
            let next: ActiveJoin = try model.decode(snapshot)
            activeJoin = next
            activeQr = next.token.flatMap(QRCode.image)
            if next.stage == "ready_to_unlock" && next.autoUnlock == true {
                working = false
                await unlockJoinedWorkspace()
            }
        } catch {
            model.report(error)
            failure = model.error
        }
    }

    private func pollActiveJoin() async {
        guard !working, let active = activeJoin, let engine = model.engine else { return }
        let epoch = model.epoch
        func current() -> Bool {
            !Task.isCancelled && model.showingJoinAccount && !working && epoch == model.epoch
                && activeJoin?.account == active.account && activeJoin?.token == active.token
        }
        do {
            let progress: ActiveJoin = try model.decode(try await engine.pollJoinProgress(account: active.account))
            guard current() else { return }
            if progress.stage == "ready_to_unlock" {
                activeJoin?.stage = "ready_to_unlock"
                paused = true
                if progress.autoUnlock == true { await unlockJoinedWorkspace() }
            } else if progress.stage == "waiting_root" {
                activeJoin?.stage = "waiting_root"
            } else if hasExpired(active.expiresAt) {
                await generateActiveQr()
            }
        } catch {
            guard current() else { return }
            if let err = error as? MobileError, case .Failure(let code) = err,
               ["UNAVAILABLE", "NETWORK_UNAVAILABLE", "EXECUTION_UNKNOWN", "POLICY_STALE", "SYNC_BUSY"].contains(code) {
                return
            }
            paused = true
            model.report(error)
            failure = model.error
        }
    }

    private func check(continueJoin: Bool = false) async {
        guard !working, !token.isEmpty else { return }
        retryContinuation = continueJoin
        working = true; defer { working = false }
        let input = token
        failure = nil
        expired = false
        do {
            #if DEBUG
            if model.uiTesting && ProcessInfo.processInfo.arguments.contains("--ui-pairing-expiry") {
                if preview == nil { preview = Preview(stage: "waiting_device", account: "040g2081040g2081040g", deviceId: String(repeating: "aa", count: 32), expiresAt: UInt64(Date.now.timeIntervalSince1970 * 1000) + 3000) }
                else { expired = true; preview = nil }
                return
            }
            #endif
            guard let engine = model.engine else { return }
            if continueJoin, model.session?.principal == preview?.principal, ["authorized", "waiting_device", "waiting_root"].contains(preview?.stage ?? "") {
                if preview?.singleEnroll == true {
                    let progress: ActiveJoin = try model.decode(try await engine.pollJoinProgress(account: preview?.account))
                    guard input == token, !Task.isCancelled, model.showingJoinAccount else { return }
                    if progress.stage == "ready_to_unlock" {
                        preview?.stage = "ready_to_unlock"
                        paused = true
                        if progress.autoUnlock == true {
                            working = false
                            await unlockJoinedWorkspace()
                        }
                    } else if progress.stage == "waiting_root" {
                        preview?.stage = "waiting_root"
                    } else if hasExpired(preview?.expiresAt) {
                        expired = true; preview = nil; paused = true
                    }
                    return
                }
                do { _ = try await engine.refreshAccount() }
                catch { await model.updateSession(); throw error }
                await model.updateSession()
                guard input == token, !Task.isCancelled, model.showingJoinAccount else { return }
                if model.unlocked && model.session?.account == preview?.account { dismiss(); return }
                if model.session?.state == "root_required" { return }
            }
            let result = try await engine.accountInvitation(invitation: input, principal: continueJoin ? preview?.principal : nil, bindLogin: continueJoin && preview?.stage == "bind_login")
            guard input == token, !Task.isCancelled, model.showingJoinAccount else { return }
            var next: Preview = try model.decode(result)
            if next.stage == "authorized", next.singleEnroll == true, next.needsPresence == true {
                next.stage = "ready_to_unlock"
                preview = next
                paused = true
                return
            }
            preview = next
            paused = false
            await model.updateSession()
            if next.stage == "authorized", model.unlocked, model.session?.account == next.account { dismiss() }
        } catch {
            guard !Task.isCancelled, token == input, model.showingJoinAccount else { return }
            if let err = error as? MobileError, case .Failure(let code) = err {
                if code == "EXPIRED" { expired = true; preview = nil; paused = true; return }
                if ["AUTH_REQUIRED", "LOGIN_EXPIRED"].contains(code), preview != nil {
                    preview?.stage = "sign_in"; preview?.principal = nil; preview?.code = nil; preview?.deviceId = nil
                    paused = true
                    return
                }
                paused = !["UNAVAILABLE", "NETWORK_UNAVAILABLE", "EXECUTION_UNKNOWN", "POLICY_STALE", "SYNC_BUSY"].contains(code)
            } else { paused = true }
            model.report(error)
            failure = model.error
        }
    }
}
