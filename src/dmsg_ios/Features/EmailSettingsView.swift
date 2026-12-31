import SwiftUI
@preconcurrency import DMsgCore

struct EmailAliasItemData: Decodable, Equatable, Identifiable, Sendable {
    let aliasNorm: String
    let status: String
    let outboundEnabled: Bool
    var id: String { aliasNorm }
}

struct EmailDomainMemberData: Decodable, Equatable, Identifiable, Sendable {
    let localPart: String
    let memberAccount: String
    let status: String
    var id: String { "\(localPart):\(memberAccount)" }
}

struct EmailDomainBindingPrefixData: Decodable, Equatable, Identifiable, Sendable {
    let localPart: String
    let status: String
    var id: String { localPart }
}

struct EmailDomainBindingData: Decodable, Equatable, Identifiable, Sendable {
    let domainNorm: String
    let ownerAccount: String
    let domainStatus: String
    let reputationSuspended: Bool?
    let outboundEnabled: Bool
    let prefixes: [EmailDomainBindingPrefixData]
    var id: String { domainNorm }
}

struct EmailDomainItemData: Decodable, Equatable, Identifiable, Sendable {
    let domainNorm: String
    let verifyToken: String?
    let dnsRecords: DomainDnsRecordsData?
    let status: String
    let reputationSuspended: Bool?
    let catchAll: Bool
    let senders: [String]
    let members: [EmailDomainMemberData]?
    let manifestVersion: Int?
    let outboundEnabled: Bool
    var id: String { domainNorm }
}

struct EmailKeyPublication: Decodable, Equatable {
    enum Status: String, Decodable { case published, missing, needsUpdate = "needs_update" }
    let status: Status
    let generation: UInt64?
    let canPublish: Bool
}

struct EmailSettingsData: Decodable, Equatable, Sendable {
    let externalPolicy: String
    let inboundTls: String?
    let outboundAllowed: Bool
    let aliasLimit: Int
    let aliasAnnualCap: Int
    let aliasAnnualUsed: Int
    let domainLimit: Int
    let domainMemberLimit: Int?
    let domainPrefixLimit: Int?
    let excessAliases: Int
    let excessDomains: Int
    let aliases: [EmailAliasItemData]
    let domains: [EmailDomainItemData]
    let domainBindings: [EmailDomainBindingData]?
}

struct DomainVerifyRecordData: Decodable, Equatable, Sendable {
    let host: String
    let value: String
}

struct DomainDnsRecordsData: Decodable, Equatable, Sendable {
    struct MX: Decodable, Equatable, Sendable { let priority: Int; let host: String }
    let verifyTxt: DomainVerifyRecordData?
    let mx: [MX]?
}

struct ClaimedDomainResponseData: Decodable, Equatable, Identifiable, Sendable {
    var id: String { domainNorm }
    let verifyToken: String?
    let domainNorm: String
    let dnsRecords: DomainDnsRecordsData?
}

struct EmailSettingsView: View {
    @Environment(SessionModel.self) private var model
    @State private var settingsDisplay = DisplayLoad()
    @State private var publicationDisplay = DisplayLoad()
    @State private var settings: EmailSettingsData?
    @State private var loading = false
    @State private var failed = false
    @State private var busy = false
    @State private var publication: EmailKeyPublication?
    @State private var readingKey = true
    @State private var keyRead = 0
    @State private var publishingKey: Bool?
    @State private var settingAutomation = false
    @State private var categoryConfig: EmailCategoryConfigData?
    @State private var categoryBusy = false
    @State private var guardConfig: EmailGuardConfigData?
    @State private var guardBusy = false
    @State private var confirmingResetGuard = false
    @State private var showAddDomain = false
    @State private var resumeDomain: ClaimedDomainResponseData?
    @State private var rotate = false
    @State private var showAddAlias = false
    private struct AssignDomainTarget: Identifiable {
        let domain: String
        var id: String { domain }
    }

    private struct RevokePrefixTarget: Identifiable {
        let domain: String
        let localPart: String
        var id: String { "\(localPart)@\(domain)" }
    }

    @State private var showOutboundPicker = false
    @State private var unbindTarget: String?
    @State private var assignTarget: AssignDomainTarget?
    @State private var revokeTarget: RevokePrefixTarget?
    @State private var leaveDomainTarget: String?
    @State private var destroyAliasTarget: String?

    private var myAccount: String {
        model.session?.account ?? ""
    }
    private var liveAliases: [EmailAliasItemData] {
        (settings?.aliases ?? []).filter { $0.status != "tombstoned" }
    }
    private var domains: [EmailDomainItemData] {
        settings?.domains ?? []
    }
    private var domainBindings: [EmailDomainBindingData] {
        settings?.domainBindings ?? []
    }
    private var domainMemberLimit: Int {
        settings?.domainMemberLimit ?? 1
    }
    private var domainPrefixLimit: Int {
        settings?.domainPrefixLimit ?? 10
    }

    private func memberRows(for domain: EmailDomainItemData) -> [EmailDomainMemberData] {
        if let members = domain.members, !members.isEmpty { return members }
        return domain.senders.map { EmailDomainMemberData(localPart: $0, memberAccount: myAccount, status: "active") }
    }

    private func otherMemberCount(for domain: EmailDomainItemData) -> Int {
        Set(memberRows(for: domain).map(\.memberAccount).filter { !$0.isEmpty && $0 != myAccount }).count
    }

    private func distinctAccountCount(for domain: EmailDomainItemData) -> Int {
        var accounts = Set(memberRows(for: domain).map(\.memberAccount).filter { !$0.isEmpty })
        if !myAccount.isEmpty { accounts.insert(myAccount) }
        return max(1, accounts.count)
    }

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await refresh() } }
            }
            if loading && settings == nil && !failed {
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
                    Picker("External receive policy", selection: Binding(
                        get: { settings.externalPolicy },
                        set: { next in Task { await updatePolicy(next) } }
                    )) {
                        Text("Off (dMsg only)").tag("external_off")
                        Text("Screener (Recommended)").tag("external_screener")
                        Text("Open to Inbox").tag("external_open")
                    }
                    .disabled(busy)
                }
                if let tls = settings.inboundTls {
                    Section {
                        Picker("Incoming SMTP", selection: Binding(get: { tls }, set: { next in Task { await updateTLS(next) } })) {
                            Text("Any connection").tag("any")
                            Text("Require TLS").tag("tls")
                            Text("Require post-quantum TLS").tag("pq_tls")
                        }.disabled(busy)
                    } footer: { Text("Senders that cannot meet this requirement cannot deliver mail.") }
                }

                Section {
                    LabeledContent("Quota", value: "\(domains.count) / \(settings.domainLimit)")
                    ForEach(domains) { domain in
                        let rows = memberRows(for: domain)
                        let ownerRows = rows.filter { $0.memberAccount == myAccount }
                        let accountCount = distinctAccountCount(for: domain)
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text(verbatim: domain.domainNorm)
                                    .font(.body.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                                Spacer()
                                Text(domain.reputationSuspended == true ? LocalizedStringKey("Reputation paused") : domainStatusLabel(domain.status))
                                    .font(.caption2.weight(.medium))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Theme.fill, in: Capsule())
                                    .foregroundStyle(domain.reputationSuspended == true ? .red : (domain.status == "active_full" ? Theme.forest : .secondary))
                            }
                            Toggle("Catch-all (*@domain)", isOn: Binding(
                                get: { domain.catchAll },
                                set: { next in Task { await updateDomainCatchAll(domain.domainNorm, catchAll: next) } }
                            ))
                            .disabled(busy)
                            if domain.status != "pending_verify" || !rows.isEmpty {
                                Divider()
                                HStack {
                                    Text("Member prefixes")
                                        .font(.footnote.weight(.medium))
                                    Spacer()
                                    Text("\(accountCount) / \(domainMemberLimit) accounts · \(rows.count) / \(domainPrefixLimit) prefixes")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                }
                                if domainMemberLimit <= 1 {
                                    Text("Upgrade to Plus or higher to delegate prefixes to other accounts.")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                }
                                ForEach(rows) { row in
                                    let isSelf = row.memberAccount == myAccount
                                    VStack(alignment: .leading, spacing: 2) {
                                        HStack {
                                            Text(verbatim: "\(row.localPart)@\(domain.domainNorm)")
                                                .font(.footnote.monospaced())
                                                .environment(\.layoutDirection, .leftToRight)
                                            Spacer()
                                            Text(row.status == "active" ? LocalizedStringKey("Active") : LocalizedStringKey("Pending acceptance"))
                                                .font(.caption2.weight(.medium))
                                                .padding(.horizontal, 6)
                                                .padding(.vertical, 2)
                                                .background(Theme.fill, in: Capsule())
                                                .foregroundStyle(row.status == "active" ? Theme.forest : .secondary)
                                        }
                                        HStack(spacing: 12) {
                                            if isSelf {
                                                Text("You (owner)")
                                                    .font(.footnote)
                                                    .foregroundStyle(.secondary)
                                            } else {
                                                Text(verbatim: row.memberAccount)
                                                    .font(.footnote.monospaced())
                                                    .foregroundStyle(.secondary)
                                                    .lineLimit(1)
                                                    .truncationMode(.middle)
                                                    .environment(\.layoutDirection, .leftToRight)
                                            }
                                            Spacer()
                                            CopyButton("Copy", value: "\(row.localPart)@\(domain.domainNorm)")
                                            if !isSelf || ownerRows.count > 1 {
                                                revokeButton(RevokePrefixTarget(domain: domain.domainNorm, localPart: row.localPart))
                                            }
                                        }
                                    }
                                    .padding(.vertical, 2)
                                }
                            }
                            HStack(spacing: 12) {
                                if domain.status != "active_full" {
                                    Button("Verify DNS") {
                                        if let records = domain.dnsRecords {
                                            resumeDomain = ClaimedDomainResponseData(verifyToken: domain.verifyToken, domainNorm: domain.domainNorm, dnsRecords: records)
                                        } else if let saved = model.domainSetupRecords[domain.domainNorm], saved.verifyToken == domain.verifyToken {
                                            resumeDomain = saved
                                        } else { Task { await verifyDomain(domain.domainNorm) } }
                                    }
                                    .buttonStyle(.borderless)
                                    .disabled(busy)
                                }
                                Button("Assign prefix") {
                                    assignTarget = AssignDomainTarget(domain: domain.domainNorm)
                                }
                                .buttonStyle(.borderless)
                                .disabled(busy || domain.status == "pending_verify" || domainMemberLimit <= 1)
                                unbindButton(domain)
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

                if !domainBindings.isEmpty {
                    Section {
                        ForEach(domainBindings) { binding in
                            let pendingPrefixes = binding.prefixes.filter { $0.status == "pending_accept" }
                            let activePrefixes = binding.prefixes.filter { $0.status == "active" }
                            VStack(alignment: .leading, spacing: 6) {
                                HStack {
                                    Text(verbatim: binding.domainNorm)
                                        .font(.body.monospaced())
                                        .environment(\.layoutDirection, .leftToRight)
                                    Spacer()
                                    Text(binding.reputationSuspended == true
                                         ? LocalizedStringKey("Reputation paused")
                                         : (binding.outboundEnabled ? LocalizedStringKey("Active") : LocalizedStringKey("Inbound only")))
                                        .font(.caption2.weight(.medium))
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(Theme.fill, in: Capsule())
                                        .foregroundStyle(binding.reputationSuspended == true ? .red : (binding.outboundEnabled ? Theme.forest : .secondary))
                                }
                                HStack {
                                    Text("Domain owner")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                    Spacer()
                                    Text(verbatim: binding.ownerAccount)
                                        .font(.footnote.monospaced())
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                        .environment(\.layoutDirection, .leftToRight)
                                }
                                if !pendingPrefixes.isEmpty {
                                    let list = pendingPrefixes.map { "\($0.localPart)@\(binding.domainNorm)" }.joined(separator: ", ")
                                    Text("Assigned \(list). Accept to start receiving mail.")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                    HStack(spacing: 12) {
                                        Button("Accept") {
                                            Task { await respondSharedDomain(binding.domainNorm, action: "accept") }
                                        }
                                        .buttonStyle(.borderedProminent)
                                        .disabled(busy)
                                        Button("Decline", role: .destructive) {
                                            Task { await respondSharedDomain(binding.domainNorm, action: "decline") }
                                        }
                                        .buttonStyle(.bordered)
                                        .disabled(busy)
                                    }
                                    .font(.footnote)
                                }
                                ForEach(activePrefixes) { prefix in
                                    HStack {
                                        Text(verbatim: "\(prefix.localPart)@\(binding.domainNorm)")
                                            .font(.footnote.monospaced())
                                            .environment(\.layoutDirection, .leftToRight)
                                        Spacer()
                                        CopyButton("Copy", value: "\(prefix.localPart)@\(binding.domainNorm)")
                                    }
                                }
                                if !activePrefixes.isEmpty {
                                    leaveButton(binding.domainNorm)
                                }
                            }
                        }
                    } header: {
                        Text("Shared domain mailboxes")
                    } footer: {
                        Text("Prefixes on domains owned by others. Accepting activates encrypted delivery to your inbox.")
                    }
                }

                Section {
                    LabeledContent("Aliases kept", value: "\(liveAliases.count) / \(settings.aliasLimit)")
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
                            destroyButton(alias.aliasNorm)
                        }
                    }
                    if settings.aliasAnnualCap > 0 && settings.aliasAnnualUsed >= settings.aliasAnnualCap {
                        Text("Alias creation limit reached for the past 365 days. You can create another when an earlier creation falls outside this period. Destroying an alias does not reset this limit.")
                            .font(.footnote).foregroundStyle(.secondary).accessibilityIdentifier("email.alias.annual-limit")
                    }
                    SettingsAction("Create alias", systemImage: "plus.circle") {
                        showAddAlias = true
                    }
                    .disabled(busy || liveAliases.count >= settings.aliasLimit || settings.aliasAnnualUsed >= settings.aliasAnnualCap)
                    .accessibilityIdentifier("email.settings.add-alias")
                } header: {
                    Text("Privacy Aliases")
                } footer: {
                    Text("Paused aliases count toward this limit. Destroying an alias frees its slot and permanently retires its address.")
                }


            }
            Section {
                if readingKey {
                    ProgressView("Loading…")
                } else if let publication {
                    LabeledContent("Status") {
                        switch publication.status {
                        case .published: Text("Published")
                        case .missing: Text("Not published")
                        case .needsUpdate: Text("Update required")
                        }
                    }.accessibilityIdentifier("email.key.status")
                    if let generation = publication.generation {
                        LabeledContent("Key generation", value: generation.formatted()).accessibilityIdentifier("email.key.generation")
                    }
                    if publication.canPublish {
                        if publication.status == .published {
                            SettingsAction("Rotate email key", systemImage: "arrow.triangle.2.circlepath", working: publishingKey == true) {
                                rotate = true
                            }.disabled(busy).accessibilityIdentifier("email.key.rotate")
                                .confirmationDialog("Rotate email key", isPresented: $rotate, titleVisibility: .visible) {
                                    Button("Rotate email key") { Task { await publishKey(rotate: true) } }
                                } message: { Text("Your post-quantum EmailKey (X-Wing + ML-DSA-65) is independent from session key refreshes so older encrypted emails remain readable.") }
                        } else {
                            SettingsAction("Publish email key", systemImage: "key", working: publishingKey == false) {
                                Task { await publishKey(rotate: false) }
                            }.disabled(busy).accessibilityIdentifier("email.key.publish")
                        }
                    }
                } else {
                    LabeledContent("Status") { Text("Unable to confirm publication") }
                    SettingsAction("Retry", systemImage: "arrow.clockwise") { Task { await readKey() } }.accessibilityIdentifier("email.key.retry")
                }
            } header: { Text("Email encryption key") } footer: {
                Text("During account sync, a root administrator device automatically publishes the public key others need to send you encrypted dMsg email.")
            }
            if let categoryConfig {
                Section {
                    Toggle("Categorize Inbox", isOn: Binding(
                        get: { categoryConfig.enabled },
                        set: { next in Task { await updateCategoryConfig(enabled: next, enabledCategories: nil) } }
                    ))
                    .disabled(categoryBusy)
                    .accessibilityIdentifier("email.categories.enable")
                    if categoryConfig.enabled {
                        NavigationLink {
                            EmailCategoriesSettingsView(
                                config: $categoryConfig,
                                onReload: { await loadCategoryAndGuardConfig() }
                            )
                        } label: {
                            LabeledContent("Categories and rules") {
                                Text(verbatim: "\(categoryConfig.enabledCategories.count) / \(EmailCategoryKind.allCases.count)")
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .accessibilityIdentifier("email.categories.details")
                    }
                } header: { Text("Inbox categories") } footer: {
                    Text("Sort Inbox mail on this device using the local model. Unchecked categories stay in Primary.")
                }
            }
            if let guardConfig {
                Section {
                    Toggle("Fold suspected spam", isOn: Binding(
                        get: { guardConfig.foldSuspectedSpam },
                        set: { next in Task { await updateGuardConfig(foldSuspectedSpam: next, resetLearned: false) } }
                    ))
                    .disabled(guardBusy)
                    .accessibilityIdentifier("email.guard.foldSpam")
                    Text(verbatim: String(
                        format: NSLocalizedString("%lld spam · %lld legitimate learned", comment: ""),
                        guardConfig.learnedSpam,
                        guardConfig.learnedHam
                    ))
                    .font(.footnote)
                    .foregroundStyle(.secondary)
                    SettingsAction("Reset learned filter", systemImage: "arrow.counterclockwise", role: .destructive) {
                        confirmingResetGuard = true
                    }
                    .disabled(guardBusy || (guardConfig.learnedSpam == 0 && guardConfig.learnedHam == 0))
                    .accessibilityIdentifier("email.guard.reset")
                    .confirmationDialog("Reset learned spam filter?", isPresented: $confirmingResetGuard, titleVisibility: .visible) {
                        Button("Reset learned filter", role: .destructive) {
                            Task { await updateGuardConfig(foldSuspectedSpam: nil, resetLearned: true) }
                        }
                    } message: {
                        Text("Clears your personal spam feedback history across synced devices. Built-in phishing checks stay active.")
                    }
                } header: { Text("Spam filtering") } footer: {
                    Text("Group suspected spam at the bottom of Inbox and Screener.")
                }
            }
            if let automation = model.emailCounts?.automation {
                Section {
                    Toggle("Automatically send queued email", isOn: automatic("send", automation.send)).accessibilityIdentifier("email.automation.send")
                    Toggle("Retry pending email changes", isOn: automatic("replay", automation.replay)).accessibilityIdentifier("email.automation.replay")
                } header: { Text("Sending and mailbox changes") } footer: {
                    Text("When off, messages and changes stay on this device until you send them yourself.")
                }.disabled(settingAutomation)
            }
        }
        .task(id: "automation:\(model.epoch):\(model.concealed)") {
            await model.loadEmailCounts()
            await loadCategoryAndGuardConfig()
        }
        .privateScreen()
        .navigationTitle("Email and domains")
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("email.settings")
        .refreshable {
            async let settings: Void = refresh()
            async let localPrefs: Void = loadCategoryAndGuardConfig()
            await readKey()
            await localPrefs
            await settings
        }
        .task(id: "key:\(model.epoch):\(model.concealed)") { await readKey(force: false) }
        .task(id: "\(model.epoch):\(model.concealed)") {
            await refresh(force: false)
        }
        .sheet(isPresented: $showAddDomain) {
            NavigationStack {
                AddDomainWizardSheet { await refresh() }
            }
        }
        .sheet(item: $resumeDomain) { claimed in
            NavigationStack { AddDomainWizardSheet(resume: claimed) { await refresh() } }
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
        .sheet(item: $assignTarget) { target in
            NavigationStack {
                AssignDomainMemberSheet(domain: target.domain) { await refresh() }
            }
        }
    }

    private func unbindButton(_ domain: EmailDomainItemData) -> some View {
        let others = otherMemberCount(for: domain)
        return Button("Unbind domain", role: .destructive) { unbindTarget = domain.domainNorm }
            .buttonStyle(.borderless)
            .disabled(busy)
            .confirmationDialog("Unbind domain?", isPresented: $unbindTarget.holds(\.self, domain.domainNorm), titleVisibility: .visible) {
                Button("Unbind domain", role: .destructive) { Task { await unbindDomain(domain.domainNorm, force: others > 0) } }
            } message: {
                if others > 0 {
                    Text("This domain still has \(others) other member accounts. Unbinding immediately revokes all delegated prefixes and stops mail for everyone.")
                } else {
                    Text("Unbinding stops routing mail for this domain to your dMsg inbox.")
                }
            }
    }

    private func revokeButton(_ target: RevokePrefixTarget) -> some View {
        Button("Revoke", role: .destructive) { revokeTarget = target }
            .font(.footnote)
            .buttonStyle(.borderless)
            .disabled(busy)
            .confirmationDialog("Revoke prefix?", isPresented: $revokeTarget.holds(\.id, target.id), titleVisibility: .visible) {
                Button("Revoke", role: .destructive) { Task { await revokePrefix(target) } }
            } message: {
                Text("Revoking stops routing future mail for this prefix to that account. Existing mail already in their inbox stays with them.")
            }
    }

    private func leaveButton(_ domain: String) -> some View {
        Button("Leave domain", role: .destructive) { leaveDomainTarget = domain }
            .font(.footnote)
            .buttonStyle(.borderless)
            .disabled(busy)
            .confirmationDialog("Leave domain?", isPresented: $leaveDomainTarget.holds(\.self, domain), titleVisibility: .visible) {
                Button("Leave domain", role: .destructive) { Task { await respondSharedDomain(domain, action: "leave") } }
            } message: {
                Text("Leaving immediately releases all your prefixes on this domain. Existing mail already in your inbox stays encrypted locally.")
            }
    }

    private func destroyButton(_ alias: String) -> some View {
        Button("Destroy permanently", role: .destructive) { destroyAliasTarget = alias }
            .font(.footnote)
            .buttonStyle(.borderless)
            .disabled(busy)
            .confirmationDialog("Destroy alias permanently?", isPresented: $destroyAliasTarget.holds(\.self, alias), titleVisibility: .visible) {
                Button("Destroy permanently", role: .destructive) { Task { await destroyAlias(alias) } }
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

    private func refresh(force: Bool = true) async {
        guard let engine = model.mailContactsEngine, !model.concealed else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        if model.engine != nil && !model.uiTesting {
            await settingsDisplay.load(model, kind: "email-settings", force: force) { (value: EmailSettingsData) in
                settings = value
            }
            if epoch == model.epoch && !Task.isCancelled {
                failed = settingsDisplay.failed
                if settingsDisplay.loaded && !settingsDisplay.present { settings = nil }
            }
            return
        }
        do {
            let loaded: EmailSettingsData = try model.decode(try await engine.emailSettingsGet())
            if epoch == model.epoch, !Task.isCancelled { settings = loaded }
        } catch {
            if epoch == model.epoch, !Task.isCancelled { failed = true }
        }
    }

    private func updateDomainCatchAll(_ domain: String, catchAll: Bool) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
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
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            let result: EmailDomainItemData = try model.decode(try await engine.emailDomainManage(action: "verify", domain: domain, catchAll: nil, senders: nil))
            model.notice = result.status == "active_full" ? String(localized: "Domain DNS verified") : String(localized: "Inbound only")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func unbindDomain(_ domain: String, force: Bool) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false; unbindTarget = nil }
        do {
            _ = try await engine.emailDomainUnbind(domain: domain, force: force)
            model.domainSetupRecords[domain] = nil
            model.notice = String(localized: "Domain unbound")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func revokePrefix(_ target: RevokePrefixTarget) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false; revokeTarget = nil }
        do {
            _ = try await engine.emailDomainMemberManage(
                action: "revoke",
                domain: target.domain,
                memberAccount: nil,
                prefixes: [target.localPart],
                catchAll: nil,
                catchAllTarget: nil
            )
            model.notice = String(localized: "Prefix revoked")
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func respondSharedDomain(_ domain: String, action: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false; leaveDomainTarget = nil }
        do {
            _ = try await engine.emailDomainMemberManage(
                action: action,
                domain: domain,
                memberAccount: nil,
                prefixes: nil,
                catchAll: nil,
                catchAllTarget: nil
            )
            switch action {
            case "accept": model.notice = String(localized: "Domain prefix accepted")
            case "decline": model.notice = String(localized: "Domain invite declined")
            default: model.notice = String(localized: "Left shared domain")
            }
            await refresh()
        } catch {
            model.report(error)
        }
    }

    private func toggleAlias(_ alias: String, active: Bool) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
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
        guard let engine = model.mailContactsEngine, !busy else { return }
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

    /// A local setting: it works offline, and what waits goes as soon as it is allowed.
    private func automatic(_ feature: String, _ enabled: Bool) -> Binding<Bool> {
        Binding(get: { enabled }, set: { next in
            guard let engine = model.mailContactsEngine, !settingAutomation else { return }
            let epoch = model.epoch
            settingAutomation = true
            Task {
                defer { settingAutomation = false }
                do {
                    _ = try await engine.setMailAutomation(feature: feature, enabled: next)
                    guard epoch == model.epoch, !model.concealed else { return }
                    await model.loadEmailCounts()
                    model.requestMailWork()
                } catch { if epoch == model.epoch { model.report(error) } }
            }
        })
    }

    private func updatePolicy(_ next: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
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

    private func updateTLS(_ value: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        defer { busy = false }
        do {
            _ = try await engine.emailInboundTlsUpdate(inboundTls: value)
            await refresh()
        } catch { model.report(error) }
    }

    private func readKey(force: Bool = true) async {
        guard !model.concealed else { return }
        guard let engine = model.mailContactsEngine else { publication = nil; readingKey = false; return }
        let epoch = model.epoch
        keyRead += 1
        let request = keyRead
        readingKey = true
        if model.engine != nil && !model.uiTesting {
            await publicationDisplay.load(model, kind: "email-publication", force: force) { (value: EmailKeyPublication) in
                if keyRead == request { publication = value }
            }
            if keyRead == request && epoch == model.epoch {
                if publicationDisplay.loaded && !publicationDisplay.present { publication = nil }
                readingKey = false
            }
            return
        }
        let observed: EmailKeyPublication?
        do { observed = try model.decode(try await engine.emailKeyPublication()) } catch { observed = nil }
        guard epoch == model.epoch, !model.concealed, !Task.isCancelled, keyRead == request else { return }
        publication = observed
        readingKey = false
    }

    private func publishKey(rotate: Bool) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        let epoch = model.epoch
        busy = true
        publishingKey = rotate
        defer { busy = false; publishingKey = nil }
        do {
            _ = try await engine.emailPublishKey(rotate: rotate)
            guard model.epoch == epoch, !model.concealed else { return }
            model.notice = String(localized: "Email key published")
        } catch {
            if model.epoch == epoch { model.report(error) }
        }
        if model.epoch == epoch { await readKey() }
    }

    private func loadCategoryAndGuardConfig() async {
        guard let engine = model.mailContactsEngine, !model.concealed else { return }
        let epoch = model.epoch
        let catSnap = try? await engine.emailCategoryConfig()
        let guardSnap = try? await engine.emailGuardConfig()
        guard epoch == model.epoch, !Task.isCancelled else { return }
        if let catSnap, let decoded: EmailCategoryConfigData = try? model.decode(catSnap) {
            categoryConfig = decoded
        }
        if let guardSnap, let decoded: EmailGuardConfigData = try? model.decode(guardSnap) {
            guardConfig = decoded
        }
    }

    private func updateCategoryConfig(enabled: Bool?, enabledCategories: [String]?) async {
        guard let engine = model.mailContactsEngine, !categoryBusy else { return }
        let epoch = model.epoch
        categoryBusy = true
        defer { categoryBusy = false }
        do {
            let snap = try await engine.updateEmailCategoryConfig(enabled: enabled, enabledCategories: enabledCategories)
            guard epoch == model.epoch, !model.concealed else { return }
            categoryConfig = try model.decode(snap)
            model.emailRevision &+= 1
            await model.loadEmailCounts()
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }

    private func updateGuardConfig(foldSuspectedSpam: Bool?, resetLearned: Bool) async {
        guard let engine = model.mailContactsEngine, !guardBusy else { return }
        let epoch = model.epoch
        guardBusy = true
        defer { guardBusy = false }
        do {
            let snap = try await engine.updateEmailGuardConfig(foldSuspectedSpam: foldSuspectedSpam, resetLearned: resetLearned)
            guard epoch == model.epoch, !model.concealed else { return }
            guardConfig = try model.decode(snap)
            model.emailRevision &+= 1
            await model.loadEmailCounts()
            if resetLearned { model.notice = String(localized: "Spam filter reset") }
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }
}

private struct EmailCategoriesSettingsView: View {
    @Binding var config: EmailCategoryConfigData?
    let onReload: () async -> Void
    @Environment(SessionModel.self) private var model
    @State private var busy = false

    var body: some View {
        List {
            if let current = config {
                Section {
                    VStack(alignment: .leading, spacing: 2) {
                        HStack {
                            Label(EmailCategoryKind.primary.title, systemImage: EmailCategoryKind.primary.systemImage)
                            Spacer()
                            Image(systemName: "checkmark").foregroundStyle(Theme.forest)
                        }
                        Text(EmailCategoryKind.primary.hint)
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    }
                    ForEach(EmailCategoryKind.optionalCases) { cat in
                        VStack(alignment: .leading, spacing: 2) {
                            Toggle(isOn: Binding(
                                get: { current.enabledCategories.contains(cat) },
                                set: { checked in Task { await toggle(cat, checked: checked) } }
                            )) {
                                Label(cat.title, systemImage: cat.systemImage)
                            }
                            .disabled(busy)
                            .accessibilityIdentifier("email.category.opt.\(cat.rawValue)")
                            Text(cat.hint)
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                        }
                    }
                } header: { Text("Inbox categories") } footer: {
                    Text("Sort Inbox mail on this device using the local model. Unchecked categories stay in Primary.")
                }

                Section {
                    if current.rules.isEmpty {
                        Text("No custom sender rules yet.")
                            .font(.footnote)
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(current.rules) { rule in
                            HStack {
                                Text(verbatim: rule.sender)
                                    .font(.footnote.monospaced())
                                    .lineLimit(1)
                                    .truncationMode(.middle)
                                    .environment(\.layoutDirection, .leftToRight)
                                Spacer()
                                Text(rule.category.title)
                                    .font(.caption2.weight(.medium))
                                    .padding(.horizontal, 6)
                                    .padding(.vertical, 2)
                                    .background(Theme.fill, in: Capsule())
                                    .foregroundStyle(.secondary)
                            }
                            .swipeActions(edge: .trailing, allowsFullSwipe: true) {
                                Button("Remove", role: .destructive) {
                                    Task { await removeRule(rule.sender) }
                                }
                                .disabled(busy)
                            }
                        }
                    }
                } header: { Text("Sender rules") }
            }
        }
        .privateScreen()
        .navigationTitle("Categories and rules")
        .navigationBarTitleDisplayMode(.inline)
        .accessibilityIdentifier("email.categories.settings")
        .task(id: "\(model.epoch):\(model.concealed)") {
            await onReload()
        }
    }

    private func toggle(_ category: EmailCategoryKind, checked: Bool) async {
        guard let engine = model.mailContactsEngine, let current = config, !busy else { return }
        let epoch = model.epoch
        busy = true
        defer { busy = false }
        var next = Set(current.enabledCategories)
        next.insert(.primary)
        if checked { next.insert(category) } else { next.remove(category) }
        let ordered = EmailCategoryKind.allCases.filter { next.contains($0) }.map(\.rawValue)
        do {
            let snap = try await engine.updateEmailCategoryConfig(enabled: nil, enabledCategories: ordered)
            guard epoch == model.epoch, !model.concealed else { return }
            config = try model.decode(snap)
            model.emailRevision &+= 1
            await model.loadEmailCounts()
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }

    private func removeRule(_ sender: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        let epoch = model.epoch
        busy = true
        defer { busy = false }
        do {
            let snap = try await engine.emailCategoryRuleRemove(sender: sender)
            guard epoch == model.epoch, !model.concealed else { return }
            config = try model.decode(snap)
            model.emailRevision &+= 1
            await model.loadEmailCounts()
            model.notice = String(localized: "Sender rule removed")
        } catch {
            if epoch == model.epoch { model.report(error) }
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
    @State private var verifiedStatus = ""

    init(resume: ClaimedDomainResponseData? = nil, onDone: @escaping () async -> Void) {
        self.onDone = onDone
        _claimed = State(initialValue: resume)
        _step = State(initialValue: resume == nil ? 1 : 2)
    }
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
                    ForEach(claimed.dnsRecords?.mx ?? [], id: \.host) { record in
                        LabeledContent {
                            HStack { Text(verbatim: record.host); IDCopyButton(value: record.host, label: "Copy") }
                        } label: { Text(verbatim: "MX " + String(record.priority)) }
                    }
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
                    Label(verifiedStatus == "active_full" ? "Domain DNS verified" : "Inbound only", systemImage: "checkmark.circle.fill")
                        .foregroundStyle(Theme.forest)
                    SettingsAction("Done", prominent: true) { dismiss() }
                }
            }
        }
        .modalFormSheet(title: "Add custom domain", busy: busy, cancelTitle: "Close", dismiss: dismiss)
    }

    private func claim() async {
        guard let engine = model.mailContactsEngine, !busy else { return }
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
            model.domainSetupRecords[res.domainNorm] = res
            claimed = res
            step = 2
            await onDone()
        } catch {
            failure = CoreErrorMessage.message(error)
        }
    }

    private func verify(_ domainNorm: String) async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            let updated: EmailDomainItemData = try model.decode(try await engine.emailDomainManage(action: "verify", domain: domainNorm, catchAll: nil, senders: nil))
            verifiedStatus = updated.status
            step = 3
            await onDone()
        } catch {
            failure = CoreErrorMessage.message(error)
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
        .modalFormSheet(title: "Create alias", busy: busy, dismiss: dismiss)
        .onAppear {
            if alias.isEmpty { alias = Self.randomAlias() }
        }
    }

    private func create() async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            _ = try await engine.emailAliasManage(action: "create", alias: alias.trimmingCharacters(in: .whitespacesAndNewlines))
            model.notice = String(localized: "Privacy alias created")
            await onCreated()
            dismiss()
        } catch {
            failure = CoreErrorMessage.message(error)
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
                        )).disabled(!pickedAliases.contains(alias.aliasNorm) && pickedAliases.count >= settings.aliasLimit)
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
                        )).disabled(!pickedDomains.contains(domain.domainNorm) && pickedDomains.count >= settings.domainLimit)
                    }
                }
            }
            Section {
                SettingsAction("Save", prominent: true, working: busy) {
                    Task { await save() }
                }
            }
        }
        .modalFormSheet(title: "Choose outbound addresses", busy: busy, dismiss: dismiss)
        .onAppear {
            pickedAliases = Set(liveAliases.filter(\.outboundEnabled).map(\.aliasNorm))
            pickedDomains = Set(settings.domains.filter(\.outboundEnabled).map(\.domainNorm))
        }
    }

    private func save() async {
        guard let engine = model.mailContactsEngine, !busy else { return }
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

private struct AssignDomainMemberSheet: View {
    let domain: String
    let onDone: () async -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var memberAccount = ""
    @State private var prefixesText = ""
    @State private var busy = false
    @State private var failure: String?

    var body: some View {
        Form {
            if let failure {
                Section { NoticeBar(text: failure) }
            }
            Section {
                Text(verbatim: "@\(domain)")
                    .font(.footnote.monospaced())
                    .foregroundStyle(.secondary)
                    .environment(\.layoutDirection, .leftToRight)
                TextField("@alice or account ID", text: $memberAccount)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .environment(\.layoutDirection, .leftToRight)
                TextField("Prefixes (comma-separated)", text: $prefixesText)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .environment(\.layoutDirection, .leftToRight)
            } header: {
                Text("Member dMsg account or @handle")
            } footer: {
                Text("Assigned prefixes stay pending until the member accepts.")
            }
            Section {
                SettingsAction("Assign prefix", prominent: true, working: busy) {
                    Task { await assign() }
                }
                .disabled(
                    busy
                    || memberAccount.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                    || prefixesText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
                )
            }
        }
        .modalFormSheet(title: "Assign domain prefix", busy: busy, dismiss: dismiss)
    }

    private func assign() async {
        guard let engine = model.mailContactsEngine, !busy else { return }
        let prefixes = prefixesText
            .split(whereSeparator: { $0 == "," || $0 == ";" || $0 == " " })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() }
            .filter { !$0.isEmpty }
        guard !prefixes.isEmpty else { return }
        busy = true
        failure = nil
        defer { busy = false }
        do {
            let trimmed = memberAccount.trimmingCharacters(in: .whitespacesAndNewlines)
            _ = try await engine.emailDomainMemberManage(
                action: "assign",
                domain: domain,
                memberAccount: trimmed,
                prefixes: prefixes,
                catchAll: nil,
                catchAllTarget: nil
            )
            model.notice = String(localized: "Prefix assigned")
            await onDone()
            dismiss()
        } catch {
            failure = CoreErrorMessage.message(error)
        }
    }
}
