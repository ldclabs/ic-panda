import Foundation
import Security
import Observation
import SwiftUI
import AuthenticationServices
import FileProvider
@preconcurrency import DMsgCore

@MainActor @Observable
final class SessionModel {
    var engine: MobileEngine?
    private(set) var files: PrivateFiles?
    var session: SessionSnapshot?
    var epoch: UInt64 = 0 { didSet { messageSending.reset(); feedback.suspend(); vaultEditing.suspend(); people.suspend(); mailAhead.clear(); resetFilePresentation() } }
    // Background invalidates reads through epoch while retaining this workspace's forms.
    var viewGeneration: UInt64 = 0 { didSet {
        domainSetupRecords.removeAll(); mailEditor.reset(); settingsDrafts = [:]; attachmentDrafts = [:]; replyDrafts = [:]; queuingChannels = []; composerQueue = ComposerQueue()
        feedback.reset(); vaultEditing.reset(); people.reset(); thumbnails.reset()
    } }
    var lifecycle = SessionLifecycle.inactive
    var concealed: Bool { lifecycle != .active }
    var busy: Bool { busyOperation != nil }
    var unlocking: Bool { busyOperation?.kind == .unlocking }
    var initializingAccount: Bool { busyOperation?.kind == .initializingAccount }
    var synchronizing: Bool { busyOperation?.kind == .synchronizing }
    var contentSync: ContentSyncStatus?
    var syncClock = Date.now
    var error: String?
    var passkeySessionLimitCredential: Data?
    var canResetPasskeySessions: Bool { passkeySessionLimitCredential != nil }
    var showingJoinAccount = false
    var signingIntoAnotherAccount = false
    struct NoticeAction {
        let label: String
        let perform: @MainActor () -> Void
    }

    var notice: String? {
        didSet {
            noticeAction = nil
            noticeRevision &+= 1
        }
    }
    var noticeAction: NoticeAction?
    private(set) var noticeRevision: UInt64 = 0

    func showNotice(_ text: String, actionLabel: String? = nil, action: (@MainActor () -> Void)? = nil) {
        notice = text
        if let actionLabel, let action {
            noticeAction = NoticeAction(label: actionLabel, perform: action)
        }
    }
    /// Visible screens form a presentation stack; only its last screen shows feedback.
    /// Held in a separate observable object so navigation/keyboard changes never invalidate `SessionModel`.
    let overlay = ScreenOverlayState()
    var reminderEntry: ReminderEntry?
    var vault: [VaultItem] = []
    var vaultSearchMeta: [String: VaultSearchMeta] = [:]
    var channels: [ChannelItem] = []
    var blockedAccounts: Set<String> = []
    @ObservationIgnored var blockedAccountsEpoch: UInt64?
    var activeChannel: String?
    var contentRevision: UInt64 = 0
    var autoFillRevision: UInt64 = 0
    var messageSearchRevision: UInt64 = 0
    var profileRevision: UInt64 = 0
    var contactsRevision: UInt64 = 0

    func noteContactsChanged() {
        people.invalidate()
        contactsRevision &+= 1
        profileRevision &+= 1
        contentRevision &+= 1
    }
    var vaultFilter = "all"
    var vaultTag = ""
    private var preferredVaultSort: String?
    var vaultSort: String {
        get {
            if !search.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty { return preferredVaultSort ?? "relevance" }
            return preferredVaultSort == "title" ? "title" : "updated"
        }
        set { preferredVaultSort = newValue }
    }
    var vaultCounts = VaultCounts()
    var vaultLoaded = false
    var vaultFailed = false
    var vaultQueryKey: String { [search, vaultFilter, vaultTag, vaultSort].joined(separator: "\u{0}") }
    var vaultQueryIsCurrent: Bool { vaultQuery == vaultQueryKey }
    // Category counts depend on search and tag, not the selected category or sort.
    var vaultCountsKey: String { [search, vaultTag].joined(separator: "\u{0}") }
    var vaultCountsAreCurrent: Bool { vaultLoaded && vaultCountsQuery == vaultCountsKey }
    var vaultCountsQuery = ""
    var loadingVault = false
    @ObservationIgnored var vaultRequest: UUID?
    var vaultQuery = ""
    /// Navigation/layout may recreate a detail column; drafts belong to the
    /// account session and are also persisted by the core. Per-channel slots
    /// keep typing in one conversation from invalidating every other ChannelRow.
    @ObservationIgnored let drafts = ChannelDraftStore()
    // Attachments and reply targets survive navigation within this unlocked workspace.
    var attachmentDrafts: [String: [LibraryFile]] = [:]
    var replyDrafts: [String: MessageItem] = [:]
    var queuingChannels: Set<String> = []
    @ObservationIgnored var composerQueue = ComposerQueue()
    /// In-memory form drafts never cross a lock or account transition.
    var settingsDrafts: [String: Data] = [:]
    var accountIdentities: [String: LocalAccountIdentity] = [:]
    var deviceLabels: [String: String] = [:]
    let messageSending = MessageSending()
    var domainSetupRecords: [String: ClaimedDomainResponseData] = [:]
    let mailEditor = MailEditorStore()
    var emailRevision = 0
    var syncingEmail = false
    @ObservationIgnored var syncEmailAgain = false
    @ObservationIgnored var syncEmailEpoch: UInt64 = 0
    /// When waiting mail and messages may go again.
    @ObservationIgnored let mailDue = DueTimer()
    @ObservationIgnored let messagesDue = DueTimer()
    @ObservationIgnored let mailAhead = MailReadAhead()
    let feedback = FeedbackWorkspace()
    let vaultEditing = VaultEditing()
    let people = PeopleDirectory()
    let thumbnails = ThumbnailStore()
    // A paste can stay in the editor while the last text that fits is checkpointed.
    @ObservationIgnored var dirtyDrafts: [String: String] = [:]
    private var pendingMessageDrafts: [MessageDraft] {
        dirtyDrafts.map { channel, text in
            MessageDraft(channel: channel, text: text, stamp: nil, attachments: [], replySequence: nil, replyDigest: nil)
        }
    }
    var library: LibraryListing = .empty
    var cloudBackups: [CloudBackup] = []
    var cloudBackupsFailed = false
    var cloudBackupsKnown = false
    var cloudBackupRequest: UUID?
    var loadingCloudBackups: Bool { cloudBackupRequest != nil }
    /// The folder on top of the Files stack.
    var filesFolder: String {
        for entry in route.filesPath.reversed() { if case .folder(let id) = entry { return id } }
        return "root"
    }
    /// What each visited folder held, so going back shows it at once.
    var filesListings: [String: LibraryListing] = [:]
    var filesSearches: [String: String] = [:]
    var filesSearch: String {
        get { filesSearches[filesFolder] ?? "" }
        set { setFileSearch(newValue, in: filesFolder) }
    }
    var filesScope = FileScope.local {
        didSet { if filesScope != oldValue { route.file = nil } }
    }
    var filesSort = FileSort.name
    var filesFavoritesOnly = false
    var filesTag = ""
    var fileTags: [FileTagCount] = []
    var fileSearchMeta: [String: FileSearchMeta] = [:]
    var folderSearchMeta: [String: FileSearchMeta] = [:]
    var filesLoading = false
    var filesLoaded = false
    var filesFailed = false
    @ObservationIgnored var filesRequest: UUID?
    var filesQuery = ""
    var filesRevision: UInt64 = 0
    var filesLocalOnly: LocalOnly?
    var filesPendingImports = 0
    var filesSharedImports = 0
    var incomingSharesArrived: UInt64 = 0
    @ObservationIgnored var announcedShares: Set<String> = []
    @ObservationIgnored var tabRefreshedAt: [AppTab: Date] = [:]
    var fileOperations: Set<String> = []
    var cloudBackupsObservedAt: UInt64?
    var cloudBackupsComplete = false
    var cloudBackupsError: String?
    var cloudCapacity: FileBackupCapacity?
    var cloudCapacityRequest: UUID?
    var cloudCapacityFailed = false
    var cloudStorageBreakdownRevision: UInt64 = 0
    var filesQueryKey: String { [filesFolder, filesSearch, filesFavoritesOnly ? "1" : "0", filesTag].joined(separator: "\u{0}") }
    var filesQueryIsCurrent: Bool { filesQuery == filesQueryKey }
    var approvals: [ApprovalView] = []
    var recoveryWarning: RecoveryObservation?
    var recoveryRefreshFailed = false
    var checkingRecovery = false
    var selectedTab: AppTab = .vault {
        didSet {
            if selectedTab != oldValue, let files { makePreferences().writeInBackground(at: files.root, syncAvatars: false) }
        }
    }
    /// Where the person is in each tab. Unlocking returns there; it stays in memory,
    /// so a restart or another account starts fresh.
    var route = WorkspaceRoute()
    @ObservationIgnored private var routeAccount: String?
    /// Accounts that dismissed the reminder about files without a cloud backup.
    var backupHintDismissed: Set<String> = []
    var nearbyDiscoveryAccounts: Set<String> = []
    var nearbyDiscoveryEnabled: Bool { session?.account.map(nearbyDiscoveryAccounts.contains) ?? false }

    var immediateBackgroundLock = false {
        didSet {
            if immediateBackgroundLock != oldValue { persistSettings() }
        }
    }
    /// Accounts whose security-alert prompt was set aside on this device.
    var notificationSetupDismissed: Set<String> = []
    var search = ""
    var vaultHasMore = false
    let clipboard = PrivateClipboard()
    let transfer = TransferModel()
    let fileTransfers = FileTransfers()
    let deviceTransfer = DeviceTransferModel()
    let nearbyShare = NearbyShareModel()
    let apple = NativeApple()
    let push = NativePush()
    let notifications = NativeNotifications()
    let purchases = PurchaseModel()
    let appUpdates = AppUpdateModel()
    let webLogin = WebLogin()
    let passkeyLogin = PasskeyLogin()
    @ObservationIgnored private let privacyShield = PrivacyShield()
    @ObservationIgnored private var backgroundAt: ContinuousClock.Instant?
    @ObservationIgnored private var lastActivity = ContinuousClock.now
    @ObservationIgnored private var security: AppleSecurity?
    private(set) var opening = false
    @ObservationIgnored private var closing: Task<Void, Never>?
    var authenticationGeneration: UInt64 = 0
    @ObservationIgnored private var lifecycleGeneration: UInt64 = 0
    @ObservationIgnored var pushRouteGeneration: UInt64 = 0
    @ObservationIgnored var resolvingPushRoute: (route: String, epoch: UInt64)?
    @ObservationIgnored private var backgroundFinish: (operation: OperationToken, task: BackgroundTaskBox, timeout: Task<Void, Never>)?
    @ObservationIgnored var cursorReports: [String: Task<Void, Never>] = [:]
    @ObservationIgnored var pendingCursorChannels: Set<String> = []
    @ObservationIgnored var hintFollowups: [String: Task<Void, Never>] = [:]
    var emailCounts: EmailCountsData?
    @ObservationIgnored var channelChecked: [String: ContinuousClock.Instant] = [:]
    @ObservationIgnored var channelReadAhead: [String: ContinuousClock.Instant] = [:]
    var isForeground: Bool { lifecycle == .active || lifecycle == .resuming }
    @ObservationIgnored var automaticUnlock = AutomaticUnlockPolicy()
    private var busyOperation: (id: UUID, kind: SessionOperation)?
    @ObservationIgnored private var lastSessionSequence: UInt64 = 0
    @ObservationIgnored private var fixtureLoaded = false
    /// Accounts that turned automatic sync off; every other account syncs.
    var manualSyncAccounts: Set<String> = []
    /// Accounts already told that they sync automatically.
    var syncIntroduced: Set<String> = []
    @ObservationIgnored var automaticPassRunning = false
    @ObservationIgnored var automaticOperation: OperationToken?
    @ObservationIgnored var unlockRetryDue = false
    /// The relay is telling this device what moved, so polling is only a backstop.
    var hintsConnected = false
    /// Counts hints per channel; an open conversation reads when its count moves.
    var channelHints: [String: UInt64] = [:]
    /// Moves on each letter hint; an open inbox reads when it does.
    var inboxHints: UInt64 = 0
    @ObservationIgnored var recoveryOperation: OperationToken?
    @ObservationIgnored var recoveryRequest: UUID?
    @ObservationIgnored var seenRecoveryDigests: [String: String] = [:]
    @ObservationIgnored var integrationReset: Task<Void, Never>?
    @ObservationIgnored var autoFillGeneration: UInt64 = 0
    @ObservationIgnored var autoFillTask: Task<Void, Never>?
    var autoFillIssue: String?
    var autoFillHeader: ExportHeader?
    #if DEBUG
    let uiTesting = ProcessInfo.processInfo.arguments.contains("--ui-testing")
    var fixtureFiles: [LibraryFile] = []
    var fixtureFileFolders: [FolderItem] = []
    var fixtureFileVersions: [String: [LibraryVersion]] = [:]
    var fixtureFileLoads = 0
    var fixtureFileCloudLoads = 0
    var fixtureBreakdownReads = 0
    var fixtureFileSaves = 0
    var fixtureFileMoveFailed = false
    var fixtureFileLinks: [FileLink] = []
    var fixtureFileRequests: [FileRequest]?
    var fixtureReceivedFiles: [ReceivedFile] = []
    var fixtureFileRequestAttempts = 0
    var fixtureFileLinkAttempts = 0
    var fixtureFileLinkRefreshes = 0
    var fixtureVaultItems: [VaultItem] = []
    var fixtureVaultHistory: [String: [VaultItem]] = [:]
    var fixtureVaultSaveAttempts = 0
    var fixtureVaultFieldReadAttempts = 0
    var fixtureVaultRefreshScheduled = false
    var fixtureChannelMessages: [MessageItem] = []
    var fixtureChannelRefreshes = 0
    var fixtureInitializationAttempts = 0
    var fixtureGrantReview: DisplayValue?
    var fixtureApprovalInFlight = false
    var fixtureApprovalRefreshFailed = false
    #else
    let uiTesting = false
    #endif

    var syncCoolingDown: Bool {
        contentSync?.error == "SYNC_BUSY" && (contentSync?.retryAtMs ?? 0) > UInt64(syncClock.timeIntervalSince1970 * 1000)
    }

    var localAccount: Bool { session?.accountKind == "local" }
    var cloudAccount: Bool { session?.accountKind == "cloud" || (session?.accountKind == "" && session?.account != nil) }
    var unlocked: Bool { session?.state == "unlocked" }
    var needsAccountSetup: Bool { session?.state == "no_account" || session?.setupPending == true }
    // A renewable passkey login alone does not provide a workspace to unlock.
    var canUnlockWorkspace: Bool {
        guard !signingIntoAnotherAccount, let session, session.account != nil, !needsAccountSetup else { return false }
        return session.state == "locked" && (session.fastUnlock || session.loginRenewable)
    }
    var automaticSyncEnabled: Bool { cloudAccount && (session?.account.map { !manualSyncAccounts.contains($0) } ?? false) }


    private(set) var environment = "production"
    private(set) var keychainPreparationFailure: KeychainMigration.Failure?

    func start(retrying: Bool = false) async {
        guard !opening, engine == nil else { return }
        lifecycle = UIApplication.shared.applicationState == .active ? .resuming : .inactive
        opening = true; defer { opening = false }
        keychainPreparationFailure = nil
        #if DEBUG
        if uiTesting {
            if ProcessInfo.processInfo.arguments.contains("--ui-keychain-missing") {
                keychainPreparationFailure = .preparationMissing; lifecycle = .active; return
            }
            if !fixtureLoaded, !retrying, ProcessInfo.processInfo.arguments.contains("--ui-keychain-retry") {
                keychainPreparationFailure = .unavailable(errSecInteractionNotAllowed); lifecycle = .active; return
            }
            if !fixtureLoaded { loadFixtures(); fixtureLoaded = true }
            // Reproduce an unlocked view appearing before authentication uncovers it.
            if ProcessInfo.processInfo.arguments.contains("--ui-account-unlock") {
                selectedTab = .account; lifecycle = .resuming
                try? await Task.sleep(for: .seconds(2))
            }
            lifecycle = .active; return
        }
        #endif
        guard UIApplication.shared.isProtectedDataAvailable else {
            error = String(localized: "Unlock this iPhone to open dMsg."); return
        }
        let openingEpoch = epoch
        do {
            await closing?.value; closing = nil
            guard UIApplication.shared.isProtectedDataAvailable, openingEpoch == epoch else { return }
            environment = MobileDeployment.wantsStaging ? "staging" : "production"
            let deployment = try MobileDeployment.load()
            if try deployment.recordSelection() { invalidateSystemExports() }
            let name = deployment.name
            let files = try await Task.detached { try PrivateFiles(environment: name) }.value
            let preferences = try LocalPreferences.read(at: files.root)
            manualSyncAccounts = preferences.manualSyncAccounts ?? []
            syncIntroduced = preferences.syncIntroduced ?? []
            notificationSetupDismissed = preferences.notificationSetupDismissed ?? []
            accountIdentities = preferences.accountIdentities ?? [:]
            deviceLabels = preferences.deviceLabels ?? [:]
            nearbyDiscoveryAccounts = preferences.nearbyDiscoveryAccounts ?? []
            immediateBackgroundLock = preferences.immediateBackgroundLock
            backupHintDismissed = preferences.backupHintDismissed ?? []
            appUpdates.restore(cachedCheck: preferences.cachedAppUpdate,
                               dismissedVersion: preferences.dismissedUpdateVersion)
            selectedTab = preferences.lastTab == "contacts" ? .account : preferences.lastTab.flatMap(AppTab.init(rawValue:)) ?? .vault
            let security = try await Task.detached {
                try AppleSecurity(installation: files.installation, environment: deployment.name,
                                  notificationWorkspace: files.workspace)
            }.value
            guard UIApplication.shared.isProtectedDataAvailable, openingEpoch == epoch else { return }
            let engine: MobileEngine
            switch deployment {
            case .production: engine = try await MobileEngine.open(directory: files.workspace.path, staging: files.staging.path, platform: security)
            case .staging(let configuration): engine = try await MobileEngine.openStaging(directory: files.workspace.path, staging: files.staging.path, platform: security, deployment: configuration)
            }
            guard UIApplication.shared.isProtectedDataAvailable, openingEpoch == epoch else { try? await engine.shutdown(); return }
            self.files = files; self.security = security; self.engine = engine
            let localDeviceName = Self.boundedUTF8(UIDevice.current.name, maxBytes: 80)
            try? await engine.setLocalDeviceHint(label: localDeviceName.isEmpty ? nil : localDeviceName, platform: "iOS")
            try adopt(try await engine.sessionState())
            uncoverIfActive()
            await openPendingPushRoute()
            await unlockAutomaticallyIfNeeded()
        } catch {
            if openingEpoch == epoch {
                if let failure = error as? KeychainMigration.Failure { keychainPreparationFailure = failure }
                else { report(error) }
                if session == nil { uncoverIfActive() }
            }
        }
    }

    func profileDidChange() { people.invalidate(); profileRevision &+= 1 }

    func rememberIdentity(name: String?, avatar: Data?) {
        guard unlocked, let account = session?.account else { return }
        let identity = LocalAccountIdentity(name: name, avatar: avatar)
        let previous = accountIdentities[account]
        guard previous != identity else { return }
        let avatarChanged = previous?.avatar != avatar
        accountIdentities[account] = identity
        persistPreferencesQuietly(syncAvatars: avatarChanged)
    }

    func rememberAccountNames(_ names: [String: String?], epoch: UInt64) {
        guard unlocked, epoch == self.epoch else { return }
        var changed = false
        for (account, name) in names {
            // The current account's own profile can be newer than its public
            // directory publication, just as in the desktop switcher.
            if account == session?.account, accountIdentities[account]?.name != nil { continue }
            let trimmed = name?.trimmingCharacters(in: .whitespacesAndNewlines)
            let identity = LocalAccountIdentity(name: trimmed?.isEmpty == false ? trimmed : nil,
                                                avatar: accountIdentities[account]?.avatar)
            if accountIdentities[account] != identity { accountIdentities[account] = identity; changed = true }
        }
        if changed { persistPreferencesQuietly() }
    }

    func deviceLabel(_ device: String) -> String? {
        guard let account = session?.account else { return nil }
        return deviceLabels[account + "/" + device]
    }

    static func boundedUTF8(_ text: String, maxBytes: Int) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespacesAndNewlines)
        guard trimmed.utf8.count > maxBytes else { return trimmed }
        var out = ""
        var bytes = 0
        for ch in trimmed {
            let len = String(ch).utf8.count
            if bytes + len > maxBytes { break }
            out.append(ch)
            bytes += len
        }
        return out
    }

    func setDeviceLabel(_ device: String, label: String) {
        guard unlocked, let account = session?.account else { return }
        let value = Self.boundedUTF8(label, maxBytes: 80)
        deviceLabels[account + "/" + device] = value.isEmpty ? nil : value
        persistSettings()
    }

    func saveDeviceLabel(_ device: String, label: String) async -> Bool {
        guard unlocked, let account = session?.account, let engine else { return false }
        let value = Self.boundedUTF8(label, maxBytes: 80)
        let currentEpoch = epoch
        do {
            _ = try await engine.setDeviceLabel(device: device, label: value.isEmpty ? nil : value)
            guard currentEpoch == self.epoch else { return false }
            deviceLabels[account + "/" + device] = value.isEmpty ? nil : value
            persistSettings()
            _ = try? await engine.retrySyncEarly(network: false)
            if currentEpoch == self.epoch { contentRevision &+= 1 }
            return true
        } catch {
            if currentEpoch == self.epoch { report(error) }
            return false
        }
    }

    func formDraft<T: Decodable>(_ key: String, as: T.Type) -> T? {
        settingsDrafts[key].flatMap { try? JSONDecoder().decode(T.self, from: $0) }
    }

    func takeFormDraft<T: Decodable>(_ key: String, as: T.Type) -> T? {
        defer { settingsDrafts.removeValue(forKey: key) }
        return formDraft(key, as: T.self)
    }

    func keepFormDraft<T: Encodable>(_ key: String, value: T, generation: UInt64) {
        guard unlocked, generation == viewGeneration else { return }
        settingsDrafts[key] = try? JSONEncoder().encode(value)
    }



    func activity() { lastActivity = .now }

    /// A device transfer moved bytes, which keeps the app from locking for idleness.
    func transferMoved() { lastActivity = .now }

    func beginBusyOperation(_ kind: SessionOperation = .other) -> UUID {
        let token = UUID(); busyOperation = (token, kind)
        return token
    }

    @discardableResult
    func finishBusyOperation(_ token: UUID) -> Bool {
        guard busyOperation?.id == token else { return false }
        busyOperation = nil
        return true
    }

    func adopt(_ state: SessionSnapshot?) throws {
        guard let state else { session = nil; return }
        guard state.sequence >= lastSessionSequence, let engine else { return }
        let handle = try engine.scoped(generation: state.generation)
        if recoveryWarning?.account != state.account {
            recoveryWarning = nil; recoveryRefreshFailed = false
        }
        if routeAccount != state.account { route = WorkspaceRoute(); routeAccount = state.account; announcedShares.removeAll() }
        if (session?.state == "unlocked" && state.state != "unlocked") ||
            (session?.account != nil && session?.account != state.account) ||
            (session?.deviceId != nil && session?.deviceId != state.deviceId) {
            fileTransfers.stop()
            stopAutomaticSync(.sessionChanged); contentSync = nil
            passkeySessionLimitCredential = nil
            epoch &+= 1; viewGeneration &+= 1
            resetWorkspaceContent()
        }
        if session?.state != "unlocked" && state.state == "unlocked" { unlockRetryDue = true }
        if let previous = session, previous.account != nil,
           previous.account != state.account || previous.deviceId != state.deviceId { invalidateSystemExports() }
        if let account = state.account, [ExportPurpose.credentials, .files].contains(where: { purpose in
            guard let header = try? SystemExports(purpose).header(checkExpiry: false) else { return false }
            return header.accountHash != IncomingShares.accountHash(account)
        }) { invalidateSystemExports() }
        self.engine = handle; session = state; lastSessionSequence = state.sequence
        if localAccount { if selectedTab == .messages { selectedTab = .vault }; filesScope = .local }
        uncoverIfActive()
    }

    func uncoverIfActive() {
        guard isForeground, UIApplication.shared.applicationState == .active else { return }
        lifecycle = .active; privacyShield.hide()
    }

    /// On for every account until the person turns it off in settings,
    /// which this device keeps for that account.
    func setAutomaticSync(_ enabled: Bool) {
        guard let account = session?.account else { return }
        if enabled { manualSyncAccounts.remove(account) } else { manualSyncAccounts.insert(account); stopAutomaticSync(.disabled) }
        persistSettings()
    }

    func setNearbyDiscovery(_ enabled: Bool) {
        guard let account = session?.account else { return }
        if enabled { nearbyDiscoveryAccounts.insert(account) } else { nearbyDiscoveryAccounts.remove(account) }
        persistSettings()
    }

    /// "Not now" on the security-alert prompt; binding another login offers it again.
    func setNotificationSetupDismissed(_ dismissed: Bool, account: String) {
        guard notificationSetupDismissed.contains(account) != dismissed else { return }
        if dismissed { notificationSetupDismissed.insert(account) } else { notificationSetupDismissed.remove(account) }
        persistSettings()
    }

    private func makePreferences() -> LocalPreferences {
        LocalPreferences(immediateBackgroundLock: immediateBackgroundLock, manualSyncAccounts: manualSyncAccounts,
                         syncIntroduced: syncIntroduced, notificationSetupDismissed: notificationSetupDismissed,
                         accountIdentities: accountIdentities, deviceLabels: deviceLabels,
                         lastTab: selectedTab.rawValue, backupHintDismissed: backupHintDismissed,
                         nearbyDiscoveryAccounts: nearbyDiscoveryAccounts,
                         cachedAppUpdate: appUpdates.cachedCheck,
                         dismissedUpdateVersion: appUpdates.dismissedVersion)
    }

    func writePreferences(at root: URL, syncAvatars: Bool = false) throws {
        try makePreferences().write(at: root, syncAvatars: syncAvatars)
    }

    private func persistSettings() {
        guard let files else { return }
        makePreferences().writeInBackground(at: files.root) { [weak self] error in
            self?.report(error)
        }
    }

    func persistPreferencesQuietly(syncAvatars: Bool = false) {
        guard let files else { return }
        makePreferences().writeInBackground(at: files.root, syncAvatars: syncAvatars)
    }

    func checkAppUpdateIfDue() {
        #if DEBUG
        return
        #else
        guard environment == "production", let engine else { return }
        appUpdates.checkAutomaticallyIfDue(persist: { [weak self] in self?.persistPreferencesQuietly() }) { version in
            try await engine.checkAppUpdate(platform: "ios", currentVersion: version, currentBuild: nil)
        }
        #endif
    }

    func checkAppUpdateManually() {
        guard let engine else {
            appUpdates.checkManually(persist: {}) { _ in throw MobileError.Failure(code: "UNAVAILABLE") }
            return
        }
        appUpdates.checkManually(persist: { [weak self] in self?.persistPreferencesQuietly() }) { version in
            try await engine.checkAppUpdate(platform: "ios", currentVersion: version, currentBuild: nil)
        }
    }

    func dismissAppUpdatePrompt() {
        appUpdates.dismissPrompt { persistPreferencesQuietly() }
    }

    func acknowledgeAppUpdateOpen() {
        appUpdates.acknowledgeOpenStore()
    }







    /// The counts and state a pass moved, without reloading any view.
    func readSession() async {
        let current = epoch
        do {
            let state = try await engine?.sessionState()
            guard current == epoch else { return }; try adopt(state)
        } catch { reportBackground(error) }
    }

    @discardableResult
    func updateSession() async -> Bool {
        guard let engine else { return uiTesting }
        let current = epoch
        do {
            let state = try await engine.sessionState()
            guard current == epoch else { return false }; try adopt(state)
            if unlocked {
                refreshAutoFill()
                await refresh()
            }
            return true
        } catch { report(error); return false }
    }

    func idleTick() async {
        if unlocked && !concealed && lastActivity.duration(to: .now) >= .seconds(15 * 60) { await lock() }
    }

    func inactive() { lifecycleGeneration &+= 1; lifecycle = .inactive; if unlocked { privacyShield.show() } }

    func background() {
        let vaultDrafts = vaultEditing.pendingInputs
        vaultEditing.prepareLockFixture(self)
        let mailDraft = mailEditor.pending
        let feedbackDraft = feedback.pendingInput
        let messageDrafts = pendingMessageDrafts
        let account = session?.account
        let finishing = unlocked && !immediateBackgroundLock
        let pendingCursors = Array(pendingCursorChannels)
        for task in cursorReports.values { task.cancel() }
        cursorReports.removeAll()
        pendingCursorChannels.removeAll()
        stopAutomaticSync(.background)
        automaticUnlock.rearm()
        lifecycleGeneration &+= 1
        lifecycle = .background
        recoveryOperation?.cancel()
        epoch &+= 1
        fileTransfers.stop()
        transfer.cancel()
        deviceTransfer.background()
        nearbyShare.background()
        backgroundAt = .now
        if finishing, let engine {
            finishInBackground(engine, vaultDrafts: vaultDrafts, pendingCursors: pendingCursors, mailDraft: mailDraft)
        } else if !immediateBackgroundLock {
            if let engine, !localAccount, !uiTesting {
                closing = startClosingTask(name: "dMsg background notices", onExpire: { engine.suspend() }) { [weak self] in
                    if let self { await self.notifications.deliverInBackground(self, engine: engine) }
                    if self?.lifecycle == .background { engine.suspend() }
                }
            } else {
                engine?.suspend()
            }
        }
        if immediateBackgroundLock {
            let engine = engine
            let notify = !localAccount && !uiTesting
            // The native lock takes ownership of the final email input before scene teardown.
            let checkpoint: DraftLock?
            if let mailDraft, let account, let device = session?.deviceId {
                checkpoint = engine?.beginDraftLock(account: account, device: device, drafts: messageDrafts, letters: [],
                                                    feedback: feedbackDraft, vault: vaultDrafts, email: mailDraft)
            } else { checkpoint = nil }
            clearContent(clearClipboard: false)
            if let checkpoint {
                closing = startClosingTask(name: "dMsg immediate lock") { [weak self] in
                    do { try await checkpoint.finish() } catch { self?.reportBackground(error) }
                    if notify, let self, let engine { await self.notifications.deliverInBackground(self, engine: engine) }
                }
            } else if let account, mailDraft != nil || !messageDrafts.isEmpty || feedbackDraft != nil || !vaultDrafts.isEmpty {
                closing = startClosingTask(name: "dMsg lock with drafts", onExpire: { engine?.lockNow() }) { [weak self] in
                    do { _ = try await engine?.lockWithDrafts(account: account, drafts: messageDrafts, letters: [], feedback: feedbackDraft, vault: vaultDrafts, email: mailDraft) }
                    catch { engine?.lockNow() }
                    if notify, let self, let engine { await self.notifications.deliverInBackground(self, engine: engine) }
                }
            } else {
                engine?.lockNow()
                if notify, let engine {
                    closing = startClosingTask(name: "dMsg background notices") { [weak self] in
                        if let self { await self.notifications.deliverInBackground(self, engine: engine) }
                    }
                }
            }
        }
    }

    /// What the person just did leaves before the app stops: sends an
    /// interruption left open, then already signed versions. The screen is covered.
    private func finishInBackground(_ engine: MobileEngine, vaultDrafts: [VaultDraftInput], pendingCursors: [String], mailDraft: EmailEditorCheckpoint?) {
        endBackgroundFinish()
        let operation = OperationToken(), syncing = automaticSyncEnabled
        let task = BackgroundTaskBox("dMsg finish") { [weak self] in
            operation.cancel(); engine.suspend(); self?.endBackgroundFinish()
        }
        guard task.running else { engine.suspend(); return }
        let timeout = Task { [weak self] in
            try? await Task.sleep(for: .seconds(20))
            guard !Task.isCancelled, let self, self.backgroundFinish?.task === task else { return }
            self.endBackgroundFinish(); engine.suspend()
        }
        backgroundFinish = (operation, task, timeout)
        Task { [weak self] in
            if let mailDraft {
                do { _ = try await engine.saveEmailEditorCheckpoint(checkpoint: mailDraft) } catch { self?.reportBackground(error) }
            }
            do { for draft in vaultDrafts { _ = try await engine.checkpointVaultDraft(draft: draft) } }
            catch { self?.reportBackground(error) }
            if let self { await self.notifications.deliverInBackground(self, engine: engine) }
            if syncing {
                _ = try? await engine.recoverMessages(operation: operation)
                _ = try? await engine.flushContent(operation: operation)
            }
            // What the person marked or sent in Mail; nothing else while leaving.
            _ = try? await engine.emailsRun(automatic: false)
            // The read position goes last; the next read reports it if time runs out.
            for channel in pendingCursors {
                _ = try? await engine.reportChannelCursor(channel: channel, operation: operation)
            }
            guard let self, self.backgroundFinish?.task === task else { return }
            self.endBackgroundFinish(); engine.suspend()
        }
    }

    private func endBackgroundFinish() {
        guard let finish = backgroundFinish else { return }
        backgroundFinish = nil
        finish.timeout.cancel()
        finish.operation.cancel()
        finish.task.end()
    }

    private func startClosingTask(name: String, onExpire: (@MainActor @Sendable () -> Void)? = nil, _ work: @escaping @MainActor () async -> Void) -> Task<Void, Never> {
        let task = BackgroundTaskBox(name, onExpire: onExpire)
        return Task { @MainActor in
            await work()
            task.end()
        }
    }

    private func resetWorkspaceContent() {
        for task in hintFollowups.values { task.cancel() }
        hintFollowups.removeAll()
        drafts.reset(); dirtyDrafts = [:]
        vault = []; vaultSearchMeta = [:]; blockedAccounts = []; vaultCounts = VaultCounts(); vaultLoaded = false; vaultFailed = false; vaultHasMore = false
        vaultQuery = ""; vaultCountsQuery = ""; vaultFilter = "all"; vaultTag = ""; vaultRequest = nil; loadingVault = false
        activeChannel = nil; channels = []; emailCounts = nil
        library = .empty; filesListings = [:]; filesSearch = ""; filesFavoritesOnly = false; filesTag = ""; fileTags = []; fileSearchMeta = [:]; folderSearchMeta = [:]
        approvals = []; search = ""
        clearCloudBackups()
    }

    func foreground() async {
        guard UIApplication.shared.applicationState == .active else { return }
        // System authentication only makes the scene inactive. No core work was
        // suspended, and a synchronous scoped-handle check must not queue behind
        // the approval's account update/root distribution network requests.
        let reuse = ForegroundResumePolicy.canReuseSession(from: lifecycle,
            backgrounded: backgroundAt != nil, protectedDataAvailable: UIApplication.shared.isProtectedDataAvailable) {
            guard let session else { return false }
            if let engine { return (try? engine.scoped(generation: session.generation)) != nil }
            #if DEBUG
            return uiTesting
            #else
            return false
            #endif
        }
        endBackgroundFinish()
        lifecycle = .resuming
        lifecycleGeneration &+= 1
        let activation = lifecycleGeneration
        if reuse { uncoverIfActive(); await openPendingPushRoute(); return }
        #if DEBUG
        // Model the serialized session read waiting behind a long approval.
        if uiTesting, fixtureApprovalInFlight, backgroundAt == nil {
            try? await Task.sleep(for: .seconds(12))
        }
        #endif
        let away = backgroundAt.map { $0.duration(to: .now) }
        backgroundAt = nil
        if let pendingClose = closing {
            await pendingClose.value
            if closing == pendingClose { closing = nil }
        }
        guard activation == lifecycleGeneration, UIApplication.shared.applicationState == .active else { return }
        if let away, away >= .seconds(immediateBackgroundLock ? 0 : 180) { await lock(clearClipboard: false) }
        guard activation == lifecycleGeneration, UIApplication.shared.applicationState == .active else { return }
        if engine == nil { await start() }
        else if let engine {
            while activation == lifecycleGeneration && UIApplication.shared.applicationState == .active && !Task.isCancelled {
                do {
                    let token = engine.controlGeneration()
                    let state = try await engine.resume(expectedGeneration: token)
                    guard activation == lifecycleGeneration, UIApplication.shared.applicationState == .active else { return }
                    try adopt(state)
                    break
                } catch {
                    guard activation == lifecycleGeneration, UIApplication.shared.applicationState == .active else { return }
                    if let failure = error as? MobileError, case .Failure(let code) = failure, code == "LOCKED" {
                        // Identity cancellation can briefly hold the transition
                        // gate. Retry metadata only, without revealing old UI.
                        do { try await Task.sleep(for: .milliseconds(100)) } catch { return }
                        continue
                    }
                    report(error); return
                }
            }
        }
        guard activation == lifecycleGeneration, UIApplication.shared.applicationState == .active, !Task.isCancelled else { return }
        uncoverIfActive()
        await openPendingPushRoute()
        if unlocked {
            await updateSyncStatus()
            await networkReturned()
            await feedback.flush(self)
            let pending = pendingMessageDrafts
            let current = epoch
            do {
                try await engine?.saveMessageDrafts(drafts: pending)
                guard current == epoch else { return }
                for draft in pending { draftSaved(channel: draft.channel, text: draft.text) }
            } catch { report(error) }
            await refresh()
            requestEmailSync()
            await deviceTransfer.foreground(self)
        } else {
            await unlockAutomaticallyIfNeeded()
        }
    }

    func protectedDataUnavailable() {
        let checkpoint: DraftLock?
        if let mail = mailEditor.pending, let account = session?.account, let device = session?.deviceId {
            checkpoint = engine?.beginDraftLock(account: account, device: device, drafts: pendingMessageDrafts,
                letters: [], feedback: feedback.pendingInput, vault: vaultEditing.pendingInputs, email: mail)
        } else { checkpoint = nil }
        endBackgroundFinish()
        stopAutomaticSync(.locked); contentSync = nil
        automaticUnlock.rearm()
        (try? SystemExports(.files))?.lockFiles()
        lifecycleGeneration &+= 1
        lifecycle = .protectedDataUnavailable
        appUpdates.cancel()
        fileTransfers.stop()
        transfer.cancel()
        deviceTransfer.reset()
        nearbyShare.reset()
        recoveryOperation?.cancel(); recoveryRequest = nil; checkingRecovery = false
        recoveryWarning = nil; recoveryRefreshFailed = false
        authenticationGeneration &+= 1; webLogin.cancel(); passkeyLogin.cancel(); passkeySessionLimitCredential = nil
        busyOperation = nil
        privacyShield.show()
        epoch &+= 1; viewGeneration &+= 1
        resetWorkspaceContent()
        session = nil
        if let engine {
            if let checkpoint {
                closing = startClosingTask(name: "dMsg protected-data shutdown", onExpire: { engine.suspend(); engine.lockNow() }) { [weak self] in
                    do { try await checkpoint.finish() } catch { self?.reportBackground(error) }
                    _ = try? await engine.shutdown()
                }
            } else {
                engine.suspend(); engine.lockNow()
                closing = startClosingTask(name: "dMsg protected-data shutdown") {
                    _ = try? await engine.shutdown()
                }
            }
        }
        engine = nil; security?.cancelPresence()
    }

    func lock(clearClipboard: Bool = true) async {
        if clearClipboard { automaticUnlock.suppress() }
        if clearClipboard { lifecycleGeneration &+= 1 }
        let account = session?.account, engine = engine
        let drafts = pendingMessageDrafts
        let mailDraft = mailEditor.pending
        let feedbackDraft = feedback.pendingInput
        let vaultDrafts = vaultEditing.pendingInputs
        vaultEditing.prepareLockFixture(self)
        let flush = unlocked && account != nil && (mailDraft != nil || !drafts.isEmpty || feedbackDraft != nil || !vaultDrafts.isEmpty)
        clearContent(clearClipboard: clearClipboard)
        deviceTransfer.reset()
        nearbyShare.reset()
        let work = beginBusyOperation(); defer { finishBusyOperation(work) }
        do {
            if flush, let account { try adopt(try await engine?.lockWithDrafts(account: account, drafts: drafts, letters: [], feedback: feedbackDraft, vault: vaultDrafts, email: mailDraft)) }
            else { try adopt(try await engine?.lock()) }
        } catch {
            _ = try? await engine?.lock()
            await updateSession(); report(error)
        }
    }

    func clearContent(clearClipboard: Bool) {
        if clearClipboard { signingIntoAnotherAccount = false }
        stopAutomaticSync(.locked); contentSync = nil
        notifications.clearVisibility()
        (try? SystemExports(.files))?.lockFiles()
        fileTransfers.stop()
        transfer.cancel()
        recoveryOperation?.cancel()
        epoch &+= 1
        viewGeneration &+= 1
        for task in cursorReports.values { task.cancel() }
        cursorReports.removeAll()
        pendingCursorChannels.removeAll()
        resetWorkspaceContent()
        notice = nil; error = nil; passkeySessionLimitCredential = nil
        busyOperation = nil
        if clearClipboard { clipboard.clearOwned() }
        if clearClipboard { authenticationGeneration &+= 1; webLogin.cancel(); passkeyLogin.cancel(); engine?.cancelLogin() }
        security?.cancelPresence()
        // Remove the unlocked UI before awaiting the Rust barrier.
        session = nil
    }



    /// For the large lists: their JSON is parsed away from the main thread.
    func decodeInBackground<T: Decodable & Sendable>(_ snapshot: ObjectSnapshot) async throws -> T {
        guard !Task.isCancelled, snapshot.generation == session?.generation else { throw CancellationError() }
        let value = try await CoreJSON.decodeInBackground(T.self, from: snapshot.json)
        guard !Task.isCancelled, snapshot.generation == session?.generation else { throw CancellationError() }
        return value
    }

    func decode<T: Decodable>(_ snapshot: ObjectSnapshot) throws -> T {
        guard !Task.isCancelled, snapshot.generation == session?.generation else { throw CancellationError() }
        return try CoreJSON.decode(T.self, from: snapshot.json)
    }

    /// Work the person did not ask for keeps its failure in the view it belongs
    /// to. Only losing this device's approval still has to reach them.
    func reportBackground(_ error: Error) {
        if let failure = error as? MobileError, case .Failure(let code) = failure, code == "DEVICE_NOT_APPROVED" { report(error) }
    }

    func report(_ error: Error) {
        if error is CancellationError || Task.isCancelled { return }
        if let error = error as? CocoaError, error.code == .userCancelled { return }
        if case MobileError.Failure(let code) = error {
            if code == "CANCELLED" || code == "LOCKED" { return }
            if code == "DEVICE_NOT_APPROVED" {
                // A peer can also be unapproved. Adopt the native session to
                // detect when the core actually replaced this workspace.
                Task { await readSession() }
            }
        }
        self.error = CoreErrorMessage.message(error, context: .session)
    }
}

/// Visibility is independent of login validity and the content lock. Resuming
/// keeps the privacy cover until the core has adopted or synchronously validated the current session.
enum SessionLifecycle { case inactive, background, resuming, active, protectedDataUnavailable }

enum SessionOperation { case other, unlocking, initializingAccount, synchronizing }

/// A transient system prompt does not suspend the core. Backgrounding, protected
/// data loss and an invalidated handle still require the full resume barrier.
enum ForegroundResumePolicy {
    static func canReuseSession(from lifecycle: SessionLifecycle, backgrounded: Bool,
                               protectedDataAvailable: Bool, validate: () -> Bool) -> Bool {
        guard lifecycle == .inactive, !backgrounded, protectedDataAvailable else { return false }
        return validate()
    }
}

enum AppTab: String, CaseIterable, Identifiable {
    case vault, messages, files, account
    var id: Self { self }
    var title: LocalizedStringKey {
        switch self { case .vault: "Vault"; case .messages: "Messages"; case .files: "Files"; case .account: "Account" }
    }
    var icon: AppGlyph {
        switch self { case .vault: .vault; case .messages: .channels; case .files: .folder; case .account: .account }
    }
}

enum MessagesMode: Hashable { case conversations, email }

/// See `SessionModel.route`.
struct WorkspaceRoute: Equatable {
    var emailFolder: EmailFolderKind = .inbox
    var emailCategory: EmailCategoryKind? = nil
    var vaultItem: String?
    var messagesMode = MessagesMode.conversations {
        didSet {
            if messagesMode != oldValue { message = nil; letterDraft = nil }
        }
    }
    var message: String?
    var letterDraft: String?
    var showingContacts = false
    var contact: String?
    var filesPath: [FilesRoute] = []
    var file: String?
}

enum FilesRoute: Hashable {
    case folder(String), file(String), transfers, unbacked
}

/// One automatic attempt per real visit. Authentication dialogs make the app
/// inactive, so only backgrounding (or protected-data loss) rearms the request.
struct AutomaticUnlockPolicy {
    private var pending = true

    mutating func rearm() { pending = true }

    mutating func suppress() { pending = false }

    mutating func consume(locked: Bool, fastUnlock: Bool, busy: Bool) -> Bool {
        guard pending, locked, fastUnlock, !busy else { return false }
        pending = false
        return true
    }
}

/// Per-channel observable draft slots so typing in one conversation only
/// notifies that channel's composer and row instead of every ChannelRow.
@MainActor
final class ChannelDraftStore {
    @MainActor @Observable
    final class Slot {
        var text: String?
        init(_ text: String? = nil) { self.text = text }
    }

    private var slots: [String: Slot] = [:]

    var isEmpty: Bool {
        !slots.values.contains { $0.text != nil }
    }

    subscript(channel: String) -> String? {
        get {
            if let slot = slots[channel] { return slot.text }
            let slot = Slot()
            slots[channel] = slot
            return slot.text
        }
        set {
            if let slot = slots[channel] {
                if slot.text != newValue { slot.text = newValue }
            } else if newValue != nil {
                slots[channel] = Slot(newValue)
            }
        }
    }

    func reset() {
        for slot in slots.values where slot.text != nil { slot.text = nil }
        slots.removeAll()
    }
}

/// Time to finish while leaving the foreground. It ends once, whichever comes first: the
/// work or UIKit's expiry, whose handler must end it before returning.
@MainActor
final class BackgroundTaskBox {
    private var id = UIBackgroundTaskIdentifier.invalid
    var running: Bool { id != .invalid }

    init(_ name: String, onExpire: (@MainActor @Sendable () -> Void)? = nil) {
        id = UIApplication.shared.beginBackgroundTask(withName: name) {
            onExpire?()
            self.end()
        }
    }

    func end() {
        guard running else { return }
        UIApplication.shared.endBackgroundTask(id)
        id = .invalid
    }
}
