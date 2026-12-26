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

/// The request stays current and the screen notices the approval by itself:
/// nothing here asks the person to check or to start again.
struct PairView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var token: String?
    @State private var expires = Date.distantPast
    @State private var qrImage: UIImage?
    @State private var needsLogin = false
    @State private var paused = false
    @State private var checking = false
    private var preparing: Bool { model.session?.state == "root_required" }
    var body: some View {
        List {
            HStack(spacing: 12) {
                ObjectIcon(name: "iphone")
                VStack(alignment: .leading, spacing: 4) {
                    Text("Authorize this iPhone").font(.title2.bold())
                    Text("Your existing device makes the final decision.").font(.subheadline).foregroundStyle(.secondary)
                }
            }.listRowBackground(Color.clear)
            if preparing {
                NoticeBar(text: String(localized: "Approved. Preparing your vault…"))
            } else {
                Button { model.showingJoinAccount = true } label: {
                    Label("Open an existing account", systemImage: "person.crop.circle")
                }.accessibilityIdentifier("pair.desktop")
                if let token {
                    if let image = qrImage { ZoomableQRCodeView(image: image, label: String(localized: "Device pairing request QR code")) }
                    FingerprintRow(title: "Device ID", value: groupedFingerprint(model.session?.deviceId ?? ""))
                    LabeledContent("Expires") { Text(expires, style: .relative) }
                    ShareLink(item: token) { SettingsActionLabel("Share pairing request", systemImage: "square.and.arrow.up") }
                    SettingsAction("Refresh") { Task { await request() } }
                    CopyButton("Copy pairing request", value: token, centered: true)
                } else if model.engine != nil { ProgressView().frame(maxWidth: .infinity) }
            }
            if paused {
                SettingsAction("Unlock workspace") { Task { paused = false; await refresh() } }.disabled(checking)
            }
            if needsLogin {
                NoticeBar(text: String(localized: "Sign in again to unlock your encrypted workspace on this iPhone."))
                SettingsAction("Continue with Internet Identity") {
                    Task { if await model.login(usingInternetIdentity: true) { needsLogin = false } }
                }.disabled(model.busy)
            }
            if !preparing { NoticeBar(text: String(localized: "On the authorized device, open Approvals and review this device's full fingerprint, role and permissions. Scanning never approves automatically.")) }
            NavigationLink("All devices lost?") { RecoveryView() }
        }.privateScreen().navigationTitle("Join account")
            .task(id: model.epoch) { await watch() }
            .onChange(of: model.session?.state) {
                if model.session?.state == "logged_out" || (model.session?.state == "locked" && !paused && !needsLogin) { dismiss() }
            }
    }

    private func watch() async {
        guard model.engine != nil else { return }
        if model.session?.state == "pairing_required" { await request() }
        while !Task.isCancelled {
            try? await Task.sleep(for: .seconds(5))
            guard !Task.isCancelled else { return }
            if model.showingJoinAccount { continue }
            if model.session?.state == "pairing_required" && !paused && expires <= .now { await request() }
            if !needsLogin && !paused && ["pairing_required", "root_required"].contains(model.session?.state ?? "") { await refresh() }
        }
    }

    private func request() async {
        do {
            if let result = try await model.engine?.pairRequest() {
                // Pairing is available before a content root is opened.
                token = try CoreJSON.decode(String.self, from: result.json); expires = .now.addingTimeInterval(270)
                qrImage = token.flatMap(QRCode.image)
            }
        } catch { model.reportBackground(error) }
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

/// Scan or paste a request, then decide on the approval screen, which shows the
/// device's full fingerprint, role and permissions. Nothing is authorized before that.
struct PairApprovalView: View {
    var enrollmentOnly = false
    @Environment(SessionModel.self) private var model
    @State private var token = ""
    @State private var created: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    @State private var working = false
    @State private var inspected: PairPreview?
    @State private var enrollment: EnrollmentRequest?
    @State private var visible = false
    struct PairPreview: Decodable {
        let kind, route: String
        let deviceId, principal: String?
        let approvers: [String]
        let canEnroll: Bool
        let keyId: String?
    }
    private func edit(_ value: String) {
        token = value; inspected = nil; enrollment = nil
    }
    private var clean: String { token.trimmingCharacters(in: .whitespacesAndNewlines) }
    var body: some View {
        Form {
            if inspected?.route != "handoff" {
                Section("Device request") { TextField("Paste pairing request", text: Binding(get: { token }, set: edit), axis: .vertical).lineLimit(3...6).textInputAutocapitalization(.never).autocorrectionDisabled().environment(\.layoutDirection, .leftToRight) }
                QRCodeScanButton { text in
                    edit(text)
                    Task { await review() }
                }
                SettingsAction("Review request", prominent: true) { Task { await review() } }.disabled(clean.isEmpty || receipts["pair.\(clean)"] != nil)
                ApprovalReceiptRow(receipts: receipts, key: "pair.\(clean)") { created = $0 }
            }
            if let inspected {
                if let principal = inspected.principal { FingerprintRow(title: "Login identity", value: principal) }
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
                            if inspected.kind == "device_pair" { Text("After key registration, refresh the request on the joining device and scan it again.") }
                        }
                    } else if inspected.canEnroll {
                        SettingsAction("Let this device approve future requests") { Task { await enroll() } }
                    }
                    SettingsAction("Back") { edit("") }
                } else if inspected.route == "refresh" { Text("Refresh the request on the joining device and scan it again.") }
                else if inspected.route == "done" { Label("Completed", systemImage: "checkmark.circle") }
            }
            if working { ProgressView() }
            if inspected?.route != "handoff" { NoticeBar(text: String(localized: "This creates a pending request. It does not authorize the device.")) }
        }.disabled(working).privateScreen().navigationTitle(LocalizedStringKey(inspected?.route == "handoff" ? "Continue on another device" : enrollmentOnly ? "Review an enrollment request" : "Add device"))
            .onAppear { visible = true }.onDisappear { visible = false }
            .approvalDestination($created, receipts: receipts, model: model)
    }

    private func review() async {
        guard !working, let engine = model.engine else { return }
        let epoch = model.epoch, input = clean
        working = true; defer { working = false }
        do {
            // The same pairing request opens its existing approval again, as on the desktop.
            if let kept = receipts["pair.\(input)"] { created = kept; return }
            let inspected: PairPreview = try model.decode(try await engine.inspectPairingRequest(token: input))
            guard visible, epoch == model.epoch, input == clean else { return }
            guard !enrollmentOnly || inspected.kind == "approval_key" else { throw MobileError.Failure(code: "UNSUPPORTED_PROTOCOL") }
            let firstLoginPreview = inspected.kind == "login_binding" && self.inspected?.principal != inspected.principal
            self.inspected = inspected
            guard !firstLoginPreview, inspected.route == "approve" else { return }
            let value = try await receipts.request("pair.\(input)", model: model) { engine in
                if inspected.kind == "login_binding" { return try await engine.reviewBinding(token: input) }
                guard let device = inspected.deviceId else { throw MobileError.Failure(code: "INTEGRITY_FAILED") }
                if inspected.kind == "approval_key" { return try await engine.approveApprovalKey(token: input, device: device) }
                return try await engine.approvePairingRequest(token: input, device: device)
            }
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

/// The inviting device keeps both approvals in the same presentation.
struct AccountInvitationHostView: View {
    private struct Invite: Decodable {
        var id: String?
        var token: String?
        var account: String?
        var route: String?
        var approvers: [String]?
        var candidate: Candidate?
    }
    private struct Candidate: Decodable {
        let token: String
        let deviceId: String
        var kind: String?
        var principal: String?
        var code: String?
        var role: String?
        var capabilities: [String]?
    }
    @Environment(SessionModel.self) private var model
    @Environment(\.scenePhase) private var scenePhase
    @State private var invite: Invite?
    @State private var candidate: Candidate?
    @State private var approval: ApprovalView?
    @State private var receipt: ApprovalView?
    @State private var completedLogin = false
    @State private var finished = false
    @State private var working = false
    @State private var failure: String?
    @State private var run = UUID()

    var body: some View {
        Form {
            if let failure { NoticeBar(text: failure) }
            if invite?.route == "handoff" {
                Text("Continue on another device")
                ForEach(invite?.approvers ?? [], id: \.self) { FingerprintRow(title: "Authorized device", value: model.deviceLabel($0) ?? groupedFingerprint($0)) }
                if invite?.approvers?.isEmpty == true { Text("No eligible administrator device was found.") }
            } else if finished { Label("Completed", systemImage: "checkmark.circle") }
            else if let receipt {
                Button("View approval") { approval = receipt }
            } else if let candidate {
                if let code = candidate.code { FingerprintRow(title: "Comparison code", value: code); Text("Check that both devices show the same code before approving.") }
                FingerprintRow(title: "Device ID", value: groupedFingerprint(candidate.deviceId))
                if let principal = candidate.principal { FingerprintRow(title: "Login identity", value: principal) }
                if let role = candidate.role { LabeledContent("Role", value: deviceRoleTitle(role)) }
                ForEach(candidate.capabilities ?? [], id: \.self) { Text(deviceCapabilityTitle($0)) }
                Button(LocalizedStringKey(candidate.kind == "login_binding" ? "Review binding" : "Review")) { Task { await review(candidate) } }.disabled(working)
            } else if completedLogin { Text("Waiting for device approval") }
            else if let token = invite?.token {
                if let account = model.session?.account { FingerprintRow(title: "Account ID", value: account) }
                if let qr = QRCode.image(token) { ZoomableQRCodeView(image: qr, label: String(localized: "Authorize another device"), maxWidth: 280) }
                ShareLink(item: token) { Label("Share request", systemImage: "square.and.arrow.up") }
                Text("On the new device, choose Open an existing account and scan this code.")
            } else if failure == nil { ProgressView() }
            if failure != nil { Button("Retry") { run = UUID() } }
        }.privateScreen().navigationTitle("Authorize another device")
            .sheet(item: $approval) { shown in
                NavigationStack { ApprovalDetailView(request: shown).toolbar {
                    ToolbarItem(placement: .cancellationAction) { Button("Close") { approval = nil } }
                } }
            }
            .task(id: run) { await watch() }
    }

    private func watch() async {
        guard let engine = model.engine else { return }
        invite = nil; candidate = nil; receipt = nil; approval = nil; finished = false; completedLogin = false; failure = nil
        var id: String?
        defer { if let id { Task { try? await engine.cancelAccountInvitation(id: id) } } }
        do {
            let result: Invite = try model.decode(try await engine.startAccountInvitation())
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
                        if result.candidate?.kind != "login_binding" || !completedLogin { candidate = result.candidate }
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
            let result = candidate.kind == "login_binding" ? try await engine.reviewBinding(token: candidate.token) : try await engine.approvePairingRequest(token: candidate.token, device: candidate.deviceId)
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
