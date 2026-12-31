import SwiftUI
@preconcurrency import DMsgCore

struct MessagesView: View {
    @Environment(SessionModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var creating = false
    @State private var choosingEmailFolder = false
    @State private var choosingEmailCategory = false
    @State private var markingEmails: Set<String> = []
    @State private var selectingEmails = false
    @State private var emailSelection: Set<String> = []
    @State private var batchWorking = false
    @State private var confirmingBatchDelete = false
    private var emailFolder: EmailFolderKind { model.route.emailFolder }
    private var enabledEmailCategories: [EmailCategoryKind] {
        model.emailCounts?.activeCategories ?? EmailCategoryKind.allCases
    }
    private var hasEmailCategories: Bool {
        mode == .email && emailFolder == .inbox && !searchingAll && trimmedQuery.isEmpty
            && (model.emailCounts?.shouldShowCategoryBar == true)
    }
    /// Selecting hides the bar; the list keeps the category it shows.
    private var showEmailCategoryBar: Bool { hasEmailCategories && !selectingEmails }
    private var activeEmailCategory: EmailCategoryKind? {
        guard hasEmailCategories, let selected = model.route.emailCategory else { return nil }
        return enabledEmailCategories.contains(selected) ? selected : nil
    }
    private var showEmailCategoryBadges: Bool {
        (model.emailCounts?.isCategoriesEnabled ?? true)
            && ((emailFolder == .inbox && activeEmailCategory == nil) || !trimmedQuery.isEmpty)
    }
    @State private var emails: [EmailSummaryData] = []
    @State private var queued: [PendingItem] = []
    @State private var showPaused = false
    @State private var screenerDisplay = DisplayLoad()
    @State private var emailScreener: ScreenerStatusData?
    @State private var loadedEmailKey: EmailListKey?
    @State private var emailRead = 0
    private static let emailPage: UInt32 = 100
    @State private var emailLimit = Self.emailPage
    @State private var moreEmails = false
    @State private var emailSyncFailed = false
    @State private var emptyingTrash = false
    private var emailListKey: EmailListKey {
        EmailListKey(
            folder: emailFolder,
            category: trimmedQuery.isEmpty ? activeEmailCategory : nil,
            query: trimmedQuery,
            epoch: model.epoch,
            revision: model.emailRevision,
            visible: mode == .email && !searchingAll && !model.concealed
        )
    }
    @State private var loadingEmails = false
    @State private var emailFailed = false
    @State private var confirmingEmptyTrash = false
    @State private var showSuspectedSpam = false
    @State private var query = ""
    @State private var searchScope: WorkspaceSearchScope = .current
    @State private var globalSearch = GlobalSearchStore()
    @State private var hasFileOnly = false
    @State private var channelHits: [ChannelDirectoryHit] = []
    @State private var richGroups: [RichChannelSearchGroup] = []
    @State private var searched: ChannelSearchKey?
    @State private var searchingChannels = false
    @State private var searchFailed = false
    @State private var searchRetry = 0
    @State private var paging: Set<String> = []
    private var trimmedQuery: String { query.trimmingCharacters(in: .whitespacesAndNewlines) }
    private var searchingAll: Bool { searchScope == .all && !trimmedQuery.isEmpty }
    private var searchKey: ChannelSearchKey {
        ChannelSearchKey(query: mode == .conversations && !searchingAll ? trimmedQuery : "",
                         hasFile: mode == .conversations && !searchingAll && hasFileOnly,
                         epoch: model.epoch, revision: model.contentRevision, concealed: model.concealed || !model.unlocked,
                         channels: model.channels.map { ChannelSearchSource(id: $0.id, lastAt: $0.lastAt) },
                         messagesRevision: model.messageSearchRevision, blocked: model.blockedAccounts, retry: searchRetry)
    }
    private var mode: MessagesMode { model.route.messagesMode }
    private var visibleEmails: [EmailSummaryData] {
        if searchingAll {
            guard !globalSearch.failed, let result = globalSearch.result, result.query == trimmedQuery else { return [] }
            return result.emails.map(\.summary)
        }
        return loadedEmailKey == emailListKey && !emailFailed ? emails : []
    }
    private var foldSuspectedSpamActive: Bool {
        !searchingAll
            && trimmedQuery.isEmpty
            && (emailFolder == .screener || emailFolder == .inbox)
            && (model.emailCounts?.automation?.shouldFoldSuspectedSpam ?? true)
    }
    private var partitionedEmails: (primary: [EmailSummaryData], folded: [EmailSummaryData], displayed: [EmailSummaryData]) {
        EmailSummaryData.partitionSuspectedSpam(
            visibleEmails,
            foldActive: foldSuspectedSpamActive,
            expanded: showSuspectedSpam,
            selectedRoute: model.route.message,
            chosenIds: emailSelection
        )
    }
    private var selectableEmails: [EmailSummaryData] { partitionedEmails.displayed.filter(\.selectable) }
    private var chosenEmails: [EmailSummaryData] { visibleEmails.filter { emailSelection.contains($0.id) } }
    private var allSelectableEmailsChosen: Bool {
        let target = selectableEmails.prefix(200)
        return !target.isEmpty && target.allSatisfy { emailSelection.contains($0.id) }
    }
    private var anyChosenUnread: Bool { chosenEmails.contains { $0.canMarkRead && !$0.read } }
    private var anyChosenRead: Bool { chosenEmails.contains { $0.canMarkRead && $0.read } }
    private var canBatchArchive: Bool { chosenEmails.contains { $0.canArchive && !["archive", "trash"].contains($0.folder) } }
    private var canBatchRestore: Bool { chosenEmails.contains { $0.canArchive && ["archive", "trash"].contains($0.folder) } }
    private var canBatchTrash: Bool { chosenEmails.contains(where: \.canTrash) }
    private var canBatchStar: Bool { chosenEmails.contains(where: \.canStar) }
    private var canBatchCategorize: Bool {
        (model.emailCounts?.isCategoriesEnabled ?? true) && chosenEmails.contains(where: \.canCategorize)
    }
    private var preferBatchStar: Bool { chosenEmails.contains { $0.canStar && !$0.starred } }
    private var selectionTitle: String {
        String(format: NSLocalizedString("%lld selected", comment: ""), emailSelection.count)
    }
    private var channels: [ChannelItem] {
        let term = searchKey.query
        if term.isEmpty { return model.channels }
        if searched == searchKey && !channelHits.isEmpty {
            let order = Dictionary(uniqueKeysWithValues: channelHits.enumerated().map { ($1.id, $0) })
            return model.channels.filter { order[$0.id] != nil }.sorted { (order[$0.id] ?? Int.max) < (order[$1.id] ?? Int.max) }
        }
        return model.channels.filter { $0.name.localizedCaseInsensitiveContains(term) }
    }
    private var channelHitByID: [String: ChannelDirectoryHit] {
        Dictionary(uniqueKeysWithValues: channelHits.map { ($0.id, $0) })
    }

    var body: some View {
        @Bindable var model = model
        WorkspaceNavigation(selection: $model.route.message, sidebarInitiallyVisible: true) { listSelection in
            // Large text scrolls the bar away on phones. A selectable list would swallow taps on its menu.
            let barInList = dynamicTypeSize.isAccessibilitySize && listSelection == nil
            List(selection: listSelection) {
                if searchingAll {
                    GlobalSearchResultsContent(store: globalSearch, query: query)
                } else {
                if barInList {
                    bars.buttonStyle(.borderless)
                        .listRowInsets(EdgeInsets()).listRowBackground(Color.clear).listRowSeparator(.hidden)
                }
                Group {
                    if mode == .conversations { channelRows }
                    else { emailRows }
                }.plainListRows(selectable: listSelection != nil)
                }
            }.listStyle(.plain)
                .globalSearch(store: globalSearch, query: query, active: searchingAll)
                // New, removed, reordered and newly read conversations animate, except with Reduce Motion.
                .motion(Motion.move, value: channels.map { "\($0.id):\($0.unread)" })
                .refreshable {
                    if mode == .email { await synchronizeMail(everything: true) }
                    else { await model.synchronize() }
                }
                .safeAreaInset(edge: .bottom) { if mode == .email && selectingEmails && !searchingAll { emailSelectionBar } }
                .privateScreen(.plain).navigationTitle(Text(mode == .email ? emailFolder.title : "Messages"))
                .workspaceBars(.messages, retreat: listSelection == nil && !searchingAll && !selectingEmails) {
                    if !barInList && !searchingAll { bars }
                } action: { addButton.accessibilityIdentifier("bars.add") }
                .searchable(text: $query, placement: .navigationBarDrawer(displayMode: .always), prompt: mode == .conversations ? "Search messages" : "Search email")
                .searchScopes($searchScope) {
                    Text("Current").tag(WorkspaceSearchScope.current)
                    Text("All").tag(WorkspaceSearchScope.all)
                }
                .toolbar {
                    if mode == .email && selectingEmails {
                        ToolbarItem(placement: .topBarLeading) {
                            Button(allSelectableEmailsChosen ? "Deselect all" : "Select all") {
                                if allSelectableEmailsChosen { emailSelection = [] }
                                else { emailSelection = Set(selectableEmails.prefix(200).map(\.id)) }
                            }
                            .disabled(selectableEmails.isEmpty || batchWorking)
                            .accessibilityIdentifier("email.selection.all")
                        }
                        ToolbarItem(placement: .primaryAction) {
                            Button("Done") { clearEmailSelection() }
                                .disabled(batchWorking)
                                .accessibilityIdentifier("email.selection.done")
                        }
                    } else {
                        ToolbarItem(placement: .topBarLeading) { ActivityButton() }
                        ToolbarItemGroup(placement: .primaryAction) {
                            if mode == .conversations { addButton }
                            else {
                                addButton.accessibilityIdentifier("email.compose")
                                if !searchingAll {
                                    Button("Select emails", systemImage: "checkmark.circle") {
                                        selectingEmails = true
                                        emailSelection = []
                                    }
                                    .disabled(selectableEmails.isEmpty)
                                    .accessibilityIdentifier("email.select")
                                }
                            }
                            if mode == .email {
                                NavigationLink { EmailSettingsView() } label: { Label("Email and domains", systemImage: "gearshape") }.accessibilityIdentifier("email.settings.link")
                            } else {
                                NavigationLink { MessageSettingsView() } label: { Label("Message settings", systemImage: "ellipsis.circle") }.accessibilityIdentifier("messages.settings")
                            }
                        }
                    }
                }
                .task(id: searchKey) { await searchAll(searchKey) }
                .task(id: "\(mode):\(model.epoch):\(model.concealed)") {
                    guard !model.concealed else { return }
                    if mode == .conversations {
                        await model.refresh()
                        while !Task.isCancelled {
                            await model.checkChannels()
                            do { try await Task.sleep(for: .seconds(model.pollSeconds(60))) } catch { break }
                        }
                    } else {
                        await synchronizeMail()
                    }
                }
                .onChange(of: model.inboxHints) { _, _ in
                    if mode == .email { Task { await synchronizeMail() } }
                }
        } detail: { id in
            if mode == .email && selectingEmails {
                ContentUnavailableView(selectionTitle, systemImage: "checkmark.circle")
            } else if mode == .email, let id, id.hasPrefix("email:") {
                let emailId = String(id.dropFirst("email:".count))
                // Read ahead in row order, skipping messages inside a collapsed spam group.
                EmailThreadView(anchor: emailId, mailbox: partitionedEmails.displayed) { await loadEmails() }.id(emailId)
            } else if mode == .conversations, let id, let target = ChannelSearchTarget(route: id), let channel = model.channels.first(where: { $0.id == target.channel }) {
                ConversationView(channel: channel, at: target.sequence).id(id)
            } else if mode == .conversations, let channel = model.channels.first(where: { $0.id == id }) { ConversationView(channel: channel).id(channel.id) }
            else if id != nil && mode == .conversations && model.channels.isEmpty { ProgressView("Loading…") }
            else if mode == .email { ContentUnavailableView("Select an email", systemImage: "envelope") }
            else { ContentUnavailableView("Select a channel", image: AppGlyph.channels.assetName) }
        }
        .task(id: emailListKey) { await loadEmails() }
        // Category choices made on another device arrive with the content sync. The rows stay while they load.
        .onChange(of: model.contentRevision) { _, _ in
            if mode == .email { Task { await loadEmails() } }
        }
        .onChange(of: model.route.message) { _, value in
            if value?.hasPrefix("email:") != true { model.mailAhead.clear() }
            if value != nil { model.activity() }
        }
        .onChange(of: mode) { _, _ in query = ""; searchScope = .current; hasFileOnly = false; clearEmailSelection() }
        .onChange(of: emailFolder) { _, _ in showSuspectedSpam = false; clearEmailSelection() }
        .onChange(of: activeEmailCategory) { _, _ in showSuspectedSpam = false; clearEmailSelection() }
        .onChange(of: model.epoch) { _, _ in clearEmailSelection() }
        .onChange(of: model.concealed) { _, hidden in if hidden { clearEmailSelection() } }
        .onChange(of: searchingAll) { _, _ in clearEmailSelection() }
        .task(id: model.pendingLegacyDraft) {
            struct LegacyLetterDraft: Decodable { let id: String; let recipient: String; let text: String }
            guard let id = model.pendingLegacyDraft else { return }
            let epoch = model.epoch
            let drafts: [LegacyLetterDraft]
            if !model.uiTesting, let engine = model.engine,
               let snap = try? await engine.letterDrafts(),
               let loaded: [LegacyLetterDraft] = try? model.decode(snap) {
                drafts = loaded
            } else {
                drafts = []
            }
            guard !Task.isCancelled, epoch == model.epoch, model.pendingLegacyDraft == id else { return }
            model.route.letterDraft = nil
            if let draft = drafts.first(where: { $0.id == id }) {
                model.mailEditor.open(EmailComposition(initialTo: draft.recipient, initialBody: draft.text, legacyDraftID: draft.id), model: model)
            }
        }
        .onChange(of: query) { _, value in
            clearEmailSelection()
            if value.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { searchScope = .current; hasFileOnly = false }
        }
        .sheet(isPresented: $creating) { NavigationStack { ConversationSetupView { model.route.message = $0 } } }
    }

    @ViewBuilder private var bars: some View {
        @Bindable var model = model
        VStack(spacing: 0) {
            HStack(spacing: 0) {
                BrowseScopes(title: "Messages", selection: $model.route.messagesMode, options: [
                    .init(value: .conversations, title: "Channels", icon: AppGlyph.channels.image, identifier: "messages.mode.conversations", badge: model.unreadConversations),
                    .init(value: .email, title: "Email", icon: AppGlyph.mail.image, identifier: "messages.mode.email", badge: model.emailCounts?.inboxUnread ?? 0),
                ])
                if mode == .email { emailFolderMenu.padding(.trailing, 16) }
            }.font(.subheadline).padding(.bottom, 8)
            if showEmailCategoryBar {
                emailCategoryBar.font(.subheadline).padding(.bottom, 8)
            }
            if mode == .conversations && (!trimmedQuery.isEmpty || hasFileOnly) {
                HStack(spacing: 6) {
                    BrowseTab(selected: hasFileOnly) { hasFileOnly.toggle() } label: {
                        Image(systemName: "paperclip").accessibilityHidden(true)
                        Text("Attachments")
                    }.accessibilityIdentifier("messages.filter.attachments")
                    Spacer(minLength: 0)
                }.font(.subheadline).padding(.horizontal, 16).padding(.bottom, 8)
            }
        }
    }

    private var emailFolderMenu: some View {
        Button { choosingEmailFolder = true } label: {
            HStack(spacing: 5) {
                Text(emailFolder.title)
                if emailFolder == .screener, let count = model.emailCounts?.screener, count > 0 {
                    Text(verbatim: "\(count)").font(.caption2.bold().monospacedDigit())
                }
                Image(systemName: "chevron.down").font(.footnote)
            }
            .browseTabShape(selected: false)
        }
        .accessibilityLabel("Email folder").accessibilityValue(Text(emailFolder.title))
        .accessibilityIdentifier("email.folder")
        .sheet(isPresented: $choosingEmailFolder) {
            NavigationStack {
                List(EmailFolderKind.allCases) { folder in
                    let count = folder == .inbox ? model.emailCounts?.inboxUnread : folder == .screener ? model.emailCounts?.screener : nil
                    Button {
                        if folder != emailFolder {
                            model.route.message = nil
                            model.route.emailFolder = folder
                        }
                        choosingEmailFolder = false
                    } label: {
                        HStack {
                            Label(folder.title, systemImage: folder.systemImage)
                            Spacer()
                            if let count, count > 0 { Text(count, format: .number).foregroundStyle(.secondary) }
                            if folder == emailFolder { Image(systemName: "checkmark").foregroundStyle(Theme.forest) }
                        }
                    }
                    .accessibilityLabel(Text(folder.title))
                    .accessibilityValue(count.flatMap { $0 > 0 ? $0.formatted() : nil } ?? "")
                    .accessibilityAddTraits(folder == emailFolder ? .isSelected : [])
                }
                .navigationTitle("Email")
                .toolbar { ToolbarItem(placement: .cancellationAction) { Button("Close") { choosingEmailFolder = false } } }
                .privateScreen()
            }
            .presentationDetents(dynamicTypeSize.isAccessibilitySize ? [.large] : [.medium, .large])
        }

    }

    @ViewBuilder private var emailCategoryBar: some View {
        let categories = enabledEmailCategories
        let selectedTitle: LocalizedStringKey = activeEmailCategory?.title ?? "All"
        if dynamicTypeSize.isAccessibilitySize {
            Button { choosingEmailCategory = true } label: {
                HStack(spacing: 8) {
                    Text(selectedTitle).fixedSize(horizontal: false, vertical: true)
                    if let active = activeEmailCategory, let unread = model.emailCounts?.unreadCount(for: active), unread > 0 {
                        let count = unread > 99 ? "99+" : unread.formatted()
                        Text(verbatim: count).font(.caption2.bold().monospacedDigit()).foregroundStyle(Theme.paper)
                            .padding(.horizontal, 5).frame(minWidth: 18, minHeight: 18)
                            .background(Theme.forest, in: Capsule())
                            .accessibilityHidden(true)
                    }
                    Image(systemName: "chevron.down").font(.callout).accessibilityHidden(true)
                }
                .frame(maxWidth: .infinity, minHeight: 44, alignment: .leading)
                .padding(.horizontal, 16)
                .contentShape(Rectangle())
            }
            .accessibilityLabel("Category")
            .accessibilityValue(Text(selectedTitle))
            .accessibilityIdentifier("email.categories.menu")
            .confirmationDialog("Category", isPresented: $choosingEmailCategory, titleVisibility: .visible) {
                Button("All") {
                    if model.route.emailCategory != nil {
                        model.route.message = nil
                        model.route.emailCategory = nil
                    }
                }
                ForEach(categories) { cat in
                    let unread = model.emailCounts?.unreadCount(for: cat) ?? 0
                    Button {
                        if model.route.emailCategory != cat {
                            model.route.message = nil
                            model.route.emailCategory = cat
                        }
                    } label: {
                        if unread > 0 {
                            Text(cat.title) + Text(verbatim: " (\(unread.formatted()))")
                        } else {
                            Text(cat.title)
                        }
                    }
                }
                Button("Cancel", role: .cancel) {}
            }
        } else {
            ScrollViewReader { proxy in
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        BrowseTab(selected: activeEmailCategory == nil, sliding: true) {
                            if model.route.emailCategory != nil {
                                model.route.message = nil
                                model.route.emailCategory = nil
                            }
                        } label: {
                            Text("All")
                        }
                        .accessibilityIdentifier("email.category.all")

                        ForEach(categories) { cat in
                            let unread = model.emailCounts?.unreadCount(for: cat) ?? 0
                            BrowseTab(selected: activeEmailCategory == cat, sliding: true) {
                                if model.route.emailCategory != cat {
                                    model.route.message = nil
                                    model.route.emailCategory = cat
                                }
                            } label: {
                                Image(systemName: cat.systemImage).accessibilityHidden(true)
                                Text(cat.title)
                                if unread > 0 {
                                    let count = unread > 99 ? "99+" : unread.formatted()
                                    Text(verbatim: count).font(.caption2.bold().monospacedDigit()).foregroundStyle(Theme.paper)
                                        .padding(.horizontal, 5).frame(minWidth: 18, minHeight: 18)
                                        .background(Theme.forest, in: Capsule())
                                        .accessibilityHidden(true)
                                }
                            }
                            .accessibilityValue(unread > 0 ? unread.formatted() : "")
                            .accessibilityIdentifier("email.category.\(cat.rawValue)")
                        }
                    }
                    .slidingTabCapsule()
                    .motion(Motion.move, value: activeEmailCategory)
                    .padding(.horizontal, 16)
                }
                .accessibilityIdentifier("email.categories.bar")
                .edgeFade()
                // The bar comes back after selecting or unlocking; bring the chosen category into view.
                .onAppear { if let active = activeEmailCategory { proxy.scrollTo(active.id, anchor: .center) } }
            }
        }
    }

    @ViewBuilder private var channelRows: some View {
        let hitLookup = channelHitByID
        ForEach(channels, id: \.id) { channel in
            NavigationLink(value: channel.id) {
                if searchKey.query.isEmpty {
                    ChannelRow(channel: channel)
                } else {
                    let hit = hitLookup[channel.id]
                    HStack(spacing: 10) {
                        Avatar(channel.name, seed: channel.id, kind: .conversation)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(highlightedText(channel.name, spans: hit?.nameSpans)).font(.body.weight(.medium)).lineLimit(1)
                            if hit?.matchField == "member", let member = hit?.matchValue, !member.isEmpty {
                                Text(String(localized: "Member") + ": " + member).rowSubtitle().lineLimit(1)
                            }
                        }.frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
            }
                .compactObjectRow().accessibilityIdentifier("channel.row.\(channel.id)")
                .swipeActions {
                    Button(LocalizedStringKey(channel.muted ? "Unmute notifications" : "Mute notifications"), systemImage: channel.muted ? "bell" : "bell.slash") {
                        Task { await setMuted(channel, muted: !channel.muted) }
                    }.tint(Theme.forest)
                    if channel.unread > 0 || channel.news {
                        Button("Mark as read", systemImage: "checkmark") { Task { await markRead(channel) } }
                    }
                }
        }
        if !searchKey.query.isEmpty || searchKey.hasFile {
            Text("Searches messages saved on this device.").font(.footnote).foregroundStyle(.secondary)
            if searchKey.tooLong { Text("Use up to 200 characters to search.") }
            else {
                if searched == searchKey {
                    ForEach(richGroups) { group in
                        let title = model.channels.first(where: { $0.id == group.channelId })?.name ?? group.channelName
                        Section(title) {
                            ForEach(group.hits) { hit in
                                let route = ChannelSearchTarget.route(channel: group.channelId, sequence: hit.sequence)
                                NavigationLink(value: route) {
                                    VStack(alignment: .leading, spacing: 4) {
                                        if !hit.text.isEmpty {
                                            Text(highlightedText(hit.text, spans: hit.snippetSpans)).lineLimit(2)
                                        }
                                        if let name = hit.attachmentName {
                                            Label { Text(highlightedText(name, spans: hit.fileSpans)).lineLimit(2) } icon: { Image(systemName: "paperclip") }
                                        }
                                        HStack(spacing: 6) {
                                            if let sender = hit.senderName, !sender.isEmpty { Text(sender).lineLimit(1) }
                                            Spacer(minLength: 4)
                                            if hit.message.timestampMs > 0 {
                                                Text(ConversationTimeline.date(hit.message.timestampMs), format: .dateTime)
                                            }
                                        }.font(.footnote).foregroundStyle(.secondary)
                                    }
                                }.tag(route).accessibilityIdentifier("messages.hit." + group.channelId + ".\(hit.sequence)")
                            }
                            if let before = group.nextBefore {
                                Button("Load earlier messages") { Task { await moreHits(group.channelId, before: before, for: searchKey) } }
                                    .disabled(paging.contains(group.channelId))
                            }
                        }
                    }
                    if searchFailed {
                        SettingsLoadStatus(loading: false, failed: true) { searchRetry += 1 }
                            .listRowBackground(Color.clear).listRowSeparator(.hidden)
                    }
                    if searchingChannels {
                        ProgressView("Searching…").frame(maxWidth: .infinity)
                            .listRowBackground(Color.clear).listRowSeparator(.hidden)
                    } else if !searchFailed && channels.isEmpty && richGroups.isEmpty {
                        ContentUnavailableView.search(text: query)
                            .frame(maxWidth: .infinity)
                            .listRowBackground(Color.clear).listRowSeparator(.hidden).listSectionSeparator(.hidden)
                    }
                } else {
                    ProgressView("Searching…").frame(maxWidth: .infinity)
                        .listRowBackground(Color.clear).listRowSeparator(.hidden)
                }
            }
        } else if channels.isEmpty {
            if model.contentSync?.initialized == true {
                ContentUnavailableView("No channels yet", image: AppGlyph.channels.assetName, description: Text("Start a channel to exchange messages and files with members."))
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 24)
                    .listRowInsets(EdgeInsets(top: 0, leading: 20, bottom: 0, trailing: 20))
                    .listRowBackground(Color.clear).listRowSeparator(.hidden).listSectionSeparator(.hidden)
                Button("New channel") { creating = true }
                    .listRowBackground(Color.clear).listRowSeparator(.hidden)
            } else {
                ContentUnavailableView(ContentSyncStatusView.title(model.contentSync), systemImage: "arrow.triangle.2.circlepath")
                    .frame(maxWidth: .infinity)
                    .padding(.vertical, 24)
                    .listRowInsets(EdgeInsets(top: 0, leading: 20, bottom: 0, trailing: 20))
                    .listRowBackground(Color.clear).listRowSeparator(.hidden).listSectionSeparator(.hidden)
            }
        }
    }

    private func searchAll(_ key: ChannelSearchKey) async {
        channelHits = []; richGroups = []; paging = []; searchFailed = false; searched = key
        searchingChannels = (!key.query.isEmpty || key.hasFile) && !key.concealed && !key.tooLong
        guard searchingChannels else { return }
        defer { if searchKey == key && !Task.isCancelled { searchingChannels = false } }
        do { try await Task.sleep(for: .milliseconds(160)) } catch { return }
        guard await model.loadBlockedAccounts() else {
            if searchKey == key && !Task.isCancelled { searchFailed = true }
            return
        }
        #if DEBUG
        if model.uiTesting {
            var groups: [RichChannelSearchGroup] = []
            for source in key.channels {
                guard searchKey == key && !Task.isCancelled else { return }
                let page = model.conversationFixture(channel: source.id, before: nil, query: key.query)
                let hits = page.items.reversed().compactMap { item -> RichMessageSearchHit? in
                    guard !item.hidden && !item.retracted && !item.unreadable && !key.blocked.contains(item.account) else { return nil }
                    if key.hasFile && (item.attachmentDeleted || item.attachmentName == nil) { return nil }
                    if !key.query.isEmpty && !item.text.localizedCaseInsensitiveContains(key.query)
                        && !(!item.attachmentDeleted && item.attachmentName?.localizedCaseInsensitiveContains(key.query) == true) { return nil }
                    let file = (!item.attachmentDeleted ? item.attachmentName : nil).map { MessageHitFile(name: $0) }
                    return RichMessageSearchHit(channel: source.id,
                                                message: MessageHitBody(seq: item.sequence, messageId: item.id, account: item.account,
                                                                        text: item.text, createdAt: item.createdAtMs, storedAt: item.createdAtMs,
                                                                        file: file, fileDeleted: item.attachmentDeleted))
                }
                if !hits.isEmpty {
                    let name = model.channels.first(where: { $0.id == source.id })?.name ?? source.id
                    groups.append(RichChannelSearchGroup(channelId: source.id, channelName: name, hits: hits, nextBefore: page.hasMore ? page.nextBefore : nil))
                }
            }
            if searchKey == key && !Task.isCancelled { richGroups = groups }
            return
        }
        #endif
        guard let engine = model.engine else { searchFailed = true; return }
        do {
            async let listTask: [ChannelDirectoryHit] = key.query.isEmpty ? [] : model.decodeInBackground(try await engine.searchChannels(query: key.query))
            async let messagesTask: [RichChannelSearchGroup] = model.decodeInBackground(
                try await engine.searchMessagesAll(query: key.query, limitPerChannel: 5, maxChannels: 20, hasFile: key.hasFile)
            )
            let (foundChannels, rawGroups) = try await (listTask, messagesTask)
            guard searchKey == key && !Task.isCancelled else { return }
            channelHits = foundChannels
            richGroups = rawGroups.compactMap { group in
                let filtered = group.hits.filter { !key.blocked.contains($0.message.account) }
                guard !filtered.isEmpty else { return nil }
                return RichChannelSearchGroup(channelId: group.channelId, channelName: group.channelName,
                                              hits: filtered, nextBefore: group.nextBefore, topScore: group.topScore)
            }
        } catch {
            if searchKey == key && !Task.isCancelled { searchFailed = true }
        }
    }

    private func moreHits(_ channel: String, before: UInt64, for key: ChannelSearchKey) async {
        guard searched == key, paging.insert(channel).inserted else { return }
        defer { if searched == key { paging.remove(channel) } }
        guard let engine = model.engine else { return }
        do {
            let page: RichChannelMessagePage = try await model.decodeInBackground(
                try await engine.searchChannelMessages(channel: channel, query: key.query, before: before, limit: 20, hasFile: key.hasFile, sender: nil)
            )
            guard searchKey == key, let index = richGroups.firstIndex(where: { $0.channelId == channel && $0.nextBefore == before }) else { return }
            let filtered = page.hits.filter { !key.blocked.contains($0.message.account) }
            let existing = Set(richGroups[index].hits.map(\.sequence))
            richGroups[index].hits += filtered.filter { !existing.contains($0.sequence) }
            richGroups[index].nextBefore = page.hasMore ? page.nextBefore : nil
        } catch { if searchKey == key && !Task.isCancelled { searchFailed = true } }
    }

    /// Renaming a conversation stays in its settings; muting only keeps the name it has.
    private func setMuted(_ channel: ChannelItem, muted: Bool) async {
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        do {
            _ = try await engine.channelSettings(channel: channel.id, name: channel.name, muted: muted, hidden: false)
            if epoch == model.epoch {
                await model.loadChannels()
                await model.notifications.refresh(model, receive: true)
            }
        } catch { if epoch == model.epoch { model.report(error) } }
    }

    private func markRead(_ channel: ChannelItem) async {
        guard let engine = model.engine else { return }
        let epoch = model.epoch
        do {
            let page = try await engine.messages(channel: channel.id, before: nil, limit: 1)
            guard epoch == model.epoch, let last = page.items.last else { return }
            await model.channelRead(channel.id, through: last.sequence)
            if epoch == model.epoch { await model.loadChannels() }
        } catch { if epoch == model.epoch { model.report(error) } }
    }

    @ViewBuilder private var emailRows: some View {
        let current = loadedEmailKey == emailListKey
        let shown = visibleEmails
        if emailFolder == .trash && trimmedQuery.isEmpty && (model.emailCounts?.trash ?? 0) > 0 {
            Button("Empty Trash", role: .destructive) { confirmingEmptyTrash = true }
                .accessibilityIdentifier("email.empty-trash")
                .confirmationDialog("Empty Trash?", isPresented: $confirmingEmptyTrash, titleVisibility: .visible) {
                    Button("Empty Trash", role: .destructive) { Task { await emptyEmailTrash() } }
                } message: {
                    Text("Permanently delete all messages in this account’s Trash?")
                }
        }
        if let counts = model.emailCounts, case let waiting = counts.pendingMarks ?? 0, waiting > (counts.conflictingMarks ?? 0) {
            LabeledContent("Waiting to sync", value: (waiting - (counts.conflictingMarks ?? 0)).formatted())
        }
        if current && trimmedQuery.isEmpty && (emailFolder == .sent || emailFolder == .inbox) {
            if queued.contains(where: { $0.state == "paused" }) {
                Toggle("Paused", isOn: $showPaused)
            }
            ForEach(queued.filter { showPaused || $0.state != "paused" }) { row in
                PendingWorkRow(item: row) { await loadEmails() }
            }
        }
        if emailFolder == .screener, let pool = emailScreener {
            let used = ByteCountFormatter.string(fromByteCount: Int64(min(pool.usedBytes, UInt64(Int64.max))), countStyle: .binary)
            let max = ByteCountFormatter.string(fromByteCount: Int64(min(pool.maxBytes, UInt64(Int64.max))), countStyle: .binary)
            LabeledContent("Screener pool", value: "\(used) / \(max) · \(pool.usedCount)/\(pool.maxCount)")
                .font(.footnote)
                .foregroundStyle(.secondary)
                .listRowSeparator(shown.isEmpty ? .hidden : .automatic)
        }
        if emailSyncFailed {
            SettingsLoadStatus(loading: false, failed: true) { Task { await synchronizeMail(everything: true) } }
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
        }
        if current && emailFailed {
            SettingsLoadStatus(loading: false, failed: true) { Task { await loadEmails() } }
                .listRowBackground(Color.clear)
                .listRowSeparator(.hidden)
        } else if !current || loadingEmails && shown.isEmpty {
            PlaceholderRows(identifier: "email.loading")
        } else if shown.isEmpty {
            ContentUnavailableView {
                Label(trimmedQuery.isEmpty ? "No emails here" : "No results", systemImage: emailFolder.systemImage)
            } description: {
                if !trimmedQuery.isEmpty { Text("Try another subject, sender or keyword.") }
                else if emailFolder == .inbox { Text("Encrypted dMsg emails and screened external mail appear here.") }
                else { Text(emailFolder.title) }
            } actions: {
                if trimmedQuery.isEmpty && [.inbox, .sent].contains(emailFolder) {
                    Button("Compose") { model.mailEditor.open(EmailComposition(), model: model) }.buttonStyle(.borderedProminent)
                }
            }
            .frame(maxWidth: .infinity)
            .padding(.vertical, 24)
            .listRowInsets(EdgeInsets(top: 0, leading: 20, bottom: 0, trailing: 20))
            .listRowBackground(Color.clear)
            .listRowSeparator(.hidden)
            .listSectionSeparator(.hidden)
        } else {
            let partitioned = partitionedEmails
            let primaryShown = partitioned.primary
            let foldedSpam = partitioned.folded
            ForEach(primaryShown) { item in
                emailListRow(item)
            }
            if !foldedSpam.isEmpty {
                DisclosureGroup(isExpanded: Binding(
                    get: { showSuspectedSpam || primaryShown.isEmpty },
                    set: { showSuspectedSpam = $0 }
                )) {
                    ForEach(foldedSpam) { item in
                        emailListRow(item)
                    }
                } label: {
                    (Text("Suspected spam") + Text(verbatim: " · " + foldedSpam.count.formatted()))
                        .font(.subheadline.weight(.medium))
                        .foregroundStyle(.secondary)
                }
                .accessibilityIdentifier("email.suspectedSpam.group")
            }
            if moreEmails {
                LoadMoreRow(working: loadingEmails, trigger: emails.count) {
                    guard moreEmails, !loadingEmails else { return }
                    emailLimit += Self.emailPage
                    await loadEmails()
                }
            }
        }
    }

    @ViewBuilder private func emailListRow(_ item: EmailSummaryData) -> some View {
        Group {
            if selectingEmails {
                Button { toggleEmailSelection(item) } label: {
                    HStack(spacing: 10) {
                        Image(systemName: emailSelection.contains(item.id) ? "checkmark.circle.fill" : "circle")
                            .foregroundStyle(item.selectable ? Theme.forest : Color.secondary)
                            .accessibilityHidden(true)
                        EmailRowView(item: item, showCategoryBadge: showEmailCategoryBadges)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .disabled(!item.selectable || batchWorking)
                .accessibilityAddTraits(emailSelection.contains(item.id) ? .isSelected : [])
                .accessibilityIdentifier("email.select.row.\(item.emailId)")
            } else {
                NavigationLink(value: "email:\(item.emailId)") {
                    EmailRowView(item: item, showCategoryBadge: showEmailCategoryBadges)
                }
                .tag("email:" + item.emailId)
                .accessibilityIdentifier("email.row.\(item.emailId)")
                .swipeActions(edge: .leading, allowsFullSwipe: true) {
                    if item.canMarkRead && !item.read {
                        Button("Mark as read", systemImage: "envelope.open") {
                            Task { await markEmail(item, read: true) }
                        }.tint(Theme.forestFill)
                    } else if item.canArchive {
                        let restore = ["archive", "trash"].contains(item.folder)
                        let filingLabel: LocalizedStringKey = restore ? (item.outgoing ? "Restore" : "Move to Inbox") : "Archive"
                        Button(filingLabel, systemImage: restore ? "tray" : "archivebox") {
                            Task { await markEmail(item, folder: restore ? "inbox" : "archive") }
                        }.tint(Theme.forestFill)
                    }
                }
                .swipeActions(edge: .trailing, allowsFullSwipe: item.canArchive) {
                    if item.canArchive {
                        let restore = ["archive", "trash"].contains(item.folder)
                        let filingLabel: LocalizedStringKey = restore ? (item.outgoing ? "Restore" : "Move to Inbox") : "Archive"
                        Button(filingLabel, systemImage: restore ? "tray" : "archivebox") {
                            Task { await markEmail(item, folder: restore ? "inbox" : "archive") }
                        }.tint(Theme.forestFill)
                    }
                    if item.canTrash {
                        Button("Delete", systemImage: "trash", role: .destructive) {
                            Task { await markEmail(item, folder: "trash") }
                        }.tint(Theme.badgeRed)
                    }
                }
                .contextMenu {
                    if item.selectable {
                        Button("Select", systemImage: "checkmark.circle") {
                            selectingEmails = true
                            emailSelection = [item.id]
                        }
                    }
                    if item.canMarkRead {
                        Button(LocalizedStringKey(item.read ? "Mark as unread" : "Mark as read"),
                               systemImage: item.read ? "envelope.badge" : "envelope.open") {
                            Task { await markEmail(item, read: !item.read) }
                        }
                    }
                    if item.canArchive {
                        let restore = ["archive", "trash"].contains(item.folder)
                        let filingLabel: LocalizedStringKey = restore ? (item.outgoing ? "Restore" : "Move to Inbox") : "Archive"
                        Button(filingLabel, systemImage: restore ? "tray" : "archivebox") {
                            Task { await markEmail(item, folder: restore ? "inbox" : "archive") }
                        }
                    }
                    if item.canCategorize && (model.emailCounts?.isCategoriesEnabled ?? true) {
                        Menu("Category", systemImage: "tag") {
                            ForEach(enabledEmailCategories) { cat in
                                Button {
                                    Task { await setEmailCategory(item, category: cat) }
                                } label: {
                                    if item.resolvedCategory == cat {
                                        Label(cat.title, systemImage: "checkmark")
                                    } else {
                                        Label(cat.title, systemImage: cat.systemImage)
                                    }
                                }
                            }
                            if item.categorySource == "manual" {
                                Divider()
                                Button("Reset to automatic", systemImage: "arrow.counterclockwise") {
                                    Task { await setEmailCategory(item, category: nil) }
                                }
                            }
                        }
                    }
                    if item.canGuardFeedback {
                        let clearWarn = item.hasPhishingWarning || item.isSuspectedSpam
                        Button(LocalizedStringKey(clearWarn ? "Not spam" : "Mark as spam"),
                               systemImage: clearWarn ? "checkmark.shield" : "exclamationmark.octagon") {
                            Task { await guardFeedbackEmail(item, verdict: clearWarn ? "not_spam" : "spam") }
                        }
                    }
                    if item.canTrash {
                        Button("Delete", systemImage: "trash", role: .destructive) {
                            Task { await markEmail(item, folder: "trash") }
                        }
                    }
                }
            }
        }
        .compactObjectRow()
    }

    private func guardFeedbackEmail(_ item: EmailSummaryData, verdict: String) async {
        guard let engine = model.mailContactsEngine else { return }
        let epoch = model.epoch
        do {
            _ = try await engine.emailGuardFeedback(emailId: item.emailId, verdict: verdict)
            if epoch == model.epoch { await loadEmails() }
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }

    private func setEmailCategory(_ item: EmailSummaryData, category: EmailCategoryKind?) async {
        guard let engine = model.mailContactsEngine else { return }
        let epoch = model.epoch
        let senderKey = item.categorySenderKey
        do {
            _ = try await engine.emailCategorySet(emailId: item.emailId, category: category?.rawValue)
            guard epoch == model.epoch, !model.concealed else { return }
            if let category {
                let moved = String(format: NSLocalizedString("Moved to %@", comment: ""), category.localizedTitle)
                if let senderKey {
                    model.showNotice(moved, actionLabel: String(localized: "Always for this sender")) {
                        Task {
                            guard let currentEngine = model.mailContactsEngine, model.epoch == epoch else { return }
                            do {
                                _ = try await currentEngine.emailCategoryRuleSet(sender: senderKey, category: category.rawValue)
                                model.notice = String(
                                    format: NSLocalizedString("Future emails from this sender will go to %@.", comment: ""),
                                    category.localizedTitle
                                )
                                await loadEmails()
                            } catch {
                                model.report(error)
                            }
                        }
                    }
                } else {
                    model.notice = moved
                }
            } else {
                model.notice = String(localized: "Reset to automatic")
            }
            await loadEmails()
        } catch {
            if epoch == model.epoch { model.report(error) }
        }
    }

    private func runBatchCategory(_ category: EmailCategoryKind?) async {
        let ids = chosenEmails.filter(\.canCategorize).map(\.id)
        guard let engine = model.mailContactsEngine, !ids.isEmpty, !batchWorking else { return }
        batchWorking = true
        defer { batchWorking = false }
        let scope = emailListKey
        do {
            let snap = try await engine.emailCategorySetBatch(emailIds: ids, category: category?.rawValue)
            let report: EmailBatchReportData = try model.decode(snap)
            guard scope.epoch == model.epoch, !model.concealed else { return }
            let singleMsg = category.map {
                String(format: NSLocalizedString("Moved to %@", comment: ""), $0.localizedTitle)
            } ?? String(localized: "Reset to automatic")
            let sameScope = scope.folder == emailFolder && scope.category == activeEmailCategory && scope.query == trimmedQuery && emailListKey.visible && selectingEmails
            reportBatchOutcome(report, sameScope: sameScope, singleMessage: singleMsg)
            await loadEmails()
        } catch {
            if model.epoch == scope.epoch, !model.concealed { model.report(error) }
        }
    }

    private var emailSelectionBar: some View {
        VStack(spacing: 0) {
            Divider()
            Text(verbatim: selectionTitle)
                .font(.subheadline.weight(.medium))
                .monospacedDigit()
                .padding(.top, 4)
                .accessibilityIdentifier("email.selection.count")
            HStack(spacing: 16) {
                if emailFolder == .screener {
                    Button {
                        Task { await runBatchScreener("allow") }
                    } label: {
                        Label("Allow once", systemImage: "tray.and.arrow.down")
                    }
                    .disabled(emailSelection.isEmpty || batchWorking)
                    .frame(minHeight: 44)
                    .accessibilityIdentifier("email.batch.screener.allow")
                    Spacer()
                    Button(role: .destructive) {
                        confirmingBatchDelete = true
                    } label: {
                        Label("Delete", systemImage: "trash")
                    }
                    .disabled(emailSelection.isEmpty || batchWorking)
                    .frame(minHeight: 44)
                    .accessibilityIdentifier("email.batch.screener.delete")
                    .confirmationDialog(
                        String(format: NSLocalizedString("Delete %lld screened emails?", comment: ""), emailSelection.count),
                        isPresented: $confirmingBatchDelete,
                        titleVisibility: .visible
                    ) {
                        Button("Delete", role: .destructive) { Task { await runBatchScreener("delete") } }
                    } message: {
                        Text("These screened emails will be permanently deleted.")
                    }
                } else {
                    Button {
                        Task { await runBatchMark(read: anyChosenUnread) }
                    } label: {
                        Image(systemName: anyChosenUnread ? "envelope.open" : "envelope.badge")
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel(anyChosenUnread ? Text("Mark as read") : Text("Mark as unread"))
                    .disabled((!anyChosenUnread && !anyChosenRead) || batchWorking)
                    .accessibilityIdentifier("email.batch.read")

                    Spacer()

                    let restoreBatch = canBatchRestore && !canBatchArchive
                    Button {
                        Task { await runBatchMark(folder: restoreBatch ? "inbox" : "archive") }
                    } label: {
                        Image(systemName: restoreBatch ? "tray" : "archivebox")
                            .frame(minWidth: 44, minHeight: 44)
                    }
                    .accessibilityLabel(restoreBatch ? Text("Move to Inbox") : Text("Archive"))
                    .disabled((!canBatchArchive && !canBatchRestore) || batchWorking)
                    .accessibilityIdentifier("email.batch.archive")

                    if emailFolder != .trash {
                        Spacer()
                        Button(role: .destructive) {
                            Task { await runBatchMark(folder: "trash") }
                        } label: {
                            Image(systemName: "trash")
                                .frame(minWidth: 44, minHeight: 44)
                        }
                        .accessibilityLabel(Text("Delete"))
                        .disabled(!canBatchTrash || batchWorking)
                        .accessibilityIdentifier("email.batch.trash")
                    }

                    if canBatchStar || canBatchCategorize {
                        Spacer()
                        Menu {
                            if canBatchStar {
                                Button(LocalizedStringKey(preferBatchStar ? "Star" : "Remove star"),
                                       systemImage: preferBatchStar ? "star" : "star.slash") {
                                    Task { await runBatchMark(starred: preferBatchStar) }
                                }
                            }
                            if canBatchCategorize {
                                Menu("Category", systemImage: "tag") {
                                    ForEach(enabledEmailCategories) { cat in
                                        Button {
                                            Task { await runBatchCategory(cat) }
                                        } label: {
                                            Label(cat.title, systemImage: cat.systemImage)
                                        }
                                    }
                                    if chosenEmails.contains(where: { $0.categorySource == "manual" }) {
                                        Divider()
                                        Button("Reset to automatic", systemImage: "arrow.counterclockwise") {
                                            Task { await runBatchCategory(nil) }
                                        }
                                    }
                                }
                            }
                        } label: {
                            Image(systemName: "ellipsis.circle")
                                .frame(minWidth: 44, minHeight: 44)
                        }
                        .accessibilityLabel(Text("Actions"))
                        .disabled(batchWorking)
                        .accessibilityIdentifier("email.batch.more")
                    }
                }
            }
            .padding(.horizontal, 20)
        }
        .background(Theme.paper)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("email.batch.bar")
    }

    private func clearEmailSelection() {
        selectingEmails = false
        emailSelection = []
        // The bar that asks goes with the selection; the question must not return with the next one.
        confirmingBatchDelete = false
    }

    private func toggleEmailSelection(_ item: EmailSummaryData) {
        guard item.selectable, !batchWorking else { return }
        if !emailSelection.insert(item.id).inserted {
            emailSelection.remove(item.id)
        } else if emailSelection.count > 200 {
            emailSelection.remove(item.id)
        }
    }

    private func reportBatchOutcome(_ report: EmailBatchReportData, sameScope: Bool, singleMessage: String? = nil) {
        let ok = report.succeeded.count
        let skipped = report.skipped.count
        let failed = report.failed.count
        if failed > 0 {
            if sameScope {
                emailSelection = Set(report.failed.map(\.emailId))
                selectingEmails = true
            }
            model.notice = String(format: NSLocalizedString("%lld updated · %lld failed", comment: ""), ok, failed)
            return
        }
        if sameScope { clearEmailSelection() }
        if skipped > 0 {
            model.notice = String(format: NSLocalizedString("%lld updated · %lld skipped (unsupported)", comment: ""), ok, skipped)
            return
        }
        if ok == 1, let singleMessage {
            model.notice = singleMessage
        } else if ok > 0 {
            model.notice = String(format: NSLocalizedString("%lld updated", comment: ""), ok)
        }
    }

    private func runBatchMark(folder: String? = nil, read: Bool? = nil, starred: Bool? = nil) async {
        let ids = chosenEmails.map(\.id)
        guard let engine = model.mailContactsEngine, !ids.isEmpty, !batchWorking else { return }
        batchWorking = true
        defer { batchWorking = false }
        let scope = emailListKey
        do {
            let snap = try await engine.emailMarkBatch(emailIds: ids, folder: folder, read: read, starred: starred)
            model.requestMailWork()
            let report: EmailBatchReportData = try model.decode(snap)
            guard scope.epoch == model.epoch, !model.concealed else { return }
            if folder != nil, let current = model.route.message,
               current.hasPrefix("email:"),
               report.succeeded.contains(String(current.dropFirst("email:".count))) {
                model.route.message = nil
            }
            let singleMsg: String? = switch folder {
            case "archive": String(localized: "Archived")
            case "trash": String(localized: "Moved to Trash")
            case "inbox": String(localized: "Restored")
            default: nil
            }
            let sameScope = scope.folder == emailFolder && scope.query == trimmedQuery && emailListKey.visible && selectingEmails
            reportBatchOutcome(report, sameScope: sameScope, singleMessage: singleMsg)
            await loadEmails()
            await model.notifications.refresh(model)
        } catch {
            if model.epoch == scope.epoch, !model.concealed { model.report(error) }
        }
    }

    private func runBatchScreener(_ decision: String) async {
        let ids = chosenEmails.map(\.id)
        guard let engine = model.mailContactsEngine, !ids.isEmpty, !batchWorking else { return }
        batchWorking = true
        defer { batchWorking = false }
        let scope = emailListKey
        do {
            let snap = try await engine.emailScreenerDecideBatch(emailIds: ids, decision: decision, allowSender: false)
            let report: EmailBatchReportData = try model.decode(snap)
            guard scope.epoch == model.epoch, !model.concealed else { return }
            if let current = model.route.message,
               current.hasPrefix("email:"),
               report.succeeded.contains(String(current.dropFirst("email:".count))) {
                model.route.message = nil
            }
            let sameScope = scope.folder == emailFolder && scope.query == trimmedQuery && emailListKey.visible && selectingEmails
            reportBatchOutcome(report, sameScope: sameScope)
            await loadEmails()
            await model.notifications.refresh(model)
        } catch {
            if model.epoch == scope.epoch, !model.concealed { model.report(error) }
        }
    }

    private func markEmail(_ item: EmailSummaryData, folder: String? = nil, read: Bool? = nil) async {
        guard let engine = model.mailContactsEngine, markingEmails.insert(item.id).inserted else { return }
        let epoch = model.epoch
        let targetFolder = (folder == "inbox" && item.outgoing) ? "sent" : folder
        if let targetFolder, targetFolder != emailFolder.rawValue {
            withAnimation(reduceMotion ? nil : Motion.move) {
                emails.removeAll { $0.id == item.id }
            }
            if model.route.message == "email:" + item.id { model.route.message = nil }
        } else if let read, let idx = emails.firstIndex(where: { $0.id == item.id }) {
            withAnimation(reduceMotion ? nil : Motion.fade) {
                emails[idx].read = read
            }
        }
        do {
            // The mark commits locally; what follows must not swallow the next one.
            do {
                defer { markingEmails.remove(item.id) }
                _ = try await engine.emailMark(emailId: item.id, folder: folder, read: read, starred: nil)
            }
            model.requestMailWork()
            guard model.epoch == epoch, !model.concealed else { return }
            if folder != nil, model.route.message == "email:" + item.id { model.route.message = nil }
            await loadEmails()
            await model.notifications.refresh(model)
        } catch {
            if model.epoch == epoch, !model.concealed {
                await loadEmails()
                model.report(error)
            }
        }
    }

    @ViewBuilder private var addButton: some View {
        if mode == .conversations { Button("New channel", systemImage: "plus") { creating = true } }
        else { Button("Compose", systemImage: "square.and.pencil") { model.mailEditor.open(EmailComposition(), model: model) } }
    }

    private func synchronizeMail(everything: Bool = false) async {
        guard let engine = model.mailContactsEngine, mode == .email, !model.concealed else { return }
        let epoch = model.epoch
        var shouldReload = loadedEmailKey != emailListKey || emailFailed
        do {
            // Pulling to refresh runs all of the mailbox, also with automatic sync off.
            let changed = try await model.receiveMail(engine, everything: everything)
            guard epoch == model.epoch, mode == .email, !Task.isCancelled else { return }
            emailSyncFailed = false
            if changed { shouldReload = true }
            if model.uiTesting, let status = try? await engine.emailScreenerStatus(), epoch == model.epoch, !Task.isCancelled {
                emailScreener = try? model.decode(status)
            }
        } catch {
            guard epoch == model.epoch, mode == .email, !Task.isCancelled else { return }
            emailSyncFailed = true
            // The core commits each page before fetching the next. A later failure
            // must not hide committed mail, even if the next sync reports no changes.
            shouldReload = true
        }
        if shouldReload { await loadEmails() }
        await model.notifications.refresh(model)
    }

    private func loadEmails() async {
        let key = emailListKey
        guard key.visible, let engine = model.mailContactsEngine else { return }
        if let shown = loadedEmailKey, shown.folder != key.folder || shown.category != key.category || shown.query != key.query || shown.epoch != key.epoch {
            emailLimit = Self.emailPage
        }
        let limit = emailLimit
        emailRead += 1
        let request = emailRead
        loadingEmails = true
        defer { if request == emailRead { loadingEmails = false } }
        do {
            let items: [EmailSummaryData]
            if key.query.isEmpty {
                items = try await model.decodeInBackground(try await engine.emailsListFiltered(folder: key.folder.rawValue, category: key.category?.rawValue, limit: limit + 1))
            } else {
                let hits: [EmailSearchHitData] = try await model.decodeInBackground(
                    try await engine.emailsSearch(query: key.query, folder: key.folder.rawValue, limit: limit + 1))
                items = hits.map(\.summary)
            }
            guard key == emailListKey, request == emailRead, !Task.isCancelled else { return }
            model.people.request(items.compactMap(\.correspondentAccount), model: model)
            moreEmails = items.count > Int(limit)
            emails = Array(items.prefix(Int(limit)))
            emailSelection.formIntersection(emails.filter(\.selectable).map(\.id))
            loadedEmailKey = key
            emailFailed = false
            let counts: EmailCountsData = try model.decode(try await engine.emailCounts())
            guard key == emailListKey, request == emailRead, !Task.isCancelled else { return }
            model.emailCounts = counts
            let rows = try await model.pendingWork().filter { $0.kind == .mail || $0.kind == .mark }
            guard key == emailListKey, request == emailRead, !Task.isCancelled else { return }
            queued = rows
            if model.engine != nil, !model.uiTesting {
                if emailFolder == .screener {
                    await screenerDisplay.load(model, kind: "email-screener") { (pool: ScreenerStatusData) in
                        if key == emailListKey && request == emailRead { emailScreener = pool }
                    }
                }
            }
        } catch {
            guard key == emailListKey, request == emailRead, !Task.isCancelled else { return }
            loadedEmailKey = key
            emailFailed = true
        }
    }

    private func emptyEmailTrash() async {
        guard let engine = model.mailContactsEngine, !emptyingTrash else { return }
        emptyingTrash = true
        defer { emptyingTrash = false }
        do {
            _ = try await engine.emailEmptyTrash(beforeMs: nil)
            model.notice = String(localized: "Trash emptied")
            await loadEmails()
            await model.notifications.refresh(model)
        } catch {
            model.report(error)
        }
    }
}

/// A conversation in the list: bold while it has unread messages. Its time does
/// not tick, so the list stays still.
private struct EmailListKey: Equatable {
    let folder: EmailFolderKind
    let category: EmailCategoryKind?
    let query: String
    let epoch: UInt64
    let revision: Int
    let visible: Bool
}

private struct ChannelRow: View {
    let channel: ChannelItem
    @Environment(SessionModel.self) private var model
    @Environment(\.dynamicTypeSize) private var dynamicTypeSize
    private var weight: Font.Weight { channel.unread > 0 ? .semibold : .medium }
    /// A draft leads with its label in the accent colour, as Messages marks drafts.
    private var preview: Text {
        let text = model.drafts[channel.id] ?? channel.draft
        let draft = !text.isEmpty ? text : model.attachmentDrafts[channel.id]?.first?.name
        guard let draft else { return Text(channel.preview) }
        return Text("Draft: ").foregroundStyle(Theme.forest) + Text(draft)
    }

    var body: some View {
        HStack(spacing: 10) {
            Avatar(channel.name, seed: channel.id, kind: .conversation)
            VStack(alignment: .leading, spacing: 3) {
                ViewThatFits(in: .horizontal) {
                    HStack(spacing: 6) { title; Spacer(minLength: 8); time }
                    VStack(alignment: .leading) { title; time }
                }
                HStack(alignment: .top, spacing: 6) {
                    preview
                        .font(.subheadline).foregroundStyle(channel.unread > 0 ? .primary : .secondary)
                        .lineLimit(dynamicTypeSize.isAccessibilitySize ? nil : 2)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    if channel.unread > 0 {
                        Text(channel.unread.formatted()).font(.caption2.bold().monospacedDigit()).foregroundStyle(Theme.paper).countMotion(channel.unread)
                            .padding(.horizontal, 6).frame(minWidth: 20, minHeight: 20)
                            .background(channel.muted ? Color.secondary : Theme.forest, in: Capsule())
                            .popping()
                            .accessibilityLabel("Unread messages").accessibilityValue(channel.unread.formatted())
                    } else if channel.news {
                        Circle().fill(channel.muted ? Color.secondary : Theme.forest).frame(width: 8, height: 8)
                            .accessibilityElement().accessibilityLabel("Unread messages")
                    }
                }
                if channel.pendingSends > 0 || channel.status == "archived" {
                    HStack {
                        if channel.pendingSends > 0 { Label("Waiting to submit", systemImage: "clock") }
                        if channel.status == "archived" { Text("Archived") }
                    }.font(.footnote).foregroundStyle(.secondary)
                }
            }.frame(maxWidth: .infinity, alignment: .leading)
        }
    }

    private var title: some View {
        HStack(spacing: 4) {
            Text(channel.name).font(.body.weight(weight)).lineLimit(1)
            if channel.muted { Image(systemName: "bell.slash").font(.caption2).foregroundStyle(.secondary).accessibilityLabel("Mute notifications") }
        }
    }

    @ViewBuilder private var time: some View {
        if channel.lastAt > 0 {
            Text(listDateText(ConversationTimeline.date(channel.lastAt))).rowSubtitle().fixedSize()
        }
    }
}

private struct ChannelSearchKey: Equatable {
    let query: String
    let hasFile: Bool
    let epoch: UInt64
    let revision: UInt64
    let concealed: Bool
    let channels: [ChannelSearchSource]
    let messagesRevision: UInt64
    let blocked: Set<String>
    let retry: Int
    var tooLong: Bool { query.lowercased().unicodeScalars.count > 200 }
}

private struct ChannelSearchSource: Equatable {
    let id: String
    let lastAt: UInt64
}

private struct ChannelSearchTarget {
    let channel: String
    let sequence: UInt64

    static func route(channel: String, sequence: UInt64) -> String { "hit:\(channel):\(sequence)" }

    init?(route: String) {
        let fields = route.split(separator: ":", maxSplits: 2)
        guard fields.count == 3, fields[0] == "hit", let value = UInt64(fields[2]) else { return nil }
        channel = String(fields[1]); sequence = value
    }
}
