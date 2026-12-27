import SwiftUI
@preconcurrency import DMsgCore
import CoreImage.CIFilterBuiltins

/// Four-character groups are easier to compare between two screens.
func groupedFingerprint(_ value: String) -> String {
    stride(from: 0, to: value.count, by: 4).map { start in
        let from = value.index(value.startIndex, offsetBy: start)
        return String(value[from..<(value.index(from, offsetBy: 4, limitedBy: value.endIndex) ?? value.endIndex)])
    }.joined(separator: " ")
}

let grantableDeviceCapabilities = ["ContentSign", "VaultUnlock", "RootManage", "FormalApprove", "WalletApprove"]

struct ReplaceableDeviceOption: Decodable, Identifiable {
    let deviceId: String
    let role: String
    let capabilities: [String]
    var label: String?
    var platform: String?
    var current: Bool?
    var isLastAdmin: Bool?
    var id: String { deviceId }
    /// Only an administrator that manages the content root can hand over to a new device.
    var canHandOver: Bool { role == "Administrator" && capabilities.contains("RootManage") }

    func displayLabel() -> String {
        let base = label ?? deviceRoleTitle(role)
        let plat = platform.map { " (\($0))" } ?? ""
        return "\(base)\(plat) · \(deviceId.prefix(8))"
    }
}

struct DeviceQuotaView: Decodable {
    var plan: String?
    var deviceCount: Int?
    var deviceLimit: Int?
    var quotaFull: Bool?
    var replaceableDevices: [ReplaceableDeviceOption]?
}

/// The request stays current and the screen notices the approval by itself:
/// nothing here asks the person to check or to start again.
struct PairView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var activeJoin: DesktopPairingView.ActiveJoin?
    @State private var replaceTarget = ""
    @State private var token: String?
    @State private var expires = Date.distantPast
    @State private var qrImage: UIImage?
    @State private var readyToUnlock = false
    @State private var needsLogin = false
    @State private var paused = false
    @State private var checking = false
    private var preparing: Bool { model.session?.state == "root_required" || activeJoin?.stage == "waiting_root" }

    var body: some View {
        List {
            HStack(spacing: 12) {
                ObjectIcon(name: "iphone")
                VStack(alignment: .leading, spacing: 4) {
                    Text("Authorize this iPhone").font(.title2.bold())
                    Text("Your existing device makes the final decision.").font(.subheadline).foregroundStyle(.secondary)
                }
            }.listRowBackground(Color.clear)
            if readyToUnlock {
                NoticeBar(text: String(localized: "Device approved. Confirm your identity to unlock your workspace."))
                SettingsAction("Unlock workspace") { Task { await refresh() } }.disabled(checking)
            } else if preparing {
                NoticeBar(text: String(localized: "Approved. Preparing your vault…"))
            } else {
                Button { model.showingJoinAccount = true } label: {
                    Label("Open an existing account", systemImage: "person.crop.circle")
                }.accessibilityIdentifier("pair.desktop")
                if activeJoin?.quota?.quotaFull == true && replaceTarget.isEmpty {
                    NoticeBar(text: String(localized: "Your plan has reached its active device limit. Select an active device below to replace it directly."))
                }
                if let token, (activeJoin?.replaces ?? "") == replaceTarget {
                    Section {
                        if let image = qrImage { ZoomableQRCodeView(image: image, label: String(localized: "Device pairing request QR code")) }
                        if let code = activeJoin?.code {
                            FingerprintRow(title: "Comparison code", value: code)
                        }
                        FingerprintRow(title: "Device ID", value: groupedFingerprint(activeJoin?.deviceId ?? model.session?.deviceId ?? ""))
                        if let used = activeJoin?.quota?.deviceCount, let limit = activeJoin?.quota?.deviceLimit {
                            LabeledContent("Devices", value: String(localized: "\(used) of \(limit) devices active"))
                        }
                        LabeledContent("Expires") { Text(expires, style: .relative) }
                        ShareLink(item: token) { SettingsActionLabel("Share pairing request", systemImage: "square.and.arrow.up") }
                        SettingsAction("Refresh") { Task { await request() } }
                        CopyButton("Copy pairing request", value: token, centered: true)
                    } footer: {
                        if activeJoin?.code != nil {
                            Text("Check that both devices show the same code before approving.")
                        }
                    }
                    if activeJoin?.quota?.quotaFull == true, let devices = activeJoin?.quota?.replaceableDevices, !devices.isEmpty {
                        Section("Replaces device") {
                            Picker("Choose a device to replace", selection: Binding(
                                get: { replaceTarget },
                                set: { next in replaceTarget = next; Task { await request() } }
                            )) {
                                Text("Add as a new device").tag("")
                                ForEach(devices) { dev in
                                    Text(replaceableLabel(dev)).tag(dev.deviceId)
                                }
                            }
                        }
                    }
                } else if activeJoin != nil {
                    SettingsAction("Refresh") { Task { await request() } }
                } else if model.engine != nil { ProgressView().frame(maxWidth: .infinity) }
            }
            if paused && !readyToUnlock {
                SettingsAction("Unlock workspace") { Task { paused = false; await refresh() } }.disabled(checking)
            }
            if needsLogin {
                NoticeBar(text: String(localized: "Sign in again to unlock your encrypted workspace on this iPhone."))
                SettingsAction("Continue with Internet Identity") {
                    Task { if await model.login(usingInternetIdentity: true) { needsLogin = false } }
                }.disabled(model.busy)
            }
            if !preparing && !readyToUnlock {
                NoticeBar(text: String(localized: "On the authorized device, open Approvals and review this device's full fingerprint, role and permissions. Scanning never approves automatically."))
            }
            NavigationLink("All devices lost?") { RecoveryView() }
        }.privateScreen().navigationTitle("Join account")
            .task(id: model.epoch) { await watch() }
            .onChange(of: model.session?.state) {
                if model.session?.state == "logged_out" || (model.session?.state == "locked" && !paused && !needsLogin && !readyToUnlock) { dismiss() }
            }
    }

    private func replaceableLabel(_ dev: DesktopPairingView.ReplaceableDevice) -> String {
        let base = dev.label ?? deviceRoleTitle(dev.role)
        let plat = dev.platform.map { " (\($0))" } ?? ""
        return "\(base)\(plat) · \(dev.deviceId.prefix(8))"
    }

    private func watch() async {
        guard model.engine != nil else { return }
        if model.session?.state == "pairing_required" && !readyToUnlock { await request() }
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(4))
            guard !Task.isCancelled else { return }
            if model.showingJoinAccount { continue }
            if !needsLogin && !paused && !readyToUnlock && ["pairing_required", "root_required"].contains(model.session?.state ?? "") {
                await poll()
            }
        }
    }

    private func request() async {
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        let replaces = replaceTarget.isEmpty ? nil : replaceTarget
        do {
            let snapshot = try await engine.activeJoinRequest(target: model.session?.account, replaces: replaces)
            guard epoch == model.epoch, (replaces ?? "") == replaceTarget else { return }
            let next: DesktopPairingView.ActiveJoin = try model.decode(snapshot)
            activeJoin = next
            if next.stage == "ready_to_unlock" {
                await approved(next)
                return
            }
            token = next.token
            if let deadline = next.expiresAt {
                expires = Date(timeIntervalSince1970: Double(deadline) / 1000)
            } else {
                expires = .now.addingTimeInterval(270)
            }
            qrImage = token.flatMap(QRCode.image)
        } catch {
            guard epoch == model.epoch, (replaces ?? "") == replaceTarget else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure, ["AUTH_REQUIRED", "LOGIN_EXPIRED"].contains(code) {
                needsLogin = true
            } else {
                model.reportBackground(error)
            }
        }
    }

    private func poll() async {
        guard !checking, let engine = model.engine else { return }
        let epoch = model.epoch
        do {
            let snapshot = try await engine.pollJoinProgress(account: activeJoin?.account ?? model.session?.account)
            guard epoch == model.epoch else { return }
            let progress: DesktopPairingView.ActiveJoin = try model.decode(snapshot)
            if progress.stage == "ready_to_unlock" {
                await approved(progress)
            } else if progress.stage == "waiting_root" {
                activeJoin = progress
            } else if progress.stage == "waiting_approval" && expires <= .now {
                await request()
            }
        } catch {
            guard epoch == model.epoch else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure, ["AUTH_REQUIRED", "LOGIN_EXPIRED"].contains(code) {
                needsLogin = true
            } else {
                model.reportBackground(error)
            }
        }
    }

    private func approved(_ progress: DesktopPairingView.ActiveJoin) async {
        readyToUnlock = true
        paused = true
        if progress.autoUnlock == true { await refresh() }
    }

    private func refresh() async {
        guard !checking else { return }
        checking = true; defer { checking = false }
        let epoch = model.epoch
        do {
            _ = try await model.engine?.refreshAccount()
            guard epoch == model.epoch else { return }
            needsLogin = false
        }
        catch {
            guard epoch == model.epoch else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure, ["AUTH_REQUIRED", "LOGIN_EXPIRED"].contains(code) {
                needsLogin = true
            } else if pairingNeedsManualUnlock(error) { paused = true; model.report(error) }
            else { model.reportBackground(error) }
        }
        // An identity transition invalidates the old engine handle even on
        // failure. Adopt its current state so retry/sign-in can work again.
        if epoch == model.epoch { await model.updateSession() }
    }
}

func pairingNeedsManualUnlock(_ error: Error) -> Bool {
    guard let failure = error as? MobileError, case .Failure(let code) = failure else { return false }
    return ["CANCELLED", "LOCKED", "FORBIDDEN", "INTEGRITY_FAILED", "AUTHENTICATION_TIMEOUT"].contains(code)
        || code.hasPrefix("HARDWARE_") || code.hasPrefix("BIOMETRIC_") || code.hasPrefix("DEVICE_CREDENTIAL_")
}

struct EnrollmentRequest: Decodable {
    let token, deviceId, keyId: String
}

struct DeviceRequestCode: View {
    let token: String
    let deviceId: String?
    var keyId: String?
    var body: some View {
        if let image = QRCode.image(token) {
            ZoomableQRCodeView(image: image, label: String(localized: "Device pairing request QR code"))
        }
        if let deviceId { FingerprintRow(title: "Device ID", value: groupedFingerprint(deviceId)) }
        if let keyId { FingerprintRow(title: "Key fingerprint", value: groupedFingerprint(keyId)) }
        ShareLink(item: token) { SettingsActionLabel("Share request", systemImage: "square.and.arrow.up") }
    }
}

/// Scan or paste any device or login request, optionally adjust role/capabilities/replacement,
/// and open the approval screen directly.
struct PairApprovalView: View {
    var enrollmentOnly = false
    @Environment(SessionModel.self) private var model
    @State private var token = ""
    @State private var created: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    @State private var working = false
    @State private var inspected: PairPreview?
    @State private var enrollment: EnrollmentRequest?
    @State private var chosenRole = "Administrator"
    @State private var chosenCaps: Set<String> = ["ContentSign", "VaultUnlock", "RootManage"]
    @State private var chosenReplaces = ""
    @State private var visible = false

    struct PairPreview: Decodable {
        let kind, route: String
        let deviceId, principal: String?
        var deviceLabel: String?
        var devicePlatform: String?
        var code: String?
        var role: String?
        var capabilities: [String]?
        var flexibleRole: Bool?
        var replaces: String?
        let approvers: [String]
        let canEnroll: Bool
        let keyId: String?
        var quota: DeviceQuotaView?
    }

    private func edit(_ value: String) {
        token = value; inspected = nil; enrollment = nil; chosenReplaces = ""
    }

    private var clean: String { token.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var needsOptionsStep: Bool {
        guard let inspected else { return false }
        return inspected.flexibleRole == true || inspected.route == "quota_full"
    }
    private var quotaBlocked: Bool {
        inspected?.route == "quota_full" && chosenReplaces.isEmpty
    }

    var body: some View {
        Form {
            if inspected?.route != "handoff" {
                Section("Device request") {
                    TextField("Paste pairing request", text: Binding(get: { token }, set: edit), axis: .vertical)
                        .lineLimit(3...6).textInputAutocapitalization(.never).autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                }
                QRCodeScanButton { text in
                    edit(text)
                    Task { await inspectOrApprove() }
                }
                if inspected == nil {
                    SettingsAction("Review request", prominent: true) { Task { await inspectOrApprove() } }
                        .disabled(clean.isEmpty || receipts["pair.\(clean)"] != nil)
                }
                ApprovalReceiptRow(receipts: receipts, key: "pair.\(clean)") { created = $0 }
            }
            if let inspected {
                if inspected.route != "handoff" {
                    Section("Device") {
                        if let code = inspected.code {
                            FingerprintRow(title: "Comparison code", value: code)
                        }
                        if inspected.deviceLabel != nil || inspected.devicePlatform != nil {
                            LabeledContent("Device name", value: [inspected.deviceLabel, inspected.devicePlatform].compactMap { $0 }.joined(separator: " · "))
                        }
                        if let deviceId = inspected.deviceId {
                            FingerprintRow(title: "Device ID", value: groupedFingerprint(deviceId))
                        }
                        if let principal = inspected.principal {
                            FingerprintRow(title: "Login identity", value: principal)
                        }
                    }
                    if inspected.flexibleRole == true {
                        Section("Permissions") {
                            Picker("Role", selection: Binding(
                                get: { chosenRole },
                                set: { next in
                                    chosenRole = next
                                    chosenCaps = next == "Administrator"
                                        ? ["ContentSign", "VaultUnlock", "RootManage"]
                                        : ["ContentSign", "VaultUnlock"]
                                }
                            )) {
                                Text(deviceRoleTitle("Administrator")).tag("Administrator")
                                Text(deviceRoleTitle("Member")).tag("Member")
                            }
                            ForEach(grantableDeviceCapabilities, id: \.self) { cap in
                                Toggle(deviceCapabilityTitle(cap), isOn: Binding(
                                    get: { chosenCaps.contains(cap) },
                                    set: { on in if on { chosenCaps.insert(cap) } else { chosenCaps.remove(cap) } }
                                )).disabled(chosenRole == "Member" && cap == "RootManage")
                            }
                        }
                    }
                    if inspected.flexibleRole == true,
                       (inspected.route == "quota_full" || inspected.quota?.quotaFull == true || inspected.replaces != nil),
                       // This device only goes when the request says so: its successor then finishes the handover.
                       let devices = inspected.quota?.replaceableDevices?.filter({ $0.current != true || $0.deviceId == inspected.replaces }),
                       !devices.isEmpty {
                        if inspected.route == "quota_full" && chosenReplaces.isEmpty {
                            NoticeBar(text: String(localized: "Your plan has reached its active device limit. Select an active device below to replace it directly."))
                        }
                        Section("Replaces device") {
                            Picker("Choose a device to replace", selection: $chosenReplaces) {
                                if inspected.route == "quota_full" || inspected.quota?.quotaFull == true {
                                    Text("Choose a device to replace").tag("")
                                } else {
                                    Text("Add as a new device").tag("")
                                }
                                ForEach(devices) { dev in
                                    Text(dev.displayLabel()).tag(dev.deviceId)
                                }
                            }
                        }
                    }
                    if inspected.route == "approve" || inspected.route == "quota_full" {
                        SettingsAction("Review", prominent: true) { Task { await submitInspected(inspected) } }
                            .disabled(quotaBlocked || (inspected.flexibleRole == true && chosenCaps.isEmpty) || receipts["pair.\(clean)"] != nil)
                    }
                }
                if inspected.route == "handoff" {
                    if enrollment == nil {
                        Section("Continue on another device") {
                            Text("Scan this code with an administrator device to review the request.")
                            DeviceRequestCode(token: clean, deviceId: inspected.deviceId, keyId: inspected.keyId)
                            if inspected.approvers.isEmpty {
                                Text("No eligible administrator device was found.")
                                NavigationLink("Account recovery") { RecoveryView() }
                            }
                            ForEach(inspected.approvers, id: \.self) { FingerprintRow(title: "Authorized device", value: [model.deviceLabel($0), groupedFingerprint($0)].compactMap { $0 }.joined(separator: "\n")) }
                        }
                    }
                    if let enrollment {
                        Section("Send to an administrator") {
                            Text("Scan this code with an administrator device to review the request.")
                            DeviceRequestCode(token: enrollment.token, deviceId: enrollment.deviceId, keyId: enrollment.keyId)
                            if inspected.kind == "device_pair" || inspected.kind == "device_enroll" {
                                Text("After key registration, refresh the request on the joining device and scan it again.")
                            }
                        }
                    } else if inspected.canEnroll {
                        SettingsAction("Let this device approve future requests") { Task { await enroll() } }
                    }
                    SettingsAction("Back") { edit("") }
                } else if inspected.route == "refresh" {
                    Text("Refresh the request on the joining device and scan it again.")
                } else if inspected.route == "done" {
                    Label("Completed", systemImage: "checkmark.circle")
                }
            }
            if working { ProgressView() }
            if inspected?.route != "handoff" { NoticeBar(text: String(localized: "This creates a pending request. It does not authorize the device.")) }
        }
        .disabled(working)
        .privateScreen()
        .navigationTitle(LocalizedStringKey(inspected?.route == "handoff" ? "Continue on another device" : enrollmentOnly ? "Review an enrollment request" : "Add device"))
        .onAppear { visible = true }.onDisappear { visible = false }
        .approvalDestination($created, receipts: receipts, model: model)
    }

    private func inspectOrApprove() async {
        guard !working, let engine = model.engine else { return }
        let epoch = model.epoch, input = clean
        working = true; defer { working = false }
        do {
            if let kept = receipts["pair.\(input)"] { created = kept; return }
            let preview: PairPreview = try model.decode(try await engine.inspectPairingRequest(token: input))
            guard visible, epoch == model.epoch, input == clean else { return }
            guard !enrollmentOnly || preview.kind == "approval_key" else { throw MobileError.Failure(code: "UNSUPPORTED_PROTOCOL") }
            chosenRole = preview.role ?? "Administrator"
            chosenCaps = Set((preview.capabilities ?? ["ContentSign", "VaultUnlock", "RootManage"]).filter { grantableDeviceCapabilities.contains($0) })
            chosenReplaces = preview.replaces ?? ""
            inspected = preview
            if !needsOptionsStep && preview.route == "approve" {
                working = false
                await submitInspected(preview)
            }
        } catch {
            guard visible, epoch == model.epoch, input == clean else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure, ["EXPIRED", "VERSION_CONFLICT"].contains(code) {
                model.error = String(localized: "Refresh the request on the joining device and scan it again.")
            } else { model.report(error) }
        }
    }

    private struct PreflightBindings: Decodable { let requests: [ApprovalView]? }

    private func submitInspected(_ preview: PairPreview) async {
        guard !working, !quotaBlocked, !(preview.flexibleRole == true && chosenCaps.isEmpty) else { return }
        let epoch = model.epoch, input = clean
        working = true; defer { working = false }
        do {
            let roleArg = preview.flexibleRole == true ? chosenRole : nil
            let capsArg = preview.flexibleRole == true ? grantableDeviceCapabilities.filter { chosenCaps.contains($0) } : nil
            let replacesArg = preview.flexibleRole == true ? chosenReplaces : nil
            guard let engine = model.engine else { return }
            let raw = try await engine.approveDeviceEnrollment(
                token: input,
                role: roleArg,
                capabilities: capsArg,
                replaces: replacesArg
            )
            guard visible, epoch == model.epoch, input == clean else { return }
            if let preflight: PreflightBindings = try? model.decode(raw), let first = preflight.requests?.first {
                model.notice = String(localized: "After approving the wallet requests, generate a new replacement request on the new device.")
                created = first
                return
            }
            let value = try await receipts.request("pair.\(input)", model: model) { _ in raw }
            guard let value, visible, epoch == model.epoch, input == clean else { return }
            created = value
        } catch {
            guard visible, epoch == model.epoch, input == clean else { return }
            if let failure = error as? MobileError, case .Failure(let code) = failure, ["EXPIRED", "VERSION_CONFLICT"].contains(code) {
                model.error = String(localized: "Refresh the request on the joining device and scan it again.")
            } else { model.report(error) }
        }
    }

    private func enroll() async {
        guard let engine = model.engine, !working else { return }
        let epoch = model.epoch, input = clean
        working = true; defer { working = false }
        do {
            let result = try await engine.approvalKeyRequest(biometryOnly: false)
            guard visible, epoch == model.epoch, input == clean else { return }
            enrollment = try model.decode(result)
        } catch { if visible && epoch == model.epoch { model.report(error) } }
    }
}

enum QRCode {
    /// Shared because creating it is the slow part. The codes carry secrets, so nothing here keeps one.
    private static let context = CIContext(options: [.cacheIntermediates: false])

    static func image(_ text: String) -> UIImage? {
        guard !text.isEmpty else { return nil }
        let filter = CIFilter.qrCodeGenerator()
        filter.message = Data(text.utf8)
        filter.correctionLevel = "M"
        var code = filter.outputImage
        if code == nil {
            filter.correctionLevel = "L"
            code = filter.outputImage
        }
        guard let output = code?.transformed(by: CGAffineTransform(scaleX: 5, y: 5)),
              let cgImage = context.createCGImage(output, from: output.extent) else { return nil }
        return UIImage(cgImage: cgImage)
    }
}

/// A crisp white-bordered QR code that expands to full-screen width when tapped,
/// keeping dense post-quantum payloads scannable in both light and dark modes.
struct ZoomableQRCodeView: View {
    let image: UIImage
    let label: String
    var maxWidth: CGFloat = 240
    var isZoomed: Binding<Bool>?
    @State private var localZoomed = false

    private var zoomed: Binding<Bool> { isZoomed ?? $localZoomed }

    init(image: UIImage, label: String, maxWidth: CGFloat = 240, isZoomed: Binding<Bool>? = nil) {
        self.image = image
        self.label = label
        self.maxWidth = maxWidth
        self.isZoomed = isZoomed
    }

    init?(text: String, label: String, maxWidth: CGFloat = 240, isZoomed: Binding<Bool>? = nil) {
        guard let rendered = QRCode.image(text) else { return nil }
        self.image = rendered
        self.label = label
        self.maxWidth = maxWidth
        self.isZoomed = isZoomed
    }

    var body: some View {
        Button { zoomed.wrappedValue = true } label: {
            Image(uiImage: image)
                .interpolation(.none)
                .resizable()
                .scaledToFit()
                .padding(12)
                .background(Color.white, in: RoundedRectangle(cornerRadius: Theme.radius))
                .frame(maxWidth: maxWidth)
                .frame(maxWidth: .infinity)
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
        .accessibilityHint(Text("Tap to enlarge QR code"))
        .accessibilityIdentifier("qr.zoom.trigger")
        .fullScreenCover(isPresented: zoomed) {
            NavigationStack {
                GeometryReader { proxy in
                    let side = max(0, min(proxy.size.width, proxy.size.height) - 32)
                    ZStack {
                        Theme.paper.ignoresSafeArea()
                        Image(uiImage: image)
                            .interpolation(.none)
                            .resizable()
                            .scaledToFit()
                            .padding(16)
                            .frame(width: side, height: side)
                            .background(Color.white, in: RoundedRectangle(cornerRadius: Theme.radius))
                            .accessibilityLabel(label)
                            .accessibilityIdentifier("qr.zoom.image")
                    }
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
                .navigationTitle(label)
                .navigationBarTitleDisplayMode(.inline)
                .toolbar {
                    ToolbarItem(placement: .cancellationAction) {
                        Button("Close") { zoomed.wrappedValue = false }
                            .accessibilityIdentifier("qr.zoom.close")
                    }
                }
            }
        }
    }
}

/// The inviting device hosts single-approval (and backward-compatible dual-step) invitations.
struct AccountInvitationHostView: View {
    private struct Invite: Decodable {
        var id: String?
        var token: String?
        var account: String?
        var route: String?
        var approvers: [String]?
        var candidate: Candidate?
        var quota: DeviceQuotaView?
    }
    private struct Candidate: Decodable {
        let token: String
        let deviceId: String
        var deviceLabel: String?
        var devicePlatform: String?
        var kind: String?
        var principal: String?
        var code: String?
        var role: String?
        var capabilities: [String]?
        var flexibleRole: Bool?
        var replaces: String?
    }

    @Environment(SessionModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @State private var invite: Invite?
    @State private var candidate: Candidate?
    @State private var selectedReplaces: String?
    @State private var chosenRole = "Administrator"
    @State private var chosenCaps: Set<String> = ["ContentSign", "VaultUnlock", "RootManage"]
    @State private var approval: ApprovalView?
    @State private var receipt: ApprovalView?
    @State private var completedLogin = false
    @State private var finished = false
    @State private var working = false
    @State private var failure: String?
    @State private var run = UUID()

    var body: some View {
        Form {
            formContent
            if failure != nil { Button("Retry") { run = UUID() } }
        }
        .privateScreen()
        .navigationTitle("Authorize another device")
        .interactiveDismissDisabled(working || receipt != nil)
        .sheet(item: $approval) { shown in
            NavigationStack {
                ApprovalDetailView(request: shown).toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Close") { approval = nil } }
                }
            }
        }
        .task(id: run) { await watch() }
    }

    @ViewBuilder private var formContent: some View {
        if let failure { NoticeBar(text: failure) }
        if invite?.route == "handoff" {
            handoffSections
        } else if invite?.route == "quota_full" {
            quotaFullSections
        } else if finished {
            Label("Completed", systemImage: "checkmark.circle")
        } else if let receipt {
            Button("View approval") { approval = receipt }
        } else if let candidate {
            candidateSections(candidate)
        } else if completedLogin {
            Text("Waiting for device approval")
        } else if let token = invite?.token {
            tokenSections(token)
        } else if failure == nil {
            ProgressView()
        }
    }

    @ViewBuilder private var handoffSections: some View {
        Text("Continue on another device")
        let approvers = invite?.approvers ?? []
        ForEach(approvers, id: \.self) { id in
            FingerprintRow(title: "Authorized device", value: model.deviceLabel(id) ?? groupedFingerprint(id))
        }
        if approvers.isEmpty { Text("No eligible administrator device was found.") }
    }

    @ViewBuilder private var quotaFullSections: some View {
        NoticeBar(text: String(localized: "Your plan has reached its active device limit. Select an active device below to replace it directly."))
        let devices = invite?.quota?.replaceableDevices ?? []
        Section("Choose a device to replace") {
            ForEach(devices) { dev in
                Button {
                    selectedReplaces = dev.deviceId
                    run = UUID()
                } label: {
                    replaceableRowLabel(dev)
                }
            }
        }
    }

    private func replaceableRowLabel(_ dev: ReplaceableDeviceOption) -> some View {
        let titleText = dev.label ?? deviceRoleTitle(dev.role)
        let subtitleParts: [String] = [dev.platform, String(dev.deviceId.prefix(16))].compactMap { $0 }
        return VStack(alignment: .leading, spacing: 2) {
            Text(titleText).font(.body)
            Text(subtitleParts.joined(separator: " · ")).font(.footnote.monospaced()).foregroundStyle(.secondary)
        }
    }

    @ViewBuilder private func candidateSections(_ candidate: Candidate) -> some View {
        Section {
            if let code = candidate.code {
                FingerprintRow(title: "Comparison code", value: code)
            }
            if candidate.deviceLabel != nil || candidate.devicePlatform != nil {
                let parts: [String] = [candidate.deviceLabel, candidate.devicePlatform].compactMap { $0 }
                LabeledContent("Device name", value: parts.joined(separator: " · "))
            }
            FingerprintRow(title: "Device ID", value: groupedFingerprint(candidate.deviceId))
            if let principal = candidate.principal { FingerprintRow(title: "Login identity", value: principal) }
        } header: {
            Text("Device")
        } footer: {
            if candidate.code != nil { Text("Check that both devices show the same code before approving.") }
        }
        if candidate.flexibleRole == true {
            Section("Permissions") {
                Picker("Role", selection: Binding(
                    get: { chosenRole },
                    set: { next in
                        chosenRole = next
                        chosenCaps = next == "Administrator"
                            ? ["ContentSign", "VaultUnlock", "RootManage"]
                            : ["ContentSign", "VaultUnlock"]
                    }
                )) {
                    Text(deviceRoleTitle("Administrator")).tag("Administrator")
                    Text(deviceRoleTitle("Member")).tag("Member")
                }
                ForEach(grantableDeviceCapabilities, id: \.self) { cap in
                    Toggle(deviceCapabilityTitle(cap), isOn: Binding(
                        get: { chosenCaps.contains(cap) },
                        set: { on in if on { chosenCaps.insert(cap) } else { chosenCaps.remove(cap) } }
                    )).disabled(chosenRole == "Member" && cap == "RootManage")
                }
            }
        } else {
            Section("Permissions") {
                if let role = candidate.role { LabeledContent("Role", value: deviceRoleTitle(role)) }
                ForEach(candidate.capabilities ?? [], id: \.self) { Text(deviceCapabilityTitle($0)) }
            }
        }
        Button(LocalizedStringKey(candidate.kind == "login_binding" ? "Review binding" : "Review")) {
            Task { await review(candidate) }
        }.disabled(working || (candidate.flexibleRole == true && chosenCaps.isEmpty))
    }

    @ViewBuilder private func tokenSections(_ token: String) -> some View {
        if let account = model.session?.account { FingerprintRow(title: "Account ID", value: account) }
        if let replaces = selectedReplaces {
            FingerprintRow(title: "Replaces device", value: groupedFingerprint(replaces))
        }
        if let qr = QRCode.image(token) {
            ZoomableQRCodeView(image: qr, label: String(localized: "Authorize another device"), maxWidth: 280)
        }
        ShareLink(item: token) { Label("Share request", systemImage: "square.and.arrow.up") }
        Text("On the new device, choose Open an existing account and scan this code.")
    }

    private func adoptCandidate(_ next: Candidate) async {
        var enriched = next
        if next.kind != "login_binding", let engine = model.engine,
           let inspected: PairApprovalView.PairPreview = try? model.decode(try await engine.inspectPairingRequest(token: next.token)) {
            enriched.deviceLabel = inspected.deviceLabel
            enriched.devicePlatform = inspected.devicePlatform
            enriched.flexibleRole = inspected.flexibleRole
            enriched.role = inspected.role ?? enriched.role
            enriched.capabilities = inspected.capabilities ?? enriched.capabilities
            enriched.replaces = inspected.replaces ?? selectedReplaces
            enriched.principal = inspected.principal ?? enriched.principal
        }
        chosenRole = enriched.role ?? "Administrator"
        chosenCaps = Set((enriched.capabilities ?? ["ContentSign", "VaultUnlock", "RootManage"]).filter { grantableDeviceCapabilities.contains($0) })
        candidate = enriched
    }

    private func watch() async {
        guard let engine = model.engine else { return }
        invite = nil; candidate = nil; receipt = nil; approval = nil; finished = false; completedLogin = false; failure = nil
        var id: String?
        defer { if let id { Task { try? await engine.cancelAccountInvitation(id: id) } } }
        do {
            let result: Invite = try model.decode(try await engine.startDeviceInvitation(replaces: selectedReplaces))
            id = result.id
            guard !Task.isCancelled else { return }
            invite = result
            guard let id else { return }
            let transient: Set<String> = ["UNAVAILABLE", "NETWORK_UNAVAILABLE", "EXECUTION_UNKNOWN", "POLICY_STALE", "SYNC_BUSY"]
            while !Task.isCancelled && !finished {
                try await Task.sleep(for: .seconds(2))
                guard scenePhase == .active, !working else { continue }
                do {
                    if let receipt {
                        let status: ApprovalView = try model.decode(try await engine.approval(id: receipt.id))
                        failure = nil
                        if status.state == "done" {
                            if candidate?.kind == "login_binding" { completedLogin = true } else { finished = true }
                            self.receipt = nil; candidate = nil
                        } else if ["rejected", "cancelled", "expired", "failed"].contains(status.state) {
                            self.receipt = nil; candidate = nil; approval = nil; invite = nil
                            failure = String(localized: "Refresh the request on the joining device and scan it again."); return
                        }
                    } else if candidate == nil {
                        let result: Invite = try model.decode(try await engine.accountInvitationStatus(id: id))
                        failure = nil
                        if let incoming = result.candidate, (incoming.kind != "login_binding" || !completedLogin) {
                            await adoptCandidate(incoming)
                        }
                    }
                } catch let err as MobileError where !Task.isCancelled {
                    if case .Failure(let code) = err, transient.contains(code) {
                        model.reportBackground(err)
                        try await Task.sleep(for: .seconds(3))
                        continue
                    }
                    throw err
                }
            }
        } catch {
            if !Task.isCancelled {
                invite = nil; candidate = nil; receipt = nil
                model.report(error)
                failure = model.error
            }
        }
    }

    private func review(_ candidate: Candidate) async {
        guard !working, let engine = model.engine else { return }
        working = true; defer { working = false }
        failure = nil
        do {
            let result: ObjectSnapshot
            if candidate.kind == "login_binding" {
                result = try await engine.reviewBinding(token: candidate.token)
            } else {
                let roleArg = candidate.flexibleRole == true ? chosenRole : nil
                let capsArg = candidate.flexibleRole == true ? grantableDeviceCapabilities.filter { chosenCaps.contains($0) } : nil
                let replacesArg = candidate.replaces ?? selectedReplaces
                result = try await engine.approveDeviceEnrollment(
                    token: candidate.token,
                    role: roleArg,
                    capabilities: capsArg,
                    replaces: replacesArg
                )
            }
            struct PreflightBindings: Decodable { let requests: [ApprovalView]? }
            if let preflight: PreflightBindings = try? model.decode(result), let first = preflight.requests?.first {
                model.notice = String(localized: "After approving the wallet requests, generate a new replacement request on the new device.")
                approval = first
                return
            }
            receipt = try model.decode(result)
            approval = receipt
        } catch {
            if let err = error as? MobileError, case .Failure(let code) = err, ["EXPIRED", "VERSION_CONFLICT"].contains(code) {
                failure = String(localized: "Refresh the request on the joining device and scan it again.")
            } else {
                model.report(error)
                failure = model.error
            }
        }
    }
}
