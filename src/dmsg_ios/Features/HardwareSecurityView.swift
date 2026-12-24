import SwiftUI
@preconcurrency import DMsgCore

struct HardwareSecurityStatus: Decodable {
    struct Key: Decodable {
        let keyId: String
        let registeredAt: UInt64
        let registeredBy: String
        let here: Bool
        let biometryOnly: Bool?
        let fingerprintsChanged: Bool?
    }
    struct Device: Decodable, Identifiable {
        let deviceId: String
        let thisDevice: Bool
        let keyId: String?
        var id: String { deviceId }
    }
    struct Unprotected: Decodable { let backgroundOnline: Bool; let residentAgents: UInt64 }
    var remoteKnown: Bool? = nil
    var localKnown: Bool? = nil
    let available: Bool
    let canManagePolicy: Bool
    let deviceBound: Bool
    let boundKeyAvailable: Bool?
    let biometry: Bool
    let key: Key?
    let waiting: [String]
    let policy: [String]
    let devices: [Device]
    let boundBiometryOnly: Bool?
    let hardwareTier: String?
    let boundTier: String?
    let bindingUpgradeAvailable: Bool?
    let unprotected: Unprotected
}

struct HardwareSecurityView: View {
    @Environment(SessionModel.self) private var model
    @State private var display = DisplayLoad()
    @State private var visible = true
    @State private var status: HardwareSecurityStatus?
    @State private var request: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    @State private var busy = false
    @State private var loading = true
    @State private var biometryOnly = false
    @State private var policy: Set<String> = []
    @State private var bindingChange: Bool?
    @State private var enrollmentRequest: EnrollmentRequest?
    @State private var local: LocalOnly?
    @State private var scope: UInt64 = 0
    struct Draft: Codable { let policy: Set<String>; let biometry: Bool }
    private var dirty: Bool { status != nil && (policy != Set(status?.policy ?? [])) }
    private let controlPurposes: Set<String> = ["account_control", "device_control", "principal_control"]

    var body: some View {
        Form {
            DisplayLoadStatus(state: display) { Task { await load() } }
            if let status {
                Section {
                    LabeledContent("Hardware approval key", value: status.remoteKnown == false || status.localKnown == false ? String(localized: "Unavailable") : status.key?.here == true ? String(localized: "Registered on this device") : String(localized: "Not registered"))
                    if let key = status.key {
                        FingerprintRow(title: "Key fingerprint", value: key.keyId)
                        if key.fingerprintsChanged == true { NoticeBar(text: String(localized: "Enrolled biometrics changed. Register a replacement key before relying on this key.")) }
                    }
                    if status.localKnown != false && !status.available { NoticeBar(text: String(localized: "Secure Enclave is unavailable on this device.")) }
                    Toggle("Biometrics only", isOn: $biometryOnly).disabled(!status.biometry || busy)
                    if !status.policy.contains("account_control") || status.key?.here == true && status.key?.fingerprintsChanged != true {
                        SettingsAction(LocalizedStringKey(status.key?.here == true ? "Review replacement key" : "Review key registration")) { Task { await register() } }
                            .disabled(!status.available || busy || receipts["hardware.key"] != nil)
                    }
                    SettingsAction(LocalizedStringKey(status.key?.here == true ? "Create an administrator enrollment request" : "Let this device approve future requests")) { Task { await enrollment() } }
                        .disabled(!status.available || busy)
                    if status.key != nil {
                        SettingsAction("Review retiring this approval key", role: .destructive) { Task { await retire(nil) } }.disabled(busy || receipts["hardware.key"] != nil)
                    }
                    ApprovalReceiptRow(receipts: receipts, key: "hardware.key") { request = $0 }
                } header: { Text("This device") } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Quick unlock opens this workspace. Device binding limits which device can unlock it. Hardware approval protects sensitive account actions.")
                        Text("Biometrics-only keys cannot use the device passcode and may stop working when enrolled biometrics change.")
                    }
                }.disabled(status.remoteKnown == false || status.localKnown == false)
                if let enrollmentRequest {
                    Section {
                        DeviceRequestCode(token: enrollmentRequest.token, deviceId: enrollmentRequest.deviceId, keyId: enrollmentRequest.keyId)
                        CopyButton("Copy enrollment request", value: enrollmentRequest.token, centered: true)
                    } header: { Text("Send to an administrator") } footer: {
                        Text("Share this request with an authorized administrator. It does not register or approve the key by itself.")
                    }
                }
                if status.localKnown == false {
                    LabeledContent("Device-bound workspace", value: String(localized: "Unavailable"))
                } else {
                    Section {
                        Toggle("Require this device to unlock", isOn: Binding(get: { status.deviceBound }, set: { bindingChange = $0 })).disabled(busy || !status.available)
                            .confirmationDialog(LocalizedStringKey(bindingChange == true ? "Bind this workspace to this iPhone?" : "Remove device binding?"),
                                isPresented: Binding(get: { bindingChange != nil }, set: { if !$0 { bindingChange = nil } })) {
                                Button(LocalizedStringKey(bindingChange == true ? "Bind workspace" : "Remove device binding"), role: bindingChange == true ? nil : .destructive) {
                                    if let enabled = bindingChange { Task { await bindWorkspace(enabled) } }
                                }
                            } message: { Text("This changes local unlock protection. System authentication may be required. No account recovery or other device is changed.") }
                        LocalOnlyWarning(value: local)
                        if status.deviceBound {
                            LabeledContent("Unlock policy", value: status.boundBiometryOnly == true ? String(localized: "Biometrics only") : String(localized: "System authentication"))
                            if let tier = status.boundTier ?? status.hardwareTier {
                                LabeledContent("Protection tier") {
                                    Text(tier).font(.footnote.monospaced()).foregroundStyle(.secondary).environment(\.layoutDirection, .leftToRight)
                                }
                            }
                            if status.bindingUpgradeAvailable == true, let tier = status.hardwareTier {
                                NoticeBar(text: String(localized: "A stronger local hardware tier (\(tier)) is available. Upgrade this device binding without unbinding."))
                                SettingsAction("Upgrade hardware protection") { Task { await upgradeBinding() } }.disabled(busy)
                            }
                            if status.boundKeyAvailable == false {
                                NoticeBar(text: String(localized: "The local binding key is unavailable. Keep this workspace and review your recovery options before locking it."))
                            }
                        } else if let tier = status.hardwareTier {
                            LabeledContent("Protection tier") {
                                Text(tier).font(.footnote.monospaced()).foregroundStyle(.secondary).environment(\.layoutDirection, .leftToRight)
                            }
                        }
                        if status.unprotected.backgroundOnline || status.unprotected.residentAgents > 0 {
                            NoticeBar(text: String(localized: "Background signing and resident agent capabilities are separate from this workspace lock."))
                        }
                    } header: { Text("Device-bound workspace") } footer: {
                        Text("Binding protects this local workspace even after a new login. Keep another authorized device or a recovery path before changing it.")
                    }
                }
                if status.remoteKnown != false {
                    Section {
                        let submitted = receipts["hardware.policy"] != nil
                        Toggle("Account, devices and identities", isOn: Binding(
                            get: { !policy.isDisjoint(with: controlPurposes) },
                            set: { if $0 { policy.formUnion(controlPurposes) } else { policy.removeAll() } })).disabled(submitted)
                        purposeToggle("Payments", purpose: "payment").disabled(submitted || policy.isDisjoint(with: controlPurposes))
                        purposeToggle("Attestations", purpose: "attestation").disabled(submitted || policy.isDisjoint(with: controlPurposes))
                        SettingsAction("Review hardware policy changes") { Task { await changePolicy() } }
                            .disabled(busy || submitted || policy == Set(status.policy))
                        ApprovalReceiptRow(receipts: receipts, key: "hardware.policy") { request = $0 }
                    } header: { Text("Require hardware approval") } footer: {
                        Text("Account, device and identity protection changes together. A required approval cannot fall back to an ordinary confirmation dialog.")
                    }.disabled(busy || !status.canManagePolicy || status.localKnown == false)
                    Section("Other devices") {
                        ForEach(status.devices) { device in
                            VStack(alignment: .leading, spacing: 8) {
                                Text(LocalizedStringKey(device.thisDevice ? "This iPhone" : "Authorized device")).font(.headline)
                                FingerprintRow(title: "Device ID", value: device.deviceId)
                                if let key = device.keyId {
                                    FingerprintRow(title: "Key fingerprint", value: key)
                                    if !device.thisDevice {
                                        Button("Review retiring this approval key", role: .destructive) { Task { await retire(device.deviceId) } }
                                            .disabled(busy || !status.canManagePolicy || receipts["hardware.key.\(device.deviceId)"] != nil)
                                        ApprovalReceiptRow(receipts: receipts, key: "hardware.key.\(device.deviceId)") { request = $0 }
                                    }
                                } else { Text("No registered approval key").font(.footnote).foregroundStyle(.secondary) }
                            }.buttonStyle(.borderless).padding(.vertical, 4)
                        }
                    }.disabled(status.localKnown == false)
                }
                Section("Review an enrollment request") {
                    NavigationLink("Scan device request") { PairApprovalView(enrollmentOnly: true) }
                }
            } else if loading { ProgressView() }
            else { SettingsAction("Retry loading hardware security") { Task { await load() } } }
        }.disabled(busy).privateScreen().onAppear { visible = true }.onDisappear { visible = false }.navigationTitle("Hardware security").navigationBarTitleDisplayMode(.inline).confirmLeavingDraft(dirty)
            .task { scope = model.viewGeneration; await load(force: false) }
            .onDisappear { if dirty { model.keepFormDraft("hardware", value: Draft(policy: policy, biometry: biometryOnly), generation: scope) } }.refreshable { await load() }
            .approvalDestination($request, receipts: receipts, model: model)
    }

    private func purposeToggle(_ title: LocalizedStringKey, purpose: String) -> some View {
        Toggle(title, isOn: Binding(get: { policy.contains(purpose) }, set: { if $0 { policy.insert(purpose) } else { policy.remove(purpose) } }))
    }

    private func load(force: Bool = true) async {
        let editing = dirty, previousPolicy = policy, previousBiometry = biometryOnly
        loading = true; defer { loading = false }
        let epoch = model.epoch
        await display.load(model, kind: "hardware-security", force: force) { (next: HardwareSecurityStatus) in
            guard epoch == model.epoch && visible else { return }
            let unchanged = !dirty && (status != nil || !editing && policy == previousPolicy && biometryOnly == previousBiometry)
            status = next
            if unchanged { policy = Set(next.policy); biometryOnly = next.key?.biometryOnly ?? next.boundBiometryOnly ?? false }
            if let draft = model.formDraft("hardware", as: Draft.self) {
                policy = draft.policy; biometryOnly = draft.biometry
                model.settingsDrafts.removeValue(forKey: "hardware")
            }
        }
        local = await LocalOnly.load(model)
        await receipts.settle(model)
    }

    /// A change under `key` keeps its request until it ends, as on the desktop.
    private func approval(_ key: String? = nil, _ action: @MainActor (MobileEngine) async throws -> ObjectSnapshot) async {
        guard let engine = model.engine, !busy else { return }
        let epoch = model.epoch; busy = true; model.activity()
        defer { busy = false }
        do {
            let shown: ApprovalView?
            if let key { shown = try await receipts.request(key, model: model, create: action) }
            else { shown = try model.decode(try await action(engine)) }
            guard let shown, epoch == model.epoch && visible else { return }; request = shown
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func register() async { await approval("hardware.key") { try await $0.registerApprovalKey(biometryOnly: biometryOnly) } }
    private func retire(_ device: String?) async {
        await approval(device.map { "hardware.key.\($0)" } ?? "hardware.key") { try await $0.retireApprovalKey(device: device) }
    }
    private func changePolicy() async { await approval("hardware.policy") { try await $0.setHardwarePolicy(purposes: policy.sorted()) } }

    private func enrollment() async {
        guard let engine = model.engine, !busy else { return }
        let epoch = model.epoch; busy = true; model.activity()
        defer { busy = false }
        do {
            let result = try await engine.approvalKeyRequest(biometryOnly: biometryOnly)
            guard epoch == model.epoch && visible else { return }
            enrollmentRequest = try model.decode(result)
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func bindWorkspace(_ enabled: Bool) async {
        bindingChange = nil
        guard let engine = model.engine, !busy else { return }
        let epoch = model.epoch; busy = true; model.activity()
        defer { busy = false }
        do {
            model.invalidateSystemExports()
            _ = try await engine.setDeviceBound(enabled: enabled, biometryOnly: enabled && biometryOnly)
            guard epoch == model.epoch && visible else { return }; await model.updateSession()
            if model.session?.state == "unlocked" { await load() }
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }

    private func upgradeBinding() async {
        guard let engine = model.engine, !busy else { return }
        let epoch = model.epoch; busy = true; model.activity()
        defer { busy = false }
        do {
            model.invalidateSystemExports()
            _ = try await engine.migrateDeviceBound()
            guard epoch == model.epoch && visible else { return }; await model.updateSession()
            if model.session?.state == "unlocked" { await load() }
        } catch { if epoch == model.epoch && visible { model.report(error) } }
    }
}

struct FingerprintRow: View {
    let title: LocalizedStringKey
    let value: String
    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title).font(.footnote).foregroundStyle(.secondary)
            Text(value).font(.footnote.monospaced()).textSelection(.enabled)
                .environment(\.layoutDirection, .leftToRight).fixedSize(horizontal: false, vertical: true)
        }
    }
}
