import SwiftUI
import UniformTypeIdentifiers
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
    struct PgpPin: Codable, Equatable, Sendable {
        let primaryFpr: String
        let trust: String
        let certCached: [UInt8]?
    }
    var pgp: PgpPin?
    var id: String { address }
}

struct ContactDmsgLink: Codable, Equatable, Sendable {
    let accountId: String
    var pinnedHandle: String?
    var displayHandle: String? = nil
    var knownResetGeneration: UInt64?
    var inboxAllow: Bool
    var verifiedAt: UInt64?

    var visibleHandle: String? {
        let pinned = (pinnedHandle ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "@"))
        guard !pinned.isEmpty else { return nil }
        let display = (displayHandle ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .trimmingCharacters(in: CharacterSet(charactersIn: "@"))
        if !display.isEmpty && display.caseInsensitiveCompare(pinned) == .orderedSame {
            return display
        }
        return pinned
    }

    var mailRecipient: String {
        visibleHandle.map { "@\($0)" } ?? accountId
    }
}

struct ContactMailTarget: Equatable, Sendable {
    let address: String
    let accountId: String?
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
        if let handle = dmsg?.visibleHandle { return "@\(handle)" }
        if let email = externalEmails.first?.address, !email.isEmpty { return email }
        if let accountId = dmsg?.accountId, !accountId.isEmpty { return accountId }
        return contactId
    }

    var subtitle: String {
        var parts: [String] = []
        if let handle = dmsg?.visibleHandle { parts.append("@\(handle)") }
        else if let accountId = dmsg?.accountId { parts.append(accountId) }
        if let email = externalEmails.first?.address { parts.append(email) }
        return parts.joined(separator: " · ")
    }

    func mailTargets(projection: ContactProjectionData?) -> [ContactMailTarget] {
        guard !blocked else { return [] }
        var targets = externalEmails
            .map(\.address)
            .filter { projection?.blocks($0) != true }
            .map { ContactMailTarget(address: $0, accountId: nil) }
        if let dmsg, projection?.effectiveBlockedAccounts.contains(dmsg.accountId) != true {
            targets.insert(ContactMailTarget(address: dmsg.mailRecipient, accountId: dmsg.accountId), at: 0)
        }
        return targets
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
    var lastError: String? = nil
}

struct ContactSafetyWarningData: Codable, Equatable, Identifiable, Sendable {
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

extension ContactProjectionData {
    func blocks(_ address: String) -> Bool {
        let address = address.lowercased()
        let domain = address.split(separator: "@").last.map(String.init)
        return blockedExternal.contains { $0 == address || $0 == domain }
    }
}

func validContactEmail(_ address: String) -> Bool {
    let parts = address.split(separator: "@", omittingEmptySubsequences: false)
    guard parts.count == 2, !parts[0].isEmpty, parts[0].utf8.count <= 64, address.utf8.count <= 254,
          parts[0].allSatisfy({ $0.isASCII && ($0.isLetter || $0.isNumber || "!#$%&'*+/=?^_`{|}~.-".contains($0)) })
    else { return false }
    let labels = parts[1].split(separator: ".", omittingEmptySubsequences: false)
    return labels.count > 1 && labels.allSatisfy { label in
        !label.isEmpty && label.utf8.count <= 63 && label.first != "-" && label.last != "-" &&
            label.allSatisfy { $0.isASCII && ($0.isLetter || $0.isNumber || $0 == "-") }
    }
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
    @State private var indexedSections: [(index: Int, title: String, hits: [ContactSearchHitData])] = []
    @State private var loadedKey: String?
    @State private var readNumber = 0
    @State private var groups: [String] = []
    @State private var projection: ContactProjectionData?
    @State private var pendingJobs = 0
    @State private var projectionFailure: String?
    @State private var loading = false
    @State private var failed = false
    @State private var syncingProjection = false
    @State private var creating = false
    @State private var vcardSheet = false
    @State private var newBlockedRule = ""
    @State private var addingRule = false
    @State private var unblockTarget: String?

    private var reloadKey: String {
        "\(model.epoch):\(model.contactsRevision):\(scope.rawValue):\(activeGroup ?? ""):\(query):\(model.concealed)"
    }

    private var otherBlockedAccounts: [String] {
        (projection?.effectiveBlockedAccounts ?? []).filter { account in
            !hits.contains { $0.entry.record.dmsg?.accountId == account } &&
                (query.isEmpty || account.localizedCaseInsensitiveContains(query))
        }
    }

    private var blockedExternalRules: [String] {
        let merged = Set((projection?.blockedExternal ?? []) + (projection?.standaloneBlockedExternal ?? []))
        return merged.filter { query.isEmpty || $0.localizedCaseInsensitiveContains(query) }.sorted()
    }

    var body: some View {
        @Bindable var model = model
        let barInList = dynamicTypeSize.isAccessibilitySize
        List {
            if barInList {
                scopeControls.buttonStyle(.borderless)
                    .listRowInsets(EdgeInsets()).listRowBackground(Color.clear).listRowSeparator(.hidden)
            }
            if pendingJobs > 0 {
                VStack(alignment: .leading, spacing: 8) {
                    NoticeBar(text: String(localized: "Cloud contact rules are waiting to sync."))
                    if let projectionFailure {
                        Text(CoreErrorMessage.message(MobileError.Failure(code: projectionFailure))).font(.footnote)
                    }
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
                        .buttonStyle(.borderless)
                        .disabled(addingRule || newBlockedRule.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                    ForEach(blockedExternalRules, id: \.self) { rule in
                        HStack {
                            Text(verbatim: rule)
                                .font(.footnote.monospaced())
                                .environment(\.layoutDirection, .leftToRight)
                            Spacer()
                            if projection?.standaloneBlockedExternal.contains(rule) == true {
                                Button("Unblock") { Task { await removeExternalBlock(rule) } }.buttonStyle(.borderless)
                            } else { Text("Contacts").rowSubtitle() }
                        }
                    }
                }
            }
            if scope == .blocked {
                ForEach(otherBlockedAccounts, id: \.self) { account in
                    VStack(alignment: .leading) {
                        Text(verbatim: account).font(.body.monospaced()).textSelection(.enabled)
                        Button("Unblock") { unblockTarget = account }.buttonStyle(.borderless)
                            .confirmationDialog("Unblock contact", isPresented: $unblockTarget.holds(\.self, account), titleVisibility: .visible) {
                                Button("Unblock contact") { Task { await unblock(account) } }
                            } message: { Text(verbatim: account) }
                    }
                }
            }
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
                    .plainListRows(selectable: false)
            } else if loadedKey != reloadKey || loading && hits.isEmpty {
                PlaceholderRows(identifier: "contacts.loading").plainListRows(selectable: false)
            } else if hits.isEmpty && (scope != .blocked || blockedExternalRules.isEmpty && otherBlockedAccounts.isEmpty) {
                ContentUnavailableView {
                    Label(scope == .blocked && query.isEmpty ? "No blocked accounts" : (query.isEmpty && activeGroup == nil ? "No contacts" : "No results"), glyph: .profile)
                } description: {
                    if !query.isEmpty { Text("Try another name, handle or email.") }
                    else if scope != .blocked { Text("Add trusted dMsg accounts and external email contacts.") }
                } actions: {
                    if query.isEmpty && scope == .all && activeGroup == nil {
                        Button("New contact") { creating = true }
                            .buttonStyle(.borderedProminent)
                    }
                }
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
            } else if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && scope != .blocked {
                ForEach(indexedSections, id: \.index) { group in
                    let section = Section {
                        ForEach(group.hits) { contactRow($0.entry) }
                            .plainListRows()
                    } header: { Text(verbatim: group.title) }
                    if #available(iOS 26, *) {
                        section.sectionIndexLabel(indexedSections.count > 1 ? group.title : nil)
                    } else { section }
                }
            } else {
                ForEach(hits) { contactRow($0.entry) }.plainListRows()
            }
        }
        .listStyle(.plain)
        .refreshable { await load(syncRemote: true) }
        .scopeBar { if !barInList { scopeControls } }
        .privateScreen(.plain)
        .navigationTitle("Contacts")
        .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: "Search contacts")
        .toolbar {
            ToolbarItemGroup(placement: .primaryAction) {
                Button("vCard", systemImage: "square.and.arrow.up.on.square") { vcardSheet = true }
                    .accessibilityIdentifier("contacts.vcard")
                Button("New contact", systemImage: "plus") { creating = true }
                    .accessibilityIdentifier("contacts.new")
            }
        }
        .task(id: reloadKey) {
            guard !model.concealed else { return }
            if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                do { try await Task.sleep(for: .milliseconds(180)) } catch { return }
            }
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
        .navigationDestination(item: $model.route.contact) { id in
            ContactDetailView(contactId: id, projection: projection).id(id)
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
    private func contactRow(_ entry: ContactEntryData) -> some View {
        let rowContent = HStack(spacing: 12) {
            Avatar(entry.record.effectiveName, seed: entry.record.dmsg?.accountId ?? entry.id, size: 40)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 6) {
                    Text(verbatim: entry.record.effectiveName)
                        .font(.body.weight(.medium))
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 1)
                    if entry.record.dmsg?.verifiedAt != nil && !entry.record.blocked {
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
            Image(systemName: "chevron.forward").font(.footnote.weight(.semibold)).foregroundStyle(.tertiary).accessibilityHidden(true)
        }
        .compactObjectRow()

        Button { model.route.contact = entry.id } label: { rowContent.contentShape(Rectangle()) }
            .buttonStyle(.plain).accessibilityIdentifier("contacts.row." + entry.id)
    }

    private func rebuildIndexedSections() {
        guard query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && scope != .blocked else {
            indexedSections = []
            return
        }
        let collation = UILocalizedIndexedCollation.current()
        let grouped = Dictionary(grouping: hits) {
            collation.section(for: $0.entry.record.effectiveName as NSString, collationStringSelector: #selector(NSObject.description))
        }
        indexedSections = grouped.keys.sorted().map { index in
            let sortedHits = (grouped[index] ?? []).sorted {
                $0.entry.record.effectiveName.localizedStandardCompare($1.entry.record.effectiveName) == .orderedAscending
            }
            return (index: index, title: collation.sectionTitles[index], hits: sortedHits)
        }
    }

    private func load(syncRemote: Bool = false) async {
        guard let engine = model.mailContactsEngine, !model.concealed else { return }
        let key = reloadKey
        readNumber += 1
        let request = readNumber
        loading = true
        failed = false
        defer { if request == readNumber { loading = false } }
        do {
            let result: [ContactSearchHitData] = try await model.decodeInBackground(
                try await engine.contactsSearch(query: query.trimmingCharacters(in: .whitespacesAndNewlines),
                    filterKind: activeGroup == nil ? scope.rawValue : "group", group: activeGroup, limit: 200))
            let availableGroups = try await engine.contactGroups()
            guard key == reloadKey, request == readNumber, !Task.isCancelled else { return }
            hits = result.filter { hit in
                switch scope {
                case .dmsg: hit.entry.record.dmsg != nil
                case .external: !hit.entry.record.externalEmails.isEmpty
                default: true
                }
            }
            rebuildIndexedSections()
            groups = availableGroups
            loadedKey = key
            let env: ContactProjectionEnvelope = try model.decode(syncRemote ?
                try await engine.syncContactProjections() : try await engine.contactProjectionStatus())
            guard key == reloadKey, request == readNumber, !Task.isCancelled else { return }
            projection = env.projection
            pendingJobs = env.pendingJobs
            projectionFailure = env.lastError
        } catch {
            guard key == reloadKey, request == readNumber, !Task.isCancelled else { return }
            if syncRemote && loadedKey == key { model.report(error) }
            else { loadedKey = key; failed = true }
        }
    }

    private func syncProjection() async {
        guard let engine = model.mailContactsEngine, !syncingProjection else { return }
        syncingProjection = true
        defer { syncingProjection = false }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.syncContactProjections())
            projection = env.projection
            pendingJobs = env.pendingJobs
            projectionFailure = env.lastError
            model.notice = String(localized: "Saved")
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func addExternalBlock() async {
        guard let engine = model.mailContactsEngine else { return }
        let typed = newBlockedRule.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let rule = typed.hasPrefix("@") ? String(typed.dropFirst()) : typed
        guard !rule.isEmpty, !addingRule else { return }
        addingRule = true
        defer { addingRule = false }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.contactBlockExternal(rule: rule, blocked: true))
            projection = env.projection
            pendingJobs = env.pendingJobs
            projectionFailure = env.lastError
            newBlockedRule = ""
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func unblock(_ account: String) async {
        guard let engine = model.mailContactsEngine else { return }
        do {
            _ = try await engine.contactBlockAccount(accountId: account, blocked: false)
            model.noteContactsChanged()
        } catch { model.report(error) }
    }

    private func removeExternalBlock(_ rule: String) async {
        guard let engine = model.mailContactsEngine else { return }
        do {
            let env: ContactProjectionEnvelope = try model.decode(try await engine.contactBlockExternal(rule: rule, blocked: false))
            projection = env.projection
            pendingJobs = env.pendingJobs
            projectionFailure = env.lastError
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
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var entry: ContactEntryData?
    @State private var loading = true
    @State private var failed = false
    @State private var working = false
    @State private var editing = false
    @State private var reviewFailed = false
    @State private var confirmingBlock = false
    @State private var confirmingDelete = false
    @State private var safetyReport: ContactSafetyReportData?
    @State private var showingSafety = false

    private func compose(to address: String, accountId: String? = nil) {
        model.mailEditor.open(EmailComposition(initialTo: address, contactAccountId: accountId), model: model)
    }

    private var isBlocked: Bool {
        guard let record = entry?.record else { return false }
        return record.blocked || record.dmsg.map { projection?.effectiveBlockedAccounts.contains($0.accountId) == true } == true
    }

    var body: some View {
        List {
            if failed {
                SettingsLoadStatus(loading: false, failed: true) { Task { await load() } }
            } else if loading && entry == nil {
                ProgressView().frame(maxWidth: .infinity)
            } else if let entry {
                let rec = entry.record
                Section {
                    VStack(spacing: 8) {
                        Avatar(rec.effectiveName, seed: rec.dmsg?.accountId ?? entry.id, size: 80)
                        Text(verbatim: rec.effectiveName).font(.title.bold()).accessibilityAddTraits(.isHeader)
                        if let name = rec.displayName, !name.isEmpty, name != rec.effectiveName {
                            Text(verbatim: name).rowSubtitle()
                        }
                        if isBlocked { Label("Blocked", systemImage: "hand.raised").foregroundStyle(.red) }
                        else if rec.dmsg?.verifiedAt != nil && safetyReport?.warnings.isEmpty != false {
                            Label("Verified", systemImage: "checkmark.seal.fill").foregroundStyle(Theme.forest)
                        } else if rec.dmsg != nil { Text("Unverified").foregroundStyle(.secondary) }
                    }
                    .multilineTextAlignment(.center)
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 8)
                    if rec.dmsg != nil || !rec.externalEmails.isEmpty {
                        let layout = typeSize.isAccessibilitySize ? AnyLayout(VStackLayout(spacing: 8)) : AnyLayout(HStackLayout(spacing: 8))
                        let dmsgDisabled = isBlocked || working || safetyReport?.warnings.isEmpty == false
                        let totalChoices = (rec.dmsg == nil ? 0 : 1) + rec.externalEmails.count
                        let anyEnabled = (rec.dmsg != nil && !dmsgDisabled) || rec.externalEmails.contains { !isBlocked && !working && projection?.blocks($0.address) != true }
                        layout {
                            if totalChoices == 1, let dmsg = rec.dmsg {
                                Button("Compose", systemImage: "envelope") { compose(to: dmsg.mailRecipient, accountId: dmsg.accountId) }
                                    .accessibilityIdentifier("contacts.quick.compose")
                                    .disabled(dmsgDisabled)
                            } else if totalChoices == 1, let email = rec.externalEmails.first {
                                Button("Compose", systemImage: "envelope") { compose(to: email.address) }
                                    .accessibilityIdentifier("contacts.quick.compose")
                                    .disabled(isBlocked || working || projection?.blocks(email.address) == true)
                            } else if totalChoices > 1 {
                                Menu("Compose", systemImage: "envelope") {
                                    if let dmsg = rec.dmsg {
                                        Button(dmsg.mailRecipient) { compose(to: dmsg.mailRecipient, accountId: dmsg.accountId) }
                                            .disabled(dmsgDisabled)
                                    }
                                    ForEach(rec.externalEmails) { email in
                                        Button(email.address) { compose(to: email.address) }
                                            .disabled(projection?.blocks(email.address) == true)
                                    }
                                }
                                .disabled(!anyEnabled)
                                .accessibilityIdentifier("contacts.quick.compose")
                            }
                            if rec.dmsg != nil {
                                Button("Verify identity", systemImage: "checkmark.shield") { Task { await review(entry, present: true) } }
                                    .disabled(isBlocked || working)
                            }
                        }
                        .buttonStyle(.bordered)
                        .frame(maxWidth: .infinity)
                    }
                    if reviewFailed { Text("Identity could not be checked. Try again when connected.").rowSubtitle() }
                }

                if !rec.externalEmails.isEmpty {
                    Section {
                        ForEach(Array(rec.externalEmails.enumerated()), id: \.element.address) { index, item in
                            let layout = typeSize.isAccessibilitySize
                                ? AnyLayout(VStackLayout(alignment: .leading, spacing: 8))
                                : AnyLayout(HStackLayout(spacing: 8))
                            layout {
                                Button { compose(to: item.address) } label: {
                                    Text(verbatim: item.address)
                                        .fixedSize(horizontal: false, vertical: true)
                                        .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                                        .environment(\.layoutDirection, .leftToRight)
                                }
                                .buttonStyle(.borderless)
                                .disabled(isBlocked || working || projection?.blocks(item.address) == true)
                                .accessibilityHint("Compose")
                                .accessibilityIdentifier("contacts.address." + item.address)
                                IDCopyButton(value: item.address, label: "Copy")
                            }.accessibilityElement(children: .contain)
                            DisclosureGroup("Inbox settings") {
                                Toggle("Bypass Screener", isOn: Binding(
                                    get: { item.trustScreener },
                                    set: { val in Task { await updateEmailRule(entry, index: index, trustScreener: val, autoLoadImages: item.autoLoadImages) } }
                                )).disabled(working)
                                Toggle("Auto-load remote images", isOn: Binding(
                                    get: { item.autoLoadImages },
                                    set: { val in Task { await updateEmailRule(entry, index: index, trustScreener: item.trustScreener, autoLoadImages: val) } }
                                )).disabled(working)
                            }
                        }
                    } header: {
                        Text("External email")
                    } footer: {
                        Text("External senders only bypass the Screener when DMARC passes.")
                    }
                }

                if let dmsg = rec.dmsg {
                    Section("dMsg") {
                        FingerprintRow(title: "Account ID", value: dmsg.accountId)
                        if let handle = dmsg.visibleHandle {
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

                if entry.conflict {
                    NoticeBar(text: String(localized: "Saved as a separate version. Review sync conflicts."))
                }
                if !rec.fields.isEmpty {
                    Section("Details") {
                        ForEach(Array(rec.fields.enumerated()), id: \.offset) { _, field in
                            LabeledContent(field.label) { Text(verbatim: field.value).textSelection(.enabled) }
                        }
                    }
                }

                Section {
                    SettingsAction(
                        isBlocked ? "Unblock contact" : "Block contact",
                        role: isBlocked ? nil : .destructive,
                        working: working
                    ) {
                        confirmingBlock = true
                    }
                    .confirmationDialog(
                        isBlocked ? "Unblock contact" : "Block contact",
                        isPresented: $confirmingBlock,
                        titleVisibility: .visible
                    ) {
                        Button(isBlocked ? "Unblock contact" : "Block contact", role: isBlocked ? nil : .destructive) {
                            Task { await setBlocked(entry, blocked: !isBlocked) }
                        }
                        Button("Cancel", role: .cancel) {}
                    } message: {
                        Text(isBlocked
                             ? "This removes this contact from every block source and lets messages arrive again."
                             : "This blocks mail, Screener deliveries and channel invitations from this contact across all devices.")
                    }
                    SettingsAction("Delete contact", role: .destructive, working: working) {
                        confirmingDelete = true
                    }
                    .confirmationDialog("Delete contact", isPresented: $confirmingDelete, titleVisibility: .visible) {
                        Button("Delete contact", role: .destructive) {
                            Task { await deleteContact(entry) }
                        }
                        Button("Cancel", role: .cancel) {}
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
        .sheet(isPresented: $showingSafety) {
            if let entry, let report = safetyReport {
                NavigationStack {
                    ContactSafetySheet(entry: entry, warnings: report.warnings) { updated in
                        self.entry = updated
                        self.safetyReport = nil
                        model.noteContactsChanged()
                    }.id(entry.revision)
                }
            }
        }
    }

    private func load() async {
        guard let engine = model.mailContactsEngine, model.unlocked else { return }
        let epoch = model.epoch
        loading = true
        failed = false
        defer { if epoch == model.epoch { loading = false } }
        do {
            let loaded: ContactEntryData? = try model.decode(try await engine.contactGet(id: contactId))
            guard epoch == model.epoch, !Task.isCancelled else { return }
            entry = loaded
            safetyReport = nil
            if let loaded, loaded.record.dmsg != nil { await review(loaded, present: false) }
        } catch {
            if epoch == model.epoch, !Task.isCancelled { failed = true }
        }
    }

    private func review(_ current: ContactEntryData, present: Bool) async {
        guard let engine = model.mailContactsEngine else { return }
        let epoch = model.epoch
        let revision = current.revision
        if present { working = true }
        defer { if present { working = false } }
        do {
            let report: ContactSafetyReportData = try model.decode(try await engine.contactReviewIdentity(id: current.id, revision: revision))
            guard epoch == model.epoch, revision == entry?.revision, !Task.isCancelled else { return }
            reviewFailed = false
            safetyReport = report
            if present || !report.warnings.isEmpty { showingSafety = true }
        } catch {
            if epoch == model.epoch, revision == entry?.revision, !Task.isCancelled {
                reviewFailed = true
                if present { model.report(error) }
            }
        }
    }

    private func setBlocked(_ current: ContactEntryData, blocked: Bool) async {
        guard let engine = model.mailContactsEngine, !working else { return }
        working = true
        defer { working = false }
        do {
            if !blocked, !current.record.blocked, let account = current.record.dmsg?.accountId {
                _ = try await engine.contactBlockAccount(accountId: account, blocked: false)
            } else {
                entry = try model.decode(try await engine.contactSetBlocked(id: current.id, blocked: blocked))
            }
            model.notice = String(localized: "Saved")
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }

    private func deleteContact(_ current: ContactEntryData) async {
        guard let engine = model.mailContactsEngine, !working else { return }
        working = true
        defer { working = false }
        do {
            let result: ContactEntryData = try model.decode(try await engine.contactDelete(id: current.id, parent: current.revision))
            if result.conflict { model.notice = String(localized: "Saved as a separate version. Review sync conflicts.") }
            else { model.route.contact = nil }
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
        guard let engine = model.mailContactsEngine else { return }
        guard !working else { return }
        working = true
        defer { working = false }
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
            if updated.conflict { model.notice = String(localized: "Saved as a separate version. Review sync conflicts.") }
            else { entry = updated }
            model.noteContactsChanged()
        } catch {
            model.report(error)
        }
    }
}

private struct ContactEditorView: View {
    let entry: ContactEntryData?
    let onSaved: (ContactEntryData) -> Void
    @Environment(\.dynamicTypeSize) private var typeSize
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
    @State private var discarding = false
    @State private var failure: String?

    init(entry: ContactEntryData?, onSaved: @escaping (ContactEntryData) -> Void) {
        self.entry = entry
        self.onSaved = onSaved
        let rec = entry?.record
        _nickname = State(initialValue: rec?.nickname ?? "")
        _displayName = State(initialValue: rec?.displayName ?? "")
        _groupsText = State(initialValue: rec?.groups.joined(separator: ", ") ?? "")
        _accountId = State(initialValue: rec?.dmsg?.accountId ?? "")
        _pinnedHandle = State(initialValue: rec?.dmsg?.visibleHandle ?? "")
        _inboxAllow = State(initialValue: rec?.dmsg?.inboxAllow ?? true)
        _externalEmails = State(initialValue: rec?.externalEmails ?? [])
        _notes = State(initialValue: rec?.notes ?? "")
    }

    private var pendingEmail: String { newEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() }
    private var dirty: Bool {
        let rec = entry?.record
        return nickname != (rec?.nickname ?? "") || displayName != (rec?.displayName ?? "") ||
            groupsText != (rec?.groups.joined(separator: ", ") ?? "") || accountId != (rec?.dmsg?.accountId ?? "") ||
            pinnedHandle != (rec?.dmsg?.visibleHandle ?? "") || inboxAllow != (rec?.dmsg?.inboxAllow ?? true) ||
            externalEmails != (rec?.externalEmails ?? []) || !newEmail.isEmpty || notes != (rec?.notes ?? "")
    }
    private var canSave: Bool {
        let identified = [nickname, displayName, accountId, pendingEmail].contains { !$0.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty }
        return (identified || !externalEmails.isEmpty) && (accountId.isEmpty || validMessageAccount(accountId)) &&
            (pendingEmail.isEmpty || validContactEmail(pendingEmail)) &&
            (pinnedHandle.isEmpty || !accountId.isEmpty) && dirty && !saving
    }

    var body: some View {
        List { editorRows.plainListRows() }
        .listStyle(.plain)
        .disabled(saving)
        .privateScreen(.plain)
        .navigationTitle(entry == nil ? "New contact" : "Edit contact")
        .navigationBarTitleDisplayMode(.large)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel", systemImage: "xmark") { if dirty { discarding = true } else { dismiss() } }
                    .labelStyle(.iconOnly).disabled(saving)
                    .confirmationDialog("Discard unsaved changes?", isPresented: $discarding, titleVisibility: .visible) {
                        Button("Discard", role: .destructive) { dismiss() }
                    }
            }
            ToolbarItem(placement: .confirmationAction) {
                Button { Task { await save() } } label: {
                    if saving { ProgressView("Saving…") }
                    else { Label("Save", systemImage: "checkmark").labelStyle(.iconOnly) }
                }
                .accessibilityLabel("Save").disabled(!canSave)
                .accessibilityIdentifier("contacts.editor.save")
            }
        }
        .background(DraftDismissGuard(blocked: dirty || saving) { if !saving { discarding = true } })
    }

    @ViewBuilder private var editorRows: some View {
        if let failure {
            NoticeBar(text: failure)
        }
        Section {
            editorLine("Private nickname") {
                TextField("Private nickname", text: $nickname, prompt: Text(verbatim: "")).accessibilityIdentifier("contacts.editor.nickname")
            }
            editorLine("Display name") {
                TextField("Display name", text: $displayName, prompt: Text(verbatim: ""))
            }
        }
        Section {
            editorLine("External email") {
                HStack(spacing: 8) {
                    TextField("External email", text: $newEmail, prompt: Text(verbatim: ""))
                        .accessibilityIdentifier("contacts.editor.pendingEmail")
                        .keyboardType(.emailAddress)
                        .textInputAutocapitalization(.never)
                        .autocorrectionDisabled()
                        .environment(\.layoutDirection, .leftToRight)
                    Button("Add") { addEmail() }
                        .buttonStyle(.borderless)
                        .disabled(!validContactEmail(pendingEmail))
                }
            }
            if !pendingEmail.isEmpty && !validContactEmail(pendingEmail) { Text("Enter a valid email address.").rowSubtitle() }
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
        Section("dMsg") {
            MessageAccountInput(title: "Account ID", account: $accountId, identifier: "contact.account", required: !pinnedHandle.isEmpty)
            editorLine("Handle") {
                TextField("alice", text: $pinnedHandle)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .environment(\.layoutDirection, .leftToRight)
            }
            if !accountId.isEmpty {
                Toggle("Allow direct inbox contact", isOn: $inboxAllow)
            }
        }
        Section {
            editorLine("Groups") {
                TextField("Groups", text: $groupsText, prompt: Text("Team, Family"))
            }
        }
        Section("Notes") {
            TextField("Notes", text: $notes, axis: .vertical)
                .lineLimit(3...8)
        }
    }

    private func editorLine<Control: View>(_ label: LocalizedStringKey, @ViewBuilder control: () -> Control) -> some View {
        let layout = typeSize.isAccessibilitySize
            ? AnyLayout(VStackLayout(alignment: .leading, spacing: 4))
            : AnyLayout(HStackLayout(alignment: .firstTextBaseline, spacing: 10))
        return layout {
            Text(label).foregroundStyle(.secondary)
            control()
        }
    }

    private func addEmail() {
        let addr = newEmail.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard validContactEmail(addr) else { return }
        if !externalEmails.contains(where: { $0.address == addr }) {
            externalEmails.append(ContactExternalEmail(address: addr, trustScreener: false, autoLoadImages: false))
        }
        newEmail = ""
    }

    private func save() async {
        guard let engine = model.mailContactsEngine, canSave else { return }
        if !pendingEmail.isEmpty { addEmail() }
        saving = true
        failure = nil
        defer { saving = false }
        let trimmedAccount = accountId.trimmingCharacters(in: .whitespacesAndNewlines)
        let trimmedHandle = pinnedHandle.trimmingCharacters(in: .whitespacesAndNewlines).replacingOccurrences(of: "@", with: "")
        let parsedGroups = groupsText
            .split(whereSeparator: { ",，、".contains($0) })
            .map { $0.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        let sameIdentity = trimmedAccount == entry?.record.dmsg?.accountId
            && trimmedHandle.caseInsensitiveCompare(entry?.record.dmsg?.pinnedHandle ?? "") == .orderedSame
        let canonicalHandle = trimmedHandle.lowercased()
        let dmsg: ContactDmsgLink? = trimmedAccount.isEmpty ? nil : ContactDmsgLink(
            accountId: trimmedAccount,
            pinnedHandle: canonicalHandle.isEmpty ? nil : canonicalHandle,
            displayHandle: trimmedHandle.isEmpty || trimmedHandle == canonicalHandle ? nil : trimmedHandle,
            knownResetGeneration: sameIdentity ? entry?.record.dmsg?.knownResetGeneration : nil,
            inboxAllow: inboxAllow,
            verifiedAt: sameIdentity ? entry?.record.dmsg?.verifiedAt : nil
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
            if saved.conflict { model.notice = String(localized: "Saved as a separate version. Review sync conflicts.") }
            onSaved(saved)
            dismiss()
        } catch {
            failure = CoreErrorMessage.message(error)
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
                if warnings.isEmpty, let link = entry.record.dmsg {
                    FingerprintRow(title: "Account ID", value: link.accountId)
                    if let handle = link.visibleHandle { LabeledContent("Handle", value: "@" + handle) }
                }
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
                Toggle("I verified this contact out-of-band", isOn: $acknowledged).accessibilityIdentifier("contacts.identity.acknowledge")
            }
            Section {
                SettingsAction(warnings.isEmpty ? "Mark as verified" : "Update pinned identity", role: warnings.isEmpty ? nil : .destructive, working: working) {
                    Task { await confirm() }
                }
                .disabled(!acknowledged || working)
            }
        }
        .privateScreen()
        .navigationTitle(warnings.isEmpty ? "Verify identity" : "Security warning")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Cancel") { dismiss() }
            }
        }
    }

    private func confirm() async {
        guard let engine = model.mailContactsEngine, acknowledged, !working else { return }
        working = true
        defer { working = false }
        do {
            let encoder = JSONEncoder()
            encoder.keyEncodingStrategy = .convertToSnakeCase
            let json = String(decoding: try encoder.encode(warnings), as: UTF8.self)
            let updated: ContactEntryData = try model.decode(
                try await engine.contactAcceptReview(id: entry.id, revision: entry.revision, warningsJson: json))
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

    @State private var document: MailDocument?
    @State private var exporting = false
    @State private var importingFile = false
    @State private var importText = ""
    @State private var working = false
    @State private var importResult: VcardImportResultData?
    @State private var importFailure: String?

    var body: some View {
        Form {
            Section {
                SettingsAction("Export vCard (.vcf)", systemImage: "square.and.arrow.up", working: working) {
                    Task { await exportVcard() }
                }
            } header: { Text("Export") } footer: { Text("Save a copy of your contacts as a vCard file.") }
            Section {
                Button("Choose vCard file", systemImage: "doc") { importingFile = true }
                TextField("Paste vCard 3.0 / 4.0 (.vcf) content", text: $importText, axis: .vertical)
                    .lineLimit(5...12)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .environment(\.layoutDirection, .leftToRight)
                SettingsAction("Import vCard", working: working) {
                    Task { await importVcard() }
                }
                .disabled(working || importText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                if let importFailure { NoticeBar(text: importFailure) }
            } header: {
                Text("Import")
            }
            if let result = importResult {
                Section("Import results") {
                    LabeledContent("Imported", value: result.imported.formatted())
                    LabeledContent("Updated", value: result.updated.formatted())
                    LabeledContent("Skipped", value: result.skipped.formatted())
                }
            }
        }
        .privateScreen()
        .disabled(working)
        .interactiveDismissDisabled(working)
        .fileExporter(isPresented: $exporting, document: document, contentType: .vCard, defaultFilename: "Contacts.vcf") { result in
            document = nil
            if case .failure(let error) = result { model.report(error) }
        }
        .fileImporter(isPresented: $importingFile, allowedContentTypes: [.vCard]) { result in
            switch result {
            case .success(let url): Task { await readFile(url) }
            case .failure(let error): model.report(error)
            }
        }
        .onChange(of: importText) { _, text in
            if !text.isEmpty { importResult = nil }
            importFailure = nil
        }
        .navigationTitle("vCard 4.0")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItem(placement: .cancellationAction) {
                Button("Close") { dismiss() }
            }
        }
    }

    private func exportVcard() async {
        guard let engine = model.mailContactsEngine, !working else { return }
        working = true
        defer { working = false }
        do {
            let vcf = try await engine.contactsExportVcard()
            guard !model.concealed else { return }
            document = MailDocument(data: Data(vcf.utf8))
            exporting = true
        } catch {
            model.report(error)
        }
    }

    private func readFile(_ url: URL) async {
        guard !working else { return }
        working = true
        defer { working = false }
        let epoch = model.epoch
        do {
            let text = try await Task.detached {
                let scoped = url.startAccessingSecurityScopedResource()
                defer { if scoped { url.stopAccessingSecurityScopedResource() } }
                let handle = try FileHandle(forReadingFrom: url)
                defer { try? handle.close() }
                let cap = 8 * 1024 * 1024
                var data = Data()
                while let chunk = try handle.read(upToCount: 64 * 1024), !chunk.isEmpty {
                    guard data.count + chunk.count <= cap else { throw CocoaError(.fileReadTooLarge) }
                    data.append(chunk)
                }
                guard let text = String(data: data, encoding: .utf8), !text.isEmpty else { throw CocoaError(.fileReadCorruptFile) }
                return text
            }.value
            if epoch == model.epoch, !model.concealed { importText = text }
        } catch { model.report(error) }
    }

    private func importVcard() async {
        let trimmed = importText.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let engine = model.mailContactsEngine, !trimmed.isEmpty, !working else { return }
        working = true
        defer { working = false }
        do {
            let result: VcardImportResultData = try model.decode(
                try await engine.contactsImportVcard(vcard: trimmed)
            )
            importText = ""
            importResult = result
            onImported()
        } catch {
            importFailure = CoreErrorMessage.message(error)
        }
    }
}
