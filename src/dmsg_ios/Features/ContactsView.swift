import SwiftUI
@preconcurrency import DMsgCore

enum ContactScope: String, CaseIterable, Identifiable, Hashable {
    case all, dmsg, external, blocked
    var id: String { rawValue }
    var title: LocalizedStringKey {
        switch self {
        case .all: "All"
        case .dmsg: "dMsg"
        case .external: "External"
        case .blocked: "Blocked"
        }
    }
}

struct ContactBlockSources: Decodable, Equatable, Sendable {
    let legacyPolicy: Bool
    let unifiedContact: Bool
    let mobileSafety: Bool
}

struct ContactExternalEmail: Codable, Equatable, Identifiable, Sendable {
    let address: String
    var trustScreener: Bool
    var autoLoadImages: Bool
    var id: String { address }
}

struct ContactDmsgLink: Codable, Equatable, Sendable {
    let accountId: String
    var pinnedHandle: String?
    var knownResetGeneration: UInt64?
    var inboxAllow: Bool
    var verifiedAt: UInt64?
}

struct ContactFieldItem: Codable, Equatable, Sendable {
    let label: String
    let kind: String
    let value: String
}

struct ContactRecordData: Decodable, Equatable, Sendable {
    let format: String
    let contactId: String
    let nickname: String
    let displayName: String?
    let groups: [String]
    let notes: String?
    let dmsg: ContactDmsgLink?
    let externalEmails: [ContactExternalEmail]
    let fields: [ContactFieldItem]
    let blocked: Bool
    let updatedAt: UInt64

    var effectiveName: String {
        let nick = nickname.trimmingCharacters(in: .whitespacesAndNewlines)
        if !nick.isEmpty { return nick }
        if let dn = displayName?.trimmingCharacters(in: .whitespacesAndNewlines), !dn.isEmpty { return dn }
        if let handle = dmsg?.pinnedHandle, !handle.isEmpty { return "@\(handle)" }
        if let email = externalEmails.first?.address, !email.isEmpty { return email }
        if let accountId = dmsg?.accountId, !accountId.isEmpty { return accountId }
        return contactId
    }

    var subtitle: String {
        var parts: [String] = []
        if let handle = dmsg?.pinnedHandle, !handle.isEmpty { parts.append("@\(handle)") }
        else if let accountId = dmsg?.accountId { parts.append(accountId) }
        if let email = externalEmails.first?.address { parts.append(email) }
        return parts.joined(separator: " · ")
    }
}

struct ContactEntryData: Decodable, Equatable, Identifiable, Sendable {
    let id: String
    let revision: String
    let state: String
    let conflict: Bool
    let deleted: Bool
    let record: ContactRecordData
}

struct ContactSearchHitData: Decodable, Equatable, Identifiable, Sendable {
    let entry: ContactEntryData
    let matchField: String?
    let matchValue: String?
    let score: UInt32
    var id: String { entry.id }
}

struct ContactInputPayload: Encodable, Sendable {
    let nickname: String
    let displayName: String?
    let groups: [String]
    let notes: String?
    let dmsg: ContactDmsgLink?
    let externalEmails: [ContactExternalEmail]
    let fields: [ContactFieldItem]
    let blocked: Bool
}

struct ContactProjectionData: Decodable, Equatable, Sendable {
    let appliedContactUpdatedAt: UInt64
    let lastOpId: String?
    let allowAccounts: [String]
    let blockedAccounts: [String: ContactBlockSources]
    let effectiveBlockedAccounts: [String]
    let blockedExternal: [String]
    let allowedExternal: [String]
    let standaloneBlockedExternal: [String]
    let standaloneBlockedAccounts: [String]
}

struct ContactProjectionEnvelope: Decodable, Equatable, Sendable {
    let projection: ContactProjectionData
    let pendingJobs: Int
}

struct ContactSafetyWarningData: Decodable, Equatable, Identifiable, Sendable {
    let kind: String
    let pinnedHandle: String?
    let expectedAccountId: String?
    let observedAccountId: String?
    let accountId: String?
    let knownResetGeneration: UInt64?
    let observedResetGeneration: UInt64?
    var id: String { "\(kind):\(pinnedHandle ?? accountId ?? ""):\(observedAccountId ?? ""):\(observedResetGeneration ?? 0)" }
}

struct ContactSafetyReportData: Decodable, Equatable, Sendable {
    let contactId: String?
    let blocked: Bool
    let warnings: [ContactSafetyWarningData]
}

struct VcardImportResultData: Decodable, Equatable, Sendable {
    let totalCards: Int
    let imported: Int
    let updated: Int
    let skipped: Int
}

private func encodeContactInput(_ input: ContactInputPayload) throws -> String {
    let encoder = JSONEncoder()
    encoder.keyEncodingStrategy = .convertToSnakeCase
    let data = try encoder.encode(input)
    return String(decoding: data, as: UTF8.self)
}

private func formatAccountChunks(_ id: String) -> String {
    var out: [String] = []
    var idx = id.startIndex
    while idx < id.endIndex {
        let next = id.index(idx, offsetBy: 4, limitedBy: id.endIndex) ?? id.endIndex
        out.append(String(id[idx..<next]))
        idx = next
    }
    return out.joined(separator: " ")
}

struct ContactsView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @State private var scope: ContactScope = .all
    @State private var activeGroup: String?
    @State private var query = ""
    @State private var hits: [ContactSearchHitData] = []
    @State private var groups: [String] = []
    @State private var projection: ContactProjectionData?
    @State private var pendingJobs = 0
    @State private var loading = false
    @State private var failed = false
    @State private var syncingProjection = false
    @State private var creating = false
    @State private var vcardSheet = false
    @State private var newBlockedRule = ""
    @State private var addingRule = false

    private var reloadKey: String {
        "\(model.epoch):\(model.contactsRevision):\(scope.rawValue):\(activeGroup ?? ""):\(query):\(model.concealed)"
    }

    private var blockedExternalRules: [String] {
        let merged = Set((projection?.blockedExternal ?? []) + (projection?.standaloneBlockedExternal ?? []))
        return merged.sorted()
    }

    var body: some View {
        @Bindable var model = model
        WorkspaceNavigation(selection: $model.route.contact, sidebarInitiallyVisible: true) { listSelection in
            let barInList = dynamicTypeSize.isAccessibilitySize && listSelection == nil
            List(selection: listSelection) {
                if barInList {
                    scopeControls.buttonStyle(.borderless)
                        .listRowInsets(EdgeInsets()).listRowBackground(Color.clear).listRowSeparator(.hidden)
                }
                if pendingJobs > 0 {
                    VStack(alignment: .leading, spacing: 8) {
                        NoticeBar(text: String(localized: "Cloud contact rules are waiting to sync."))
                        Button {
                            Task { await syncProjection() }
                        } label: {
                            Label("Retry sync", systemImage: "arrow.triangle.2.circlepath")
                        }
                        .disabled(syncingProjection)
                    }
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                }
                if scope == .blocked {
                    Section("Blocked email rules") {
                        HStack(spacing: 8) {
                            TextField("user@example.com or @domain.com", text: $newBlockedRule)
                                .textInputAutocapitalization(.never)
                                .autocorrectionDisabled()
                                .environment(\.layoutDirection, .leftToRight)
                            Button("Block") {
                                Task { await addExternalBlock() }
                            }
                            .disabled(addingRule || newBlockedRule.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                        }
                        ForEach(blockedExternalRules, id: \.self) { rule in
                            HStack {
                                Text(verbatim: rule)
                                    .font(.footnote.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                                Spacer()
                                Button("Unblock") {
                                    Task { await removeExternalBlock(rule) }
                                }
                                .buttonStyle(.borderless)
                            }
                        }
                    }
                }
                if failed {
                    SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
                        .plainListRows(selectable: false)
                } else if loading && hits.isEmpty {
                    PlaceholderRows(identifier: "contacts.loading").plainListRows(selectable: false)
                } else if hits.isEmpty {
                    ContentUnavailableView {
                        Label(query.isEmpty ? "No contacts" : "No results", glyph: .profile)
                    } description: {
                        Text(query.isEmpty ? "Add trusted dMsg accounts and external email contacts." : "Try another name, handle or email.")
                    } actions: {
                        if query.isEmpty {
                            Button("New contact") { creating = true }
                                .buttonStyle(.borderedProminent)
                        }
                    }
                    .listRowBackground(Color.clear)
                    .listRowSeparator(.hidden)
                } else {
                    ForEach(hits) { hit in
                        contactRow(hit.entry, selectable: listSelection != nil)
                    }
                    .plainListRows(selectable: listSelection != nil)
                }
            }
            .listStyle(.plain)
            .refreshable { await load(syncRemote: true) }
            .scopeBar { if !barInList { scopeControls } }
            .privateScreen(.plain)
            .navigationTitle("Contacts")
            .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search contacts")
            .toolbar {
                ToolbarItem(placement: .topBarLeading) { ActivityButton() }
                ToolbarItemGroup(placement: .primaryAction) {
                    Button("vCard", systemImage: "square.and.arrow.up.on.square") { vcardSheet = true }
                        .accessibilityIdentifier("contacts.vcard")
                    Button("New contact", systemImage: "plus") { creating = true }
                        .accessibilityIdentifier("contacts.new")
                }
            }
            .task(id: reloadKey) {
                guard !model.concealed else { return }
                await load()
            }
            .sheet(isPresented: $vcardSheet) {
                NavigationStack {
                    ContactVcardSheet {
                        model.noteContactsChanged()
                    }
                }
            }
            .sheet(isPresented: $creating) {
                NavigationStack {
                    ContactEditorView(entry: nil) { saved in
                        model.route.contact = saved.id
                        model.noteContactsChanged()
                    }
                }
            }
        } detail: { selectedId in
            if let selectedId {
                ContactDetailView(contactId: selectedId, projection: projection)
            } else {
                ContentUnavailableView("Contacts", image: AppGlyph.profile.assetName)
            }
        }
    }

    @ViewBuilder
    private var scopeControls: some View {
        VStack(spacing: 0) {
            BrowseScopes(
                title: "Contacts",
                selection: Binding(
                    get: { scope },
                    set: { next in
                        scope = next
                        activeGroup = nil
                    }
                ),
                options: [
                    BrowseScopes.Option(value: .all, title: "All", icon: Image(systemName: "person.2"), identifier: "contacts.scope.all"),
                    BrowseScopes.Option(value: .dmsg, title: "dMsg", icon: Image(systemName: "checkmark.shield"), identifier: "contacts.scope.dmsg"),
                    BrowseScopes.Option(value: .external, title: "External", icon: Image(systemName: "envelope"), identifier: "contacts.scope.external"),
                    BrowseScopes.Option(
                        value: .blocked,
                        title: "Blocked",
                        icon: Image(systemName: "hand.raised"),
                        identifier: "contacts.scope.blocked",
                        badge: projection?.effectiveBlockedAccounts.count ?? 0
                    )
                ]
            )
            if !groups.isEmpty && scope != .blocked {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        BrowseTab(selected: activeGroup == nil) { activeGroup = nil } label: {
                            Text("All groups").font(.footnote)
                        }
                        ForEach(groups, id: \.self) { group in
                            BrowseTab(selected: activeGroup == group) {
                                activeGroup = activeGroup == group ? nil : group
                            } label: {
                                Text(verbatim: group).font(.footnote)
                            }
                        }
                    }
                    .padding(.horizontal, 16)
                }
                .edgeFade()
            }
        }
    }

    @ViewBuilder
    private func contactRow(_ entry: ContactEntryData, selectable: Bool) -> some View {
        let rowContent = HStack(spacing: 12) {
            Avatar(entry.record.effectiveName, seed: entry.record.dmsg?.accountId ?? entry.id, size: 40)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(verbatim: entry.record.effectiveName)
                        .font(.body.weight(.medium))
                        .lineLimit(1)
                    if entry.record.dmsg?.verifiedAt != nil {
                        Image(systemName: "checkmark.seal.fill")
                            .font(.footnote)
                            .foregroundStyle(Theme.forest)
                            .accessibilityLabel("Verified")
                    }
                    if entry.record.blocked {
                        Text("Blocked")
                            .font(.caption2.weight(.semibold))
                            .foregroundStyle(.white)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(Theme.badgeRed, in: Capsule())
                    }
                }
                if !entry.record.subtitle.isEmpty {
                    Text(verbatim: entry.record.subtitle)
                        .rowSubtitle()
                        .lineLimit(1)
                        .environment(\.layoutDirection, .leftToRight)
                }
            }
            Spacer(minLength: 0)
        }
        .compactObjectRow()

        if selectable {
            rowContent.tag(entry.id)
        } else {
            NavigationLink(value: entry.id) { rowContent }
        }
    }

    private func load(syncRemote: Bool = false) async {
        guard let engine = model.engine, model.unlocked else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        do {
            if syncRemote {
                let env: ContactProjectionEnvelope = try model.decode(try await engine.syncContactProjections())
                guard epoch == model.epoch else { return }
                projection = env.projection
                pendingJobs = env.pendingJobs
            } else {
                let env: ContactProjectionEnvelope = try model.decode(try await engine.contactProjectionStatus())
                guard epoch == model.epoch else { return }
                projection = env.projection
                pendingJobs = env.pendingJobs
            }
            let filterKind = activeGroup != nil ? "group" : scope.rawValue
            let searchSnap = try await engine.contactsSearch(
                query: query.trimmingCharacters(in: .whitespacesAndNewlines),
                filterKind: filterKind,
                group: activeGroup,
                limit: 200
            )
            let loadedHits: [ContactSearchHitData] = try await model.decodeInBackground(searchSnap)
            let loadedGroups = try await engine.contactGroups()
            guard epoch == model.epoch, !Task.isCancelled else { return }
            hits = loadedHits
            groups = loadedGroups
        } catch {
            if epoch == model.epoch, !Task.isCancelled { failed = true }
        }
    }

    private func syncProjection() async {
        guard let engine = model.engine, !syncingProjection else { return }
        syncingProjection = true
        defer { syncingProjection = false }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.syncContactProjections())
            projection = env.projection
            pendingJobs = env.pendingJobs
            model.notice = String(localized: "Saved")
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func addExternalBlock() async {
        guard let engine = model.engine else { return }
        let rule = newBlockedRule.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !rule.isEmpty else { return }
        addingRule = true
        defer { addingRule = false }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.contactBlockExternal(rule: rule, blocked: true))
            projection = env.projection
            pendingJobs = env.pendingJobs
            newBlockedRule = ""
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func removeExternalBlock(_ rule: String) async {
        guard let engine = model.engine else { return }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.contactBlockExternal(rule: rule, blocked: false))
            projection = env.projection
            pendingJobs = env.pendingJobs
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }
}

struct ContactDetailView: View {
    let contactId: String
    let projection: ContactProjectionData?
    @Environment(SessionModel.self) private var model
    @State private var entry: ContactEntryData?
    @State private var loading = true
    @State private var failed = false
    @State private var working = false
    @State private var editing = false
    @State private var writingLetter = false
    @State private var confirmingBlock = false
    @State private var confirmingDelete = false
    @State private var safetyReport: ContactSafetyReportData?
    @State private var showingSafety = false

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
            } else if loading && entry == nil {
                ProgressView().frame(maxWidth: .infinity)
            } else if let entry {
                let rec = entry.record
                Section {
                    HStack(spacing: 14) {
                        Avatar(rec.effectiveName, seed: rec.dmsg?.accountId ?? entry.id, size: 52)
                        VStack(alignment: .leading, spacing: 4) {
                            Text(verbatim: rec.effectiveName).font(.title3.weight(.semibold))
                            if let dn = rec.displayName, !dn.isEmpty, dn != rec.effectiveName {
                                Text(verbatim: dn).rowSubtitle()
                            }
                            HStack(spacing: 8) {
                                if rec.blocked {
                                    Text("Blocked")
                                        .font(.caption2.weight(.semibold))
                                        .foregroundStyle(.white)
                                        .padding(.horizontal, 6)
                                        .padding(.vertical, 2)
                                        .background(Theme.badgeRed, in: Capsule())
                                } else if rec.dmsg?.verifiedAt != nil {
                                    Label("Verified", systemImage: "checkmark.seal.fill")
                                        .font(.footnote)
                                        .foregroundStyle(Theme.forest)
                                } else if rec.dmsg != nil {
                                    Text("Unverified")
                                        .font(.footnote)
                                        .foregroundStyle(.secondary)
                                }
                            }
                        }
                    }
                    .padding(.vertical, 4)
                    if let dmsg = rec.dmsg {
                        Button("Write a letter", systemImage: "square.and.pencil") { writingLetter = true }
                            .disabled(working)
                        if dmsg.verifiedAt == nil {
                            Button("Mark as verified", systemImage: "checkmark.shield") {
                                Task { await markVerified(entry.id) }
                            }
                            .disabled(working)
                        }
                    }
                }

                if let dmsg = rec.dmsg {
                    Section("dMsg") {
                        FingerprintRow(title: "Account ID", value: dmsg.accountId)
                        if let handle = dmsg.pinnedHandle, !handle.isEmpty {
                            HStack {
                                Text("Handle").foregroundStyle(.secondary)
                                Spacer()
                                Text(verbatim: "@\(handle)")
                                    .font(.footnote.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                                IDCopyButton(value: "@\(handle)", label: "Copy")
                            }
                        }
                        HStack {
                            Text("Allow direct inbox contact")
                            Spacer()
                            Text(dmsg.inboxAllow ? "On" : "Off").foregroundStyle(.secondary)
                        }
                        if let sources = projection?.blockedAccounts[dmsg.accountId] {
                            let labels = [
                                sources.unifiedContact ? String(localized: "Contacts") : nil,
                                sources.legacyPolicy ? String(localized: "Inbox policy") : nil,
                                sources.mobileSafety ? String(localized: "Safety") : nil
                            ].compactMap { $0 }
                            if !labels.isEmpty {
                                Text(labels.joined(separator: " · "))
                                    .font(.footnote)
                                    .foregroundStyle(.red)
                            }
                        }
                    }
                }

                if !rec.externalEmails.isEmpty {
                    Section {
                        ForEach(Array(rec.externalEmails.enumerated()), id: \.element.address) { index, item in
                            VStack(alignment: .leading, spacing: 8) {
                                HStack {
                                    Text(verbatim: item.address)
                                        .font(.footnote.monospaced())
                                        .environment(\.layoutDirection, .leftToRight)
                                    Spacer()
                                    IDCopyButton(value: item.address, label: "Copy")
                                }
                                Toggle("Bypass Screener", isOn: Binding(
                                    get: { item.trustScreener },
                                    set: { val in Task { await updateEmailRule(entry, index: index, trustScreener: val, autoLoadImages: item.autoLoadImages) } }
                                ))
                                Toggle("Auto-load remote images", isOn: Binding(
                                    get: { item.autoLoadImages },
                                    set: { val in Task { await updateEmailRule(entry, index: index, trustScreener: item.trustScreener, autoLoadImages: val) } }
                                ))
                            }
                            .padding(.vertical, 2)
                        }
                    } header: {
                        Text("External email")
                    } footer: {
                        Text("External senders only bypass the Screener when DMARC passes.")
                    }
                }

                if !rec.groups.isEmpty {
                    Section("Groups") {
                        Text(verbatim: rec.groups.joined(separator: ", "))
                    }
                }

                if let notes = rec.notes, !notes.isEmpty {
                    Section("Notes") {
                        Text(verbatim: notes).textSelection(.enabled)
                    }
                }

                Section {
                    SettingsAction(
                        rec.blocked ? "Unblock contact" : "Block contact",
                        role: rec.blocked ? nil : .destructive,
                        working: working
                    ) {
                        confirmingBlock = true
                    }
                    SettingsAction("Delete contact", role: .destructive, working: working) {
                        confirmingDelete = true
                    }
                } footer: {
                    Text("Blocking a contact blocks mail, the Screener and channel invitations across devices. Unblocking clears every cloud block source.")
                }
            }
        }
        .privateScreen()
        .navigationTitle(entry?.record.effectiveName ?? String(localized: "Contacts"))
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if entry != nil {
                ToolbarItem(placement: .primaryAction) {
                    Button("Edit") { editing = true }
                }
            }
        }
        .task(id: "\(contactId):\(model.contactsRevision):\(model.epoch)") {
            await load()
        }
        .sheet(isPresented: $editing) {
            if let entry {
                NavigationStack {
                    ContactEditorView(entry: entry) { updated in
                        self.entry = updated
                        model.noteContactsChanged()
                    }
                }
            }
        }
        .sheet(isPresented: $writingLetter) {
            if let accountId = entry?.record.dmsg?.accountId {
                NavigationStack {
                    LetterComposerView(recipient: accountId)
                }
            }
        }
        .sheet(isPresented: $showingSafety) {
            if let entry, let report = safetyReport, !report.warnings.isEmpty {
                NavigationStack {
                    ContactSafetySheet(entry: entry, warnings: report.warnings) { updated in
                        self.entry = updated
                        self.safetyReport = nil
                        model.noteContactsChanged()
                    }
                }
            }
        }
        .confirmationDialog(
            entry?.record.blocked == true ? "Unblock contact" : "Block contact",
            isPresented: $confirmingBlock,
            titleVisibility: .visible
        ) {
            if let entry {
                Button(entry.record.blocked ? "Unblock contact" : "Block contact", role: entry.record.blocked ? nil : .destructive) {
                    Task { await setBlocked(entry.id, blocked: !entry.record.blocked) }
                }
                Button("Cancel", role: .cancel) {}
            }
        } message: {
            Text(entry?.record.blocked == true
                 ? "This removes this contact from every block source and lets messages arrive again."
                 : "This blocks mail, Screener deliveries and channel invitations from this contact across all devices.")
        }
        .confirmationDialog("Delete contact", isPresented: $confirmingDelete, titleVisibility: .visible) {
            if let entry {
                Button("Delete contact", role: .destructive) {
                    Task { await deleteContact(entry) }
                }
                Button("Cancel", role: .cancel) {}
            }
        }
    }

    private func load() async {
        guard let engine = model.engine, model.unlocked else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        do {
            let loaded: ContactEntryData? = try model.decode(try await engine.contactGet(id: contactId))
            guard epoch == model.epoch else { return }
            entry = loaded
            if let dmsg = loaded?.record.dmsg {
                let report: ContactSafetyReportData = try model.decode(
                    try await engine.contactCheckSafety(
                        accountId: dmsg.accountId,
                        resolvedHandleOwner: nil,
                        observedResetGeneration: nil
                    )
                )
                guard epoch == model.epoch else { return }
                safetyReport = report
                if !report.warnings.isEmpty { showingSafety = true }
            }
        } catch {
            if epoch == model.epoch { failed = true }
        }
    }

    private func markVerified(_ id: String) async {
        guard let engine = model.engine, !working else { return }
        working = true
        defer { working = false }
        do {
            let updated: ContactEntryData = try model.decode(try await engine.contactMarkVerified(id: id))
            entry = updated
            model.notice = String(localized: "Saved")
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func setBlocked(_ id: String, blocked: Bool) async {
        guard let engine = model.engine, !working else { return }
        working = true
        defer { working = false }
        do {
            let updated: ContactEntryData = try model.decode(try await engine.contactSetBlocked(id: id, blocked: blocked))
            entry = updated
            model.notice = String(localized: "Saved")
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func deleteContact(_ current: ContactEntryData) async {
        guard let engine = model.engine, !working else { return }
        working = true
        defer { working = false }
        do {
            _ = try await engine.contactDelete(id: current.id, parent: current.revision)
            model.route.contact = nil
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func updateEmailRule(
        _ current: ContactEntryData,
        index: Int,
        trustScreener: Bool,
        autoLoadImages: Bool
    ) async {
        guard let engine = model.engine else { return }
        var emails = current.record.externalEmails
        guard index < emails.count else { return }
        emails[index].trustScreener = trustScreener
        emails[index].autoLoadImages = autoLoadImages
        let payload = ContactInputPayload(
            nickname: current.record.nickname,
            displayName: current.record.displayName,
            groups: current.record.groups,
            notes: current.record.notes,
            dmsg: current.record.dmsg,
            externalEmails: emails,
            fields: current.record.fields,
            blocked: current.record.blocked
        )
        do {
            let json = try encodeContactInput(payload)
            let updated: ContactEntryData = try model.decode(
                try await engine.contactUpsertJson(id: current.id, parent: current.revision, inputJson: json)
            )
            entry = updated
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }
}

private struct ContactEditorView: View {
    let entry: ContactEntryData?
    let onSaved: (ContactEntryData) -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var nickname: String
    @State private var displayName: String
    @State private var groupsText: String
    @State private var accountId: String
    @State private var pinnedHandle: String
    @State private var inboxAllow: Bool
    @State private var externalEmails: [ContactExternalEmail]
    @State private var newEmail = ""
    @State private var notes: String
    @State private var saving = false
    @State private var failure: String?

    init(entry: ContactEntryData?, onSaved: @escaping (ContactEntryData) -> Void) {
        self.entry = entry
        self.onSaved = onSaved
        let rec = entry?.record
        _nickname = State(initialValue: rec?.nickname ?? "")
        _displayName = State(initialValue: rec?.displayName ?? "")
        _groupsText = State(initialValue: rec?.groups.joined(separator: ", ") ?? "")
        _accountId = State(initialValue: rec?.dmsg?.accountId ?? "")
        _pinnedHandle = State(initialValue: rec?.dmsg?.pinnedHandle ?? "")
        _inboxAllow = State(initialValue: rec?.dmsg?.inboxAllow ?? true)
        _externalEmails = State(initialValue: rec?.externalEmails ?? [])
        _notes = State(initialValue: rec?.notes ?? "")
    }

    var body: some View {
        Form {
            if let failure {
                NoticeBar(text: failure)
            }
            Section("Identity") {
                SettingsField("Private nickname") {
                    TextField("Private nickname", text: $nickname)
                }
                SettingsField("Display name") {
                    TextField("Display name", text: $displayName)
                }
                SettingsField("Groups") {
                    TextField("Team, Family", text: $groupsText)
                }
            }
            Section("dMsg") {
                MessageAccountInput(title: "Account ID", account: $accountId, identifier: "contact.account")
                SettingsField("Handle") {
                    TextField("alice", text: $pinnedHandle)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                }
                if !accountId.isEmpty {
                    Toggle("Allow direct inbox contact", isOn: $inboxAllow)
                }
            }
            Section("External email") {
                HStack(spacing: 8) {
                    TextField("alice@example.com", text: $newEmail)
                        .keyboardType(.emailAddress)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                    Button("Add") { addEmail() }
                        .disabled(!newEmail.contains("@"))
                }
                ForEach(externalEmails) { item in
                    HStack {
                        Text(verbatim: item.address)
                            .font(.footnote.monospaced())
                            .environment(\.layoutDirection, .leftToRight)
                        Spacer()
                        Button("Delete", role: .destructive) {
                            externalEmails.removeAll { $0.address == item.address }
                        }
                        .buttonStyle(.borderless)
                    }
                }
            }
            Section("Notes") {
                TextField("Notes", text: $notes, axis: .vertical)
                    .lineLimit(3...8)
            }
        }
        .disabled(saving)
        .privateScreen()
        .navigationTitle(entry == nil ? "New contact" : "Edit contact")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button("Save") { Task { await save() } }
                    .disabled(saving)
            }
        }
    }

    private func addEmail() {
        let addr = newEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard addr.contains("@") else { return }
        if !externalEmails.contains(where: { $0.address == addr }) {
            externalEmails.append(ContactExternalEmail(address: addr, trustScreener: false, autoLoadImages: false))
        }
        newEmail = ""
    }

    private func save() async {
        guard let engine = model.engine, !saving else { return }
        saving = true
        failure = nil
        defer { saving = false }
        let trimmedAccount = accountId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedHandle = pinnedHandle.trimmingCharacters(in: .whitespacesAndNewlines).replacingOccurrences(of: "@", with: "")
        let parsedGroups = groupsText
            .split(separator: ",")
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let dmsg: ContactDmsgLink? = trimmedAccount.isEmpty ? nil : ContactDmsgLink(
            accountId: trimmedAccount,
            pinnedHandle: trimmedHandle.isEmpty ? nil : trimmedHandle,
            knownResetGeneration: entry?.record.dmsg?.knownResetGeneration,
            inboxAllow: inboxAllow,
            verifiedAt: entry?.record.dmsg?.verifiedAt
        )
        let trimmedDisplay = displayName.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedNotes = notes.trimmingCharacters(in: .whitespacesAndNewlines)
        let payload = ContactInputPayload(
            nickname: nickname.trimmingCharacters(in: .whitespacesAndNewlines),
            displayName: trimmedDisplay.isEmpty ? nil : trimmedDisplay,
            groups: parsedGroups,
            notes: trimmedNotes.isEmpty ? nil : trimmedNotes,
            dmsg: dmsg,
            externalEmails: externalEmails,
            fields: entry?.record.fields ?? [],
            blocked: entry?.record.blocked ?? false
        )
        do {
            let json = try encodeContactInput(payload)
            let saved: ContactEntryData = try model.decode(
                try await engine.contactUpsertJson(id: entry?.id, parent: entry?.revision, inputJson: json)
            )
            onSaved(saved)
            dismiss()
        } catch {
            failure = error.localizedDescription
        }
    }
}

private struct ContactSafetySheet: View {
    let entry: ContactEntryData
    let warnings: [ContactSafetyWarningData]
    let onConfirmed: (ContactEntryData) -> Void
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    @State private var acknowledged = false
    @State private var working = false

    var body: some View {
        Form {
            Section {
                ForEach(warnings) { warning in
                    VStack(alignment: .leading, spacing: 6) {
                        if warning.kind == "handle_transferred" {
                            Label("Handle ownership changed", systemImage: "exclamationmark.triangle.fill")
                                .font(.headline)
                                .foregroundStyle(.red)
                            Text("This handle now points to a different dMsg account. Verify out-of-band before sending sensitive messages.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                            if let oldId = warning.expectedAccountId {
                                Text(verbatim: formatAccountChunks(oldId))
                                    .font(.footnote.monospaced())
                                    .environment(\.layoutDirection, .leftToRight)
                            }
                            if let newId = warning.observedAccountId {
                                Text(verbatim: formatAccountChunks(newId))
                                    .font(.footnote.monospaced())
                                    .foregroundStyle(.red)
                                    .environment(\.layoutDirection, .leftToRight)
                            }
                        } else {
                            Label("Encryption identity changed", systemImage: "exclamationmark.triangle.fill")
                                .font(.headline)
                                .foregroundStyle(.red)
                            Text("This contact reset their content root keys. Verify their identity out-of-band before trusting new keys.")
                                .font(.footnote)
                                .foregroundStyle(.secondary)
                        }
                    }
                    .padding(10)
                    .overlay(
                        RoundedRectangle(cornerRadius: Theme.radius)
                            .stroke(Color.red, lineWidth: 1)
                    )
                }
                Toggle("I verified this contact out-of-band", isOn: $acknowledged)
            }
            Section {
                SettingsAction("Update pinned identity", role: .destructive, working: working) {
                    Task { await confirm() }
                }
                .disabled(!acknowledged || working)
            }
        }
        .privateScreen()
        .navigationTitle("Security warning")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
        }
    }

    private func confirm() async {
        guard let engine = model.engine, acknowledged, !working else { return }
        working = true
        defer { working = false }
        let transfer = warnings.first { $0.kind == "handle_transferred" }
        let reset = warnings.first { $0.kind == "content_root_reset" }
        do {
            let updated: ContactEntryData = try model.decode(
                try await engine.contactConfirmIdentityChange(
                    id: entry.id,
                    newAccountId: transfer?.observedAccountId,
                    newPinnedHandle: transfer?.pinnedHandle,
                    newResetGeneration: reset?.observedResetGeneration
                )
            )
            onConfirmed(updated)
            dismiss()
        } catch {
            model.report(error)
        }
    }
}

private struct ContactVcardSheet: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dismiss) private var dismiss
    let onImported: () -> Void

    @State private var exported = ""
    @State private var importText = ""
    @State private var working = false
    @State private var statusText: String?

    var body: some View {
        Form {
            if let statusText {
                Section {
                    Text(statusText)
                        .font(.footnote)
                        .foregroundStyle(.secondary)
                }
            }
            Section {
                SettingsAction("Export vCard (.vcf)", working: working) {
                    Task { await exportVcard() }
                }
                if !exported.isEmpty {
                    ShareLink(item: exported) {
                        Label("Share vCard", systemImage: "square.and.arrow.up")
                    }
                }
            } header: {
                Text("Export")
            } footer: {
                Text("Exports active encrypted contacts in RFC 6350 vCard 4.0 format.")
            }
            Section {
                TextField("Paste vCard 3.0 / 4.0 (.vcf) content", text: $importText, axis: .vertical)
                    .lineLimit(5...12)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .environment(\.layoutDirection, .leftToRight)
                SettingsAction("Import vCard", working: working) {
                    Task { await importVcard() }
                }
                .disabled(working || importText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            } header: {
                Text("Import")
            }
        }
        .privateScreen()
        .navigationTitle("vCard 4.0")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Close") { dismiss() }
            }
        }
    }

    private func exportVcard() async {
        guard let engine = model.engine, !working else { return }
        working = true
        defer { working = false }
        do {
            let vcf = try await engine.contactsExportVcard()
            exported = vcf
            UIPasteboard.general.string = vcf
            statusText = String(localized: "Copied vCard 4.0 to clipboard.")
        } catch {
            model.report(error)
        }
    }

    private func importVcard() async {
        let trimmed = importText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let engine = model.engine, !trimmed.isEmpty, !working else { return }
        working = true
        defer { working = false }
        do {
            let result: VcardImportResultData = try model.decode(
                try await engine.contactsImportVcard(vcard: trimmed)
            )
            importText = ""
            statusText = "\(result.imported) / \(result.updated) / \(result.skipped)"
            onImported()
        } catch {
            model.report(error)
        }
    }
}
