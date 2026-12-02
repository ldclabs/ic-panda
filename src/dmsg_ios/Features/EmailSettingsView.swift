import SwiftUI
@preconcurrency import DMsgCore

struct EmailAliasItemData: Decodable, Equatable, Identifiable, Sendable {
    let aliasNorm: String
    let status: String
    let outboundEnabled: Bool
    var id: String { aliasNorm }
}

struct EmailDomainItemData: Decodable, Equatable, Identifiable, Sendable {
    let domainNorm: String
    let status: String
    let catchAll: Bool
    let senders: [String]
    let outboundEnabled: Bool
    var id: String { domainNorm }
}

struct EmailSettingsData: Decodable, Equatable, Sendable {
    let externalPolicy: String
    let outboundAllowed: Bool
    let aliasLimit: Int
    let aliasAnnualCap: Int
    let aliasAnnualUsed: Int
    let domainLimit: Int
    let excessAliases: Int
    let excessDomains: Int
    let aliases: [EmailAliasItemData]
    let domains: [EmailDomainItemData]
}

struct DomainVerifyRecordData: Decodable, Equatable, Sendable {
    let host: String
    let value: String
}

struct DomainDnsRecordsData: Decodable, Equatable, Sendable {
    let verifyTxt: DomainVerifyRecordData?
}

struct ClaimedDomainResponseData: Decodable, Equatable, Sendable {
    let domainNorm: String
    let dnsRecords: DomainDnsRecordsData?
}

struct EmailSettingsView: View {
    @Environment(SessionModel.self) private var model
    @State private var settings: EmailSettingsData?
    @State private var loading = false
    @State private var failed = false
    @State private var busy = false
    @State private var showAddDomain = false
    @State private var showAddAlias = false
    @State private var showOutboundPicker = false
    @State private var unbindTarget: String?
    @State private var destroyAliasTarget: String?

    private var liveAliases: [EmailAliasItemData] {
        (settings?.aliases ?? []).filter { $0.status != "tombstoned" }
    }
    private var domains: [EmailDomainItemData] {
        settings?.domains ?? []
    }

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await refresh() } }
            } else if loading && settings == nil {
                ProgressView("Loading…")
            } else if let settings {
                if settings.excessAliases > 0 || settings.excessDomains > 0 {
                    Section {
                        NoticeBar(text: settings.outboundAllowed
                                  ? String(localized: "Your current plan has fewer active alias or domain slots. Inbound mail keeps arriving; select which addresses remain enabled for sending.")
                                  : String(localized: "Your current plan does not include external outbound aliases or custom domains. Inbound mail keeps arriving on existing addresses."))
                        if settings.outboundAllowed {
                            SettingsAction("Choose outbound addresses", systemImage: "checklist") {
                                showOutboundPicker = true
                            }
                        }
                    }
                }

                Section {
                    LabeledContent("Quota", value: "\(domains.count) / \(settings.domainLimit)")
                    ForEach(domains) { domain in
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text(verbatim: domain.domainNorm)
                                    .font(.body.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                                Spacer()
                                Text(domainStatusLabel(domain.status))
                                    .font(.caption2.weight(.medium))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Theme.fill, in: Capsule())
                                    .foregroundStyle(domain.status == "active_full" ? Theme.forest : .secondary)
                            }
                            Toggle("Catch-all (*@domain)", isOn: Binding(
                                get: { domain.catchAll },
                                set: { next in Task { await updateDomainCatchAll(domain.domainNorm, catchAll: next) } }
                            ))
                            .disabled(busy)
                            HStack(spacing: 12) {
                                if domain.status == "pending_verify" || domain.status == "suspended_dns" {
                                    Button("Verify DNS") {
                                        Task { await verifyDomain(domain.domainNorm) }
                                    }
                                    .buttonStyle(.borderless)
                                    .disabled(busy)
                                }
                                Button("Unbind domain", role: .destructive) {
                                    unbindTarget = domain.domainNorm
                                }
                                .buttonStyle(.borderless)
                                .disabled(busy)
                            }
                            .font(.footnote)
                        }
                    }
                    SettingsAction("Add custom domain", systemImage: "plus.circle") {
                        showAddDomain = true
                    }
                    .disabled(busy || domains.count >= settings.domainLimit)
                    .accessibilityIdentifier("email.settings.add-domain")
                } header: {
                    Text("Custom Domains (BYOD)")
                } footer: {
                    Text("Bind your own domain for encrypted inbound reception and DKIM-signed outbound mail.")
                }

                Section {
                    LabeledContent("Active aliases", value: "\(liveAliases.count) / \(settings.aliasLimit)")
                    LabeledContent("Annual creations", value: "\(settings.aliasAnnualUsed) / \(settings.aliasAnnualCap)")
                    ForEach(liveAliases) { alias in
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text(verbatim: "\(alias.aliasNorm)@dmsg.net")
                                    .font(.body.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                                Spacer()
                                CopyButton("Copy", value: "\(alias.aliasNorm)@dmsg.net")
                            }
                            Toggle(alias.status == "active" ? "Active" : "Paused", isOn: Binding(
                                get: { alias.status == "active" },
                                set: { active in Task { await toggleAlias(alias.aliasNorm, active: active) } }
                            ))
                            .disabled(busy)
                            Button("Destroy permanently", role: .destructive) {
                                destroyAliasTarget = alias.aliasNorm
                            }
                            .font(.footnote)
                            .buttonStyle(.borderless)
                            .disabled(busy)
                        }
                    }
                    SettingsAction("Create alias", systemImage: "plus.circle") {
                        showAddAlias = true
                    }
                    .disabled(busy || liveAliases.count >= settings.aliasLimit)
                    .accessibilityIdentifier("email.settings.add-alias")
                } header: {
                    Text("Privacy Aliases")
                } footer: {
                    Text("Destroyed aliases are permanently tombstoned so no one can re-register them.")
                }

                Section {
                    Picker("External receive policy", selection: Binding(
                        get: { settings.externalPolicy },
                        set: { next in Task { await updatePolicy(next) } }
                    )) {
                        Text("Off (dMsg only)").tag("external_off")
                        Text("Screener (Recommended)").tag("external_screener")
                        Text("Open to Inbox").tag("external_open")
                    }
                    .disabled(busy)
                    SettingsAction("Publish email key", systemImage: "key", working: busy) {
                        Task { await publishKey(rotate: false) }
                    }
                    SettingsAction("Rotate email key", systemImage: "arrow.triangle.2.circlepath", working: busy) {
                        Task { await publishKey(rotate: true) }
                    }
                } header: {
                    Text("Receive Policy and Keys")
                } footer: {
                    Text("Your post-quantum EmailKey (X-Wing + ML-DSA-65) is independent from session key refreshes so older encrypted emails remain readable.")
                }
            }
        }
        .privateScreen()
        .navigationTitle("Email and domains")
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("email.settings")
        .refreshable { await refresh() }
        .task(id: "\(model.epoch):\(model.concealed)") {
            await refresh()
        }
        .sheet(isPresented: $showAddDomain) {
            NavigationStack {
                AddDomainWizardSheet { await refresh() }
            }
        }
        .sheet(isPresented: $showAddAlias) {
            NavigationStack {
                CreateAliasSheet { await refresh() }
            }
        }
        .sheet(isPresented: $showOutboundPicker) {
            if let settings {
                NavigationStack {
                    SelectOutboundAddressesSheet(settings: settings) { await refresh() }
                }
            }
        }
        .confirmationDialog("Unbind domain?", isPresented: Binding(
            get: { unbindTarget != nil },
            set: { if !$0 { unbindTarget = nil } }
        ), titleVisibility: .visible) {
            Button("Unbind domain", role: .destructive) {
                if let target = unbindTarget { Task { await unbindDomain(target) } }
            }
        } message: {
            Text("Unbinding stops routing mail for this domain to your dMsg inbox.")
        }
        .confirmationDialog("Destroy alias permanently?", isPresented: Binding(
            get: { destroyAliasTarget != nil },
            set: { if !$0 { destroyAliasTarget = nil } }
        ), titleVisibility: .visible) {
            Button("Destroy permanently", role: .destructive) {
                if let target = destroyAliasTarget { Task { await destroyAlias(target) } }
            }
        } message: {
            Text("Destroying an alias permanently tombstones it so no one can re-register it or receive future mail on it.")
        }
    }

    private func domainStatusLabel(_ status: String) -> LocalizedStringKey {
        switch status {
        case "active_full": "Active"
        case "active_inbound_only": "Inbound only"
        case "pending_verify": "Pending DNS"
        default: "DNS issue"
        }
    }

    private func refresh() async {
        guard let engine = model.engine, !model.concealed else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        do {
            let loaded: EmailSettingsData = try model.decode(try await engine.emailSettingsGet())
            if epoch == model.epoch { settings = loaded }
        } catch {
            if epoch == model.epoch { failed = true }
        }
    }

    private func updateDomainCatchAll(_ domain: String, catchAll: Bool) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailDomainManage(action: "update", domain: domain, catchAll: catchAll, senders: nil)
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func verifyDomain(_ domain: String) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailDomainManage(action: "verify", domain: domain, catchAll: nil, senders: nil)
            model.notice = String(localized: "Domain DNS verified")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func unbindDomain(_ domain: String) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false; unbindTarget = nil }
        do {
            _ = try await engine.emailDomainManage(action: "unbind", domain: domain, catchAll: nil, senders: nil)
            model.notice = String(localized: "Domain unbound")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func toggleAlias(_ alias: String, active: Bool) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailAliasManage(action: active ? "resume" : "pause", alias: alias)
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func destroyAlias(_ alias: String) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false; destroyAliasTarget = nil }
        do {
            _ = try await engine.emailAliasManage(action: "destroy", alias: alias)
            model.notice = String(localized: "Privacy alias destroyed")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func updatePolicy(_ next: String) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailSettingsUpdate(externalPolicy: next, outboundAliases: nil, outboundDomains: nil)
            model.notice = String(localized: "Saved")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func publishKey(rotate: Bool) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailPublishKey(rotate: rotate)
            model.notice = String(localized: "Email key published")
        } catch {
            model.report(error)
        }
    }
}

private struct AddDomainWizardSheet: View {
    let onDone: () async -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var step = 1
    @State private var domain = ""
    @State private var catchAll = true
    @State private var sendersText = "me"
    @State private var claimed: ClaimedDomainResponseData?
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        Form {
            if let failure {
                Section { NoticeBar(text: failure) }
            }
            if step == 1 {
                Section("Domain") {
                    TextField("yourdomain.com", text: $domain)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                    Toggle("Catch-all (*@domain)", isOn: $catchAll)
                    TextField("Allowed sender prefixes", text: $sendersText)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                }
                Section {
                    SettingsAction("Continue to DNS records", prominent: true, working: busy) {
                        Task { await claim() }
                    }
                    .disabled(busy || domain.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                }
            } else if step == 2, let claimed {
                Section {
                    if let txt = claimed.dnsRecords?.verifyTxt {
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: "TXT · \(txt.host)")
                                .font(.footnote.monospaced())
                                .environment(\.layoutDirection, .leftToRight)
                            Text(verbatim: txt.value)
                                .font(.footnote.monospaced())
                                .foregroundStyle(.secondary)
                                .environment(\.layoutDirection, .leftToRight)
                            CopyButton("Copy TXT value", value: txt.value)
                        }
                    }
                    LabeledContent("MX 10", value: "mx1.dmsg.net").font(.footnote.monospaced())
                    LabeledContent("MX 20", value: "mx2.dmsg.net").font(.footnote.monospaced())
                } header: {
                    Text("DNS records")
                } footer: {
                    Text("Add the TXT verification record and MX records at your DNS provider, then verify.")
                }
                Section {
                    SettingsAction("Verify DNS", prominent: true, working: busy) {
                        Task { await verify(claimed.domainNorm) }
                    }
                }
            } else {
                Section {
                    Label("Domain DNS verified", systemImage: "checkmark.circle.fill")
                        .foregroundStyle(Theme.forest)
                    SettingsAction("Done", prominent: true) { dismiss() }
                }
            }
        }
        .privateScreen()
        .navigationTitle("Add custom domain")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Close") { dismiss() }
            }
        }
    }

    private func claim() async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        let senders = sendersText.split(whereSeparator: { $0 == "," || $0 == ";" || $0 == " " })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        do {
            let res: ClaimedDomainResponseData = try model.decode(
                try await engine.emailDomainManage(
                    action: "claim",
                    domain: domain.trimmingCharacters(in: .whitespacesAndNewlines),
                    catchAll: catchAll,
                    senders: senders
                )
            )
            claimed = res
            step = 2
            await onDone()
        } catch {
            failure = error.localizedDescription
        }
    }

    private func verify(_ domainNorm: String) async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            _ = try await engine.emailDomainManage(action: "verify", domain: domainNorm, catchAll: nil, senders: nil)
            step = 3
            await onDone()
        } catch {
            failure = error.localizedDescription
        }
    }
}

private struct CreateAliasSheet: View {
    let onCreated: () async -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var customMode = false
    @State private var alias = ""
    @State private var busy = false
    @State private var failure: String?

    private static func randomAlias() -> String {
        let words = ["moss", "fern", "pine", "sage", "reed", "cove", "vale", "mist", "oak", "dew"]
        let word = words.randomElement() ?? "moss"
        let chars = Array("abcdefghijklmnopqrstuvwxyz0123456789")
        let suffix = String((0..<4).map { _ in chars.randomElement() ?? "x" })
        return "\(word)-\(suffix)"
    }

    var body: some View {
        Form {
            if let failure {
                Section { NoticeBar(text: failure) }
            }
            Section {
                Picker("Alias type", selection: $customMode) {
                    Text("Random").tag(false)
                    Text("Custom").tag(true)
                }
                .pickerStyle(.segmented)
                HStack {
                    TextField("moss-9k4x", text: $alias)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .disabled(!customMode)
                        .environment(\.layoutDirection, .leftToRight)
                    if !customMode {
                        Button("Regenerate") { alias = Self.randomAlias() }
                            .font(.footnote)
                    }
                }
            } footer: {
                Text("Destroyed aliases are permanently tombstoned and count toward your annual creation limit.")
            }
            Section {
                SettingsAction("Create alias", prominent: true, working: busy) {
                    Task { await create() }
                }
                .disabled(busy || alias.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .privateScreen()
        .navigationTitle("Create alias")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
        }
        .onAppear {
            if alias.isEmpty { alias = Self.randomAlias() }
        }
    }

    private func create() async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            _ = try await engine.emailAliasManage(action: "create", alias: alias.trimmingCharacters(in: .whitespacesAndNewlines))
            model.notice = String(localized: "Privacy alias created")
            await onCreated()
            dismiss()
        } catch {
            failure = error.localizedDescription
        }
    }
}

private struct SelectOutboundAddressesSheet: View {
    let settings: EmailSettingsData
    let onSaved: () async -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var pickedAliases: Set<String> = []
    @State private var pickedDomains: Set<String> = []
    @State private var busy = false

    private var liveAliases: [EmailAliasItemData] {
        settings.aliases.filter { $0.status != "tombstoned" }
    }

    var body: some View {
        Form {
            if !liveAliases.isEmpty {
                Section("Privacy Aliases (\(pickedAliases.count) / \(settings.aliasLimit))") {
                    ForEach(liveAliases) { alias in
                        Toggle("\(alias.aliasNorm)@dmsg.net", isOn: Binding(
                            get: { pickedAliases.contains(alias.aliasNorm) },
                            set: { on in
                                if on && pickedAliases.count < settings.aliasLimit { pickedAliases.insert(alias.aliasNorm) }
                                else if !on { pickedAliases.remove(alias.aliasNorm) }
                            }
                        ))
                    }
                }
            }
            if !settings.domains.isEmpty {
                Section("Custom Domains (\(pickedDomains.count) / \(settings.domainLimit))") {
                    ForEach(settings.domains) { domain in
                        Toggle(domain.domainNorm, isOn: Binding(
                            get: { pickedDomains.contains(domain.domainNorm) },
                            set: { on in
                                if on && pickedDomains.count < settings.domainLimit { pickedDomains.insert(domain.domainNorm) }
                                else if !on { pickedDomains.remove(domain.domainNorm) }
                            }
                        ))
                    }
                }
            }
            Section {
                SettingsAction("Save", prominent: true, working: busy) {
                    Task { await save() }
                }
            }
        }
        .privateScreen()
        .navigationTitle("Choose outbound addresses")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
        }
        .onAppear {
            pickedAliases = Set(liveAliases.filter(\.outboundEnabled).map(\.aliasNorm))
            pickedDomains = Set(settings.domains.filter(\.outboundEnabled).map(\.domainNorm))
        }
    }

    private func save() async {
        guard let engine = model.engine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailSettingsUpdate(
                externalPolicy: nil,
                outboundAliases: Array(pickedAliases).sorted(),
                outboundDomains: Array(pickedDomains).sorted()
            )
            model.notice = String(localized: "Saved")
            await onSaved()
            dismiss()
        } catch {
            model.report(error)
        }
    }
}
