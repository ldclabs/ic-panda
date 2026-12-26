import SwiftUI
@preconcurrency import DMsgCore

struct DevicesView: View {
    @Environment(SessionModel.self) private var model
    @State private var display = DisplayLoad()
    @State private var devices: [DeviceInfo] = []
    @State private var copies: [MovedCopy] = []
    @State private var handovers: [Succession] = []
    @State private var auxiliaryFailed = false
    struct AccountDevices: Decodable { let devices: [DeviceInfo] }
    private var canManage: Bool { devices.contains { $0.current && $0.managesAccount } }

    private func displayTitle(_ device: DeviceInfo) -> String {
        if let synced = device.label, !synced.isEmpty { return synced }
        if let local = model.deviceLabel(device.id), !local.isEmpty { return local }
        return device.current ? String(localized: "This iPhone") : deviceRoleTitle(device.role)
    }

    var body: some View {
        List {
            DisplayLoadStatus(state: display) { Task { await load(force: true) } }
            Section {
                if canManage {
                    NavigationLink { AccountInvitationHostView() } label: {
                        DeviceChoice(title: "Authorize another device", detail: "Add a device and keep using this one.")
                    }
                }
                NavigationLink("Scan device request") { PairApprovalView() }
                NavigationLink { SuccessionsView() } label: {
                    DeviceChoice(title: "Replace a device", detail: "Move this device’s role to its replacement.")
                }.accessibilityIdentifier("devices.succession")
                NavigationLink { DeviceTransferView() } label: {
                    DeviceChoice(title: "Transfer between devices", detail: "Copy files between two authorized devices.")
                }.accessibilityIdentifier("devices.transfer")
            } footer: {
                if display.loaded && !canManage { Text("An administrator device is required to change account security.") }
            }
            SettingsLoadStatus(loading: false, failed: auxiliaryFailed) { Task { await load(force: true) } }
            MovedImportSection(copies: copies, handovers: handovers) { await load() }
            Section("Authorized devices") {
                ForEach(devices) { device in
                    NavigationLink { DeviceDetail(device: device, canManage: canManage) } label: {
                        HStack(spacing: 10) {
                            ObjectIcon(name: device.current ? "iphone" : "laptopcomputer.and.iphone")
                            VStack(alignment: .leading, spacing: 2) {
                                Text(displayTitle(device)).font(.headline)
                                Text([device.platform, deviceRoleTitle(device.role), String(device.deviceId.prefix(12))].compactMap { $0 }.joined(separator: " · "))
                                    .font(.subheadline).lineLimit(1).foregroundStyle(.secondary)
                                if device.revokedAt != nil { Text("Revoked").font(.footnote).foregroundStyle(.red) }
                            }
                        }
                    }.compactObjectRow()
                }
            }
        }.privateScreen().navigationTitle("Devices").task(id: model.contentRevision) { await load(force: true) }.refreshable { await load(force: true) }
    }

    private func load(force: Bool = false) async {
        #if DEBUG
        if let fixture = model.storePreviewDevices() { devices = fixture; return }
        #endif
        guard let engine = model.engine else { return }
        await display.load(model, kind: "account-summary", force: force) { (account: AccountDevices) in devices = account.devices }
        let account = model.session?.account, epoch = model.epoch
        do {
            let moved: [MovedCopy] = try model.decode(try await engine.movedCopies())
            let next: [Succession] = try model.decode(try await engine.successions())
            guard epoch == model.epoch, !Task.isCancelled else { return }
            copies = moved.filter { $0.account != nil && $0.account == account }; handovers = next; auxiliaryFailed = false
        } catch { if epoch == model.epoch, !Task.isCancelled { auxiliaryFailed = true } }
    }
}

struct DeviceInfo: Decodable, Identifiable {
    let deviceId: String; let role: String; let capabilities: [String]
    let addedAt: UInt64; let addedBy: String?; let revokedAt: UInt64?; let current: Bool
    var label: String? = nil; var platform: String? = nil
    var id: String { deviceId }
    var managesAccount: Bool { revokedAt == nil && role.lowercased() == "administrator" && capabilities.contains("RootManage") }
}

struct DeviceDetail: View {
    @State private var display = DisplayLoad()
    let device: DeviceInfo
    var canManage = false
    @Environment(SessionModel.self) private var model
    @State private var request: ApprovalView?
    @State private var receipts = ApprovalReceipts()
    @State private var confirming = false
    @State private var working = false
    @State private var label = ""
    @State private var selectedCaps: Set<String> = []
    @State private var capsInitialized = false
    @State private var current: DeviceInfo?
    @State private var permission: Bool?
    @State private var failed = false

    private func resolvedLabel(_ info: DeviceInfo) -> String {
        info.label ?? model.deviceLabel(info.id) ?? ""
    }

    private func grantableSet(_ caps: [String]) -> Set<String> {
        Set(caps.filter { grantableDeviceCapabilities.contains($0) })
    }

    var body: some View {
        let device = current ?? self.device
        let canManage = permission ?? self.canManage
        let editablePermissions = device.revokedAt == nil && canManage && receipts["device.caps"] == nil
        let capsChanged = selectedCaps != grantableSet(device.capabilities)
        List {
            SettingsLoadStatus(loading: false, failed: failed) { Task { await refresh() } }
            if device.revokedAt == nil {
                Section {
                    SettingsField("Device name") { TextField("Device name", text: $label) }
                    SettingsAction("Save settings", prominent: true) {
                        Task {
                            working = true; defer { working = false }
                            if await model.saveDeviceLabel(device.id, label: label) {
                                model.notice = String(localized: "Saved")
                            }
                        }
                    }
                    .disabled(working || label.trimmingCharacters(in: .whitespacesAndNewlines) == resolvedLabel(device))
                } header: { Text("Device name") } footer: {
                    Text("Encrypted end to end and synced across your devices.")
                }
            }
            Section("Device") {
                LabeledContent("Role", value: deviceRoleTitle(device.role))
                if let platform = device.platform, !platform.isEmpty {
                    LabeledContent("Platform", value: platform)
                }
                FingerprintRow(title: "Device ID", value: device.deviceId)
                CopyButton("Copy device ID", value: device.deviceId, centered: true)
                if let revoked = device.revokedAt { LabeledContent("Revoked") { Text(Date(timeIntervalSince1970: Double(revoked) / 1000), style: .date) } }
                LabeledContent("Added") { Text(Date(timeIntervalSince1970: Double(device.addedAt) / 1000), style: .date) }
                if let source = device.addedBy { LabeledContent("Approved by") { Text(source).font(.footnote.monospaced()).textSelection(.enabled) } }
            }
            Section("Permissions") {
                if device.revokedAt == nil && canManage {
                    ForEach(grantableDeviceCapabilities, id: \.self) { cap in
                        Toggle(deviceCapabilityTitle(cap), isOn: Binding(
                            get: { selectedCaps.contains(cap) },
                            set: { on in if on { selectedCaps.insert(cap) } else { selectedCaps.remove(cap) } }
                        )).disabled(working || !editablePermissions || (device.role.lowercased() == "member" && cap == "RootManage"))
                    }
                    SettingsAction("Review permission changes", prominent: true) {
                        Task { await submitCapabilities(device) }
                    }.disabled(working || !editablePermissions || !capsChanged || selectedCaps.isEmpty)
                    ApprovalReceiptRow(receipts: receipts, key: "device.caps") { request = $0 }
                } else {
                    ForEach(device.capabilities, id: \.self) { Text(deviceCapabilityTitle($0)) }
                }
            }
            if device.revokedAt == nil && !device.current {
                Section {
                    SettingsAction("Revoke this device", role: .destructive) { confirming = true }.disabled(working || !canManage || receipts["device.revoke"] != nil)
                        .confirmationDialog("Create a revocation request?", isPresented: $confirming) {
                            Button("Review revocation", role: .destructive) { Task {
                                guard !working, canManage else { return }; working = true; defer { working = false }
                                let epoch = model.epoch
                                do {
                                    let value = try await receipts.request("device.revoke", model: model) { try await $0.revokeDevice(device: device.deviceId) }
                                    if let value, epoch == model.epoch { request = value }
                                } catch { if epoch == model.epoch { model.report(error) } }
                            } }
                        }
                    ApprovalReceiptRow(receipts: receipts, key: "device.revoke") { request = $0 }
                } footer: {
                    VStack(alignment: .leading, spacing: 6) {
                        if !canManage { Text("An administrator device is required to change account security.") }
                        Text("Revocation stops new access after security state is refreshed and keys are rotated. Previously copied content cannot be recalled.")
                    }
                }
            }
        }.privateScreen().navigationTitle(LocalizedStringKey(device.current ? "This iPhone" : "Device"))
            .onAppear {
                label = resolvedLabel(device)
                if !capsInitialized {
                    selectedCaps = grantableSet(device.capabilities)
                    capsInitialized = true
                }
            }
            .task(id: model.contentRevision) { await refresh() }
            .approvalDestination($request, receipts: receipts, model: model)
    }

    private func submitCapabilities(_ target: DeviceInfo) async {
        guard !working else { return }
        working = true; defer { working = false }
        let epoch = model.epoch
        let ordered = grantableDeviceCapabilities.filter { selectedCaps.contains($0) }
        do {
            let value = try await receipts.request("device.caps", model: model) { engine in
                try await engine.setDeviceCapabilities(device: target.deviceId, capabilities: ordered)
            }
            if let value, epoch == model.epoch { request = value }
        } catch { if epoch == model.epoch { model.report(error) } }
    }

    private func refresh() async {
        await display.load(model, kind: "account-summary") { (account: DevicesView.AccountDevices) in
            if let found = account.devices.first(where: { $0.id == device.id }) {
                let wasUnchanged = selectedCaps == grantableSet((current ?? device).capabilities)
                current = found
                if label.isEmpty { label = resolvedLabel(found) }
                if wasUnchanged { selectedCaps = grantableSet(found.capabilities) }
            }
            permission = account.devices.contains { $0.current && $0.managesAccount }
        }
        failed = display.failed
        await receipts.settle(model)
    }
}

private struct DeviceChoice: View {
    let title: LocalizedStringKey
    let detail: LocalizedStringKey

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(title)
            Text(detail).font(.footnote).foregroundStyle(.secondary)
        }.accessibilityElement(children: .ignore).accessibilityLabel(title).accessibilityHint(detail)
    }
}
