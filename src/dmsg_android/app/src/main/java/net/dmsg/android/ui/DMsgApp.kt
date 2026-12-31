package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.platform.str
import net.dmsg.android.platform.localizedNumber
import androidx.activity.compose.BackHandler
import androidx.activity.compose.PredictiveBackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.*
import androidx.compose.animation.core.SeekableTransitionState
import androidx.compose.animation.core.rememberTransition
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.platform.LocalFocusManager
import androidx.compose.ui.platform.LocalSoftwareKeyboardController
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.core.*
import java.io.File
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.flow.distinctUntilChanged
import kotlinx.coroutines.flow.map
import kotlinx.coroutines.launch

@OptIn(ExperimentalMaterial3Api::class)
@Composable fun DMsgApp(client: ClientController, browser: (String) -> Unit, openLogin: (String) -> Unit, share: (File, String) -> Unit) {
    val liveState = client.state.collectAsStateWithLifecycle()
    val state by remember(liveState) { derivedStateOf { liveState.value.copy(operations = emptySet()) } }
    val joiningAccount by client.joiningAccount.collectAsStateWithLifecycle()
    val local = state.session?.accountKind == "local"
    val destinations = remember(local) { if (local) workspaceDestinations.filter { it.id != "messages" } else workspaceDestinations }
    LaunchedEffect(state.starting, state.unlocked, state.concealed, state.epoch, state.session?.account) { client.routePendingChannel(); client.routePendingConnect(); client.routePendingWorkspace(); client.routePendingNotice() }
    LaunchedEffect(state.unlocked, state.concealed, state.epoch) { if (state.unlocked && !local && !state.concealed) while (true) { client.notifications.status(); kotlinx.coroutines.delay(30_000) } }
    LaunchedEffect(state.unlocked, state.concealed, local) {
        if (state.unlocked && !state.concealed && !local) client.appUpdates.checkAutomaticallyIfDue()
    }
    val navigation by client.navigation.state.collectAsStateWithLifecycle()
    val fold = rememberWorkspaceFold()
    val route = navigation.current.page
    LaunchedEffect(route) { if (route !in setOf("vault-backup", "approvals")) client.vaultBackup.clear() }
    LaunchedEffect(navigation.current, state.unlocked, state.concealed) {
        if (state.unlocked && !local && !state.concealed) client.notices.refresh()
    }
    val selected = navigation.current.id.orEmpty()
    val showEditor by client.vaultDrafts.presented.collectAsStateWithLifecycle()
    val previewFlags by remember(client) {
        client.fullscreenPreview.session.map { (it != null) to (it?.isImagePage == true) }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(false to false)
    val previewOpen = previewFlags.first
    val previewLightIcons = state.unlocked && !state.concealed && previewFlags.second
    var discardEditor by remember { mutableStateOf(false) }
    val snackbar = remember { SnackbarHostState() }
    fun go(next: String) { client.navigation.open(next); client.refresh(next) }
    val focus = LocalFocusManager.current
    val keyboard = LocalSoftwareKeyboardController.current
    fun select(id: String) {
        keyboard?.hide()
        focus.clearFocus()
        client.navigation.select(id)
    }
    fun closeEditor() { if (client.vaultDrafts.dirty) discardEditor = true else client.vaultDrafts.discard() }
    val passwordImport = rememberLauncherForActivityResult(ActivityResultContracts.OpenDocument(), client.vaultImport::result)
    LaunchedEffect(state.epoch) { discardEditor = false }
    LaunchedEffect(state.unlocked, state.concealed, state.session?.account) {
        if (state.unlocked && !state.concealed) client.vaultDrafts.load()
    }
    LaunchedEffect(state.unlocked) { if (state.unlocked) client.refresh(route) }
    DisposableEffect(navigation.current, state.epoch, state.unlocked, state.concealed) {
        onDispose { snackbar.currentSnackbarData?.dismiss() }
    }
    LaunchedEffect(state.error, state.notice, state.noticeText, state.noticeAction) {
        (state.error ?: state.notice)?.let { snackbar.showSnackbar(errorText(it)); client.clearNotice() }
            ?: state.noticeText?.let { text ->
                val action = state.noticeAction
                val outcome = snackbar.showSnackbar(
                    message = text,
                    actionLabel = action?.label,
                    duration = SnackbarDuration.Long,
                )
                client.clearNotice()
                if (outcome == SnackbarResult.ActionPerformed) action?.run?.invoke()
            }
    }
    BackHandler(enabled = showEditor) { closeEditor() }
    val screenChrome = remember { ScreenChrome() }
    val filePickers = rememberFilePickers(client)
    val mailPickers = rememberMailPickers(client)
    val noticePermission = rememberNoticePermission(client)
    CompositionLocalProvider(LocalFilePickers provides filePickers, LocalMailPickers provides mailPickers, LocalNoticePermission provides noticePermission) {
    DMsgTheme(state.dark, state.dynamicColor, lightSystemBarIcons = previewLightIcons) {
        Surface(Modifier.fillMaxSize().fileDropTarget(client, !state.concealed && (!state.unlocked || navigation.workspace == Workspace.FILES))) {
            when {
                state.starting -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Image(painterResource(R.drawable.dmsg_mark), null, Modifier.size(52.dp)) }
                joiningAccount || (state.unlocked && route == "account-invite") -> Box(Modifier.fillMaxSize()) {
                    if (joiningAccount) AccountJoinScreen(client, openLogin)
                    else Column(Modifier.fillMaxSize().systemBarsPadding()) {
                        // Keep the invitation mounted while Android shows the system credential prompt.
                        BackHandler { client.navigation.open("devices") }
                        if (!state.concealed) TopAppBar(
                            title = { Text(title("account-invite"), maxLines = 1, overflow = TextOverflow.Ellipsis) },
                            navigationIcon = {
                                IconButton(onClick = { client.navigation.open("devices") }) {
                                    Icon(Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_back_5db5cac))
                                }
                            },
                            colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                        )
                        Box(Modifier.weight(1f)) { AccountInviteHostScreen(client) }
                    }
                    if (!state.concealed) {
                        SnackbarHost(snackbar, Modifier.align(Alignment.BottomCenter).navigationBarsPadding().imePadding())
                    }
                }
                state.concealed -> Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { Image(painterResource(R.drawable.dmsg_mark), null, Modifier.size(52.dp)) }
                !state.unlocked -> WithClientState(client) { live -> EntryScreen(client, live, browser, openLogin, snackbar) }
                else -> BoxWithConstraints {
                    val density = LocalDensity.current
                    val separatedPanesFit = fold?.let { feature -> with(density) {
                        feature.vertical && feature.bounds.left.toDp() >= 320.dp && maxWidth - feature.bounds.right.toDp() >= 320.dp
                    } } ?: true
                    val wide = maxWidth >= 840.dp && density.fontScale < 1.6f && separatedPanesFit
                    val root = route in destinations.map { it.id }
                    val inConversation = route == "messages" && selected.isNotEmpty()
                    var threadSearch by remember(state.epoch, route, selected) { mutableStateOf(BrowseSearchMode.Browse) }
                    val scopeList = selected.isEmpty() && when (route) {
                        "email" -> navigation.stack.getOrNull(navigation.stack.lastIndex - 1)?.page == "messages"
                        "cloud-files" -> navigation.stack.getOrNull(navigation.stack.lastIndex - 1)?.page == "files"
                        else -> false
                    }
                    val showNavigationBar = !wide && (root || scopeList) && selected.isEmpty()
                    val browseRoutes = setOf("vault", "messages", "contacts", "email", "files", "file-trash", "cloud-files")
                    val backButton: @Composable () -> Unit = {
                        IconButton(onClick = client.navigation::back) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_back_5db5cac)) }
                    }
                    val activityButton: @Composable () -> Unit = {
                        if (!local) ActivityBellButton(client, state.session?.account, state.session?.approvalsWaiting, ::go)
                    }
                    // Every page brings its own bar, so a transition or a back gesture moves the title with the page.
                    val pageFrame: @Composable (PageKey, @Composable (Boolean) -> Unit) -> Unit = { key, content ->
                        val page = key.route
                        val id = page.id.orEmpty()
                        val current = key.workspace == navigation.workspace && key.depth == navigation.stack.size && page == navigation.current
                        val conversation = page.page == "messages" && id.isNotEmpty()
                        val browsing = !wide && id.isEmpty() && page.page in browseRoutes
                        val bar = !browsing && (wide || !conversation || !current || threadSearch == BrowseSearchMode.Browse)
                        val parent = navigation.stacks.getValue(key.workspace).getOrNull(key.depth - 2)?.page
                        val pageScopeList = id.isEmpty() && (page.page == "email" && parent == "messages" || page.page == "cloud-files" && parent == "files")
                        val back = if (key.depth > 1 && !pageScopeList) backButton else null
                        // The activity bell belongs to workspace roots and the scopes beside them.
                        val pageRoot = page.page in destinations.map { it.id }
                        val rootLike = pageRoot && (wide || id.isEmpty()) || pageScopeList
                        val pageBar = remember { PageBar() }
                        val compactBar = when (page.page) {
                            "email" -> wide || id.isNotEmpty()
                            "contacts" -> id.isNotEmpty()
                            else -> pageRoot && (wide || conversation || page.page == "files" && id.isNotEmpty())
                        }
                        val collapse = if (bar && !compactBar) TopAppBarDefaults.exitUntilCollapsedScrollBehavior(rememberTopAppBarState()) else null
                        val pageModifier = when {
                            !bar -> Modifier.statusBarsPadding()
                            collapse != null -> Modifier.nestedScroll(collapse.nestedScrollConnection)
                            else -> Modifier
                        }
                        BarredPage(Modifier.fillMaxSize().then(pageModifier), bar = {
                            if (bar) {
                                val title: @Composable () -> Unit = {
                                    if (pageBar.title == null && conversation && !wide) {
                                        ConversationPageBarTitle(client, id, pageBar.subtitle, pageBar.leading)
                                    } else {
                                        val label = pageBar.title ?: when {
                                            local && page.page == "account" -> str(R.string.offline_account)
                                            // A vault item names itself through ScreenBar.
                                            page.page == "vault" && id.isNotEmpty() && !wide -> ""
                                            pageScopeList -> str(destinations.first { it.id == key.workspace.route }.label)
                                            pageRoot -> str(destinations.first { it.id == page.page }.label)
                                            else -> title(page.page)
                                        }
                                        PageBarTitle(label, pageBar.subtitle, pageBar.leading)
                                    }
                                }
                                val navigationIcon: @Composable () -> Unit = { back?.invoke() }
                                val actions: @Composable RowScope.() -> Unit = {
                                    if (!local && page.page == "account") IconButton(onClick = { client.lock() }) { Icon(Icons.Outlined.Lock, str(R.string.text_lock_workspace_78665ed)) }
                                    pageBar.actions?.invoke(this)
                                    if (rootLike) activityButton()
                                }
                                val colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page,
                                    scrolledContainerColor = MaterialTheme.colorScheme.surfaceContainer)
                                // Readers and contact cards have their own content headings.
                                if (compactBar) TopAppBar(title, navigationIcon = navigationIcon, actions = actions, colors = colors)
                                else LargeTopAppBar(title, navigationIcon = navigationIcon, actions = actions, colors = colors, scrollBehavior = collapse)
                            }
                            if (conversation && current) {
                                val syncError by client.messages.channelSyncError.collectAsStateWithLifecycle()
                                val headerNotice = syncError?.takeIf { it.first == id }?.let { errorText(it.second) }
                                SnackbarHost(snackbar) { notice ->
                                    if (notice.visuals.message != headerNotice) Snackbar(notice)
                                }
                            }
                        }) {
                            CompositionLocalProvider(
                                LocalBrowseChrome provides BrowseChrome(if (bar) null else back, if (browsing) screenChrome.bars(page.page) else null,
                                    if (rootLike && !bar) activityButton else { {} }),
                                LocalPageBar provides pageBar,
                                LocalPageActive provides current,
                            ) { content(pageScopeList) }
                        }
                    }
                    FoldSafeWorkspace(fold, wide && (route in setOf("vault", "messages", "contacts", "email", "files") || navigation.workspace == Workspace.ACCOUNT)) {
                    Row(Modifier.fillMaxSize().testTag("workspace-content")) {
                        if (wide) WorkspaceNavRailWithBadges(client, destinations, navigation.workspace.route, ::go)
                        Scaffold(
                            modifier = Modifier.weight(1f).imePadding(),
                            containerColor = MaterialTheme.colorScheme.page,
                            contentWindowInsets = ScaffoldDefaults.contentWindowInsets.only(WindowInsetsSides.Horizontal + WindowInsetsSides.Bottom),
                            bottomBar = {
                                WorkspaceNavBarWithBadges(client, showNavigationBar, if (route in browseRoutes) screenChrome.bars(route) else null,
                                    destinations, navigation.workspace.route, ::go)
                            },
                            floatingActionButton = { screenChrome.fab?.invoke() },
                            snackbarHost = { if (!inConversation) SnackbarHost(snackbar) },
                        ) { padding ->
                            WorkspaceBody(padding) {
                                val pageContent: @Composable (Route, Boolean) -> Unit = { page, pageScopeList ->
                                    val route = page.page
                                    val selected = page.id.orEmpty()
                                    val inConversation = route == "messages" && selected.isNotEmpty()
                                    when (route) {
                                    "vault" -> {
                                        if (wide) WorkspacePanes(fold, list = { VaultScreen(client, ::select) }, detail = {
                                            if (selected.isNotEmpty()) DetailPane { SecretScreen(client, selected, browser = browser) { client.vaultDrafts.open(it) } } else EmptyState(str(R.string.text_choose_an_item_3782357), glyph = R.drawable.glyph_vault)
                                        }) else if (selected.isNotEmpty()) SecretScreen(client, selected, browser = browser) { client.vaultDrafts.open(it) }
                                        else VaultScreen(client, ::select)
                                    }
                                    "messages" -> {
                                        val list: @Composable () -> Unit = { WithScopedState(client) { live -> MessagesScreen(client, live, ::select, email = { client.navigation.messageScope("email") }) } }
                                        val detail: @Composable () -> Unit = {
                                            if (selected.isEmpty()) EmptyState(str(R.string.text_choose_a_conversation_f1e5111), glyph = R.drawable.glyph_channels)
                                            else WithScopedState(client, "message:") { live -> ConversationScreen(client, live, selected, page.sequence, threadSearch) { threadSearch = it } }
                                        }
                                        if (wide) WorkspacePanes(fold, list = list, detail = { if (selected.isEmpty()) detail() else DetailPane(detail) })
                                        else if (inConversation) detail() else list()
                                    }
                                    "email" -> {
                                        val list: @Composable () -> Unit = {
                                            WithScopedState(client, "email:") { live ->
                                                EmailScreen(
                                                    client = client,
                                                    state = live,
                                                    select = ::select,
                                                    openMessages = { client.navigation.messageScope("messages") },
                                                    folderHint = page.field,
                                                    selectedId = selected.takeIf { wide },
                                                    openSettings = { go("email-settings") },
                                                )
                                            }
                                        }
                                        val detail: @Composable () -> Unit = {
                                            if (selected.isEmpty()) EmptyState(str(R.string.email_select_prompt), icon = Icons.Outlined.MailOutline)
                                            else WithScopedState(client, "email:") { live -> EmailDetailScreen(client, live, selected, inPane = wide, folderHint = page.field) }
                                        }
                                        if (wide) WorkspacePanes(fold, list = list, detail = { if (selected.isEmpty()) detail() else DetailPane(detail) })
                                        else if (selected.isNotEmpty()) detail() else list()
                                    }
                                    "email-settings" -> WithScopedState(client, "email:", "account:mail-automation") { live ->
                                        EmailSettingsScreen(client, live, openCategories = { go("email-categories") })
                                    }
                                    "email-categories" -> WithScopedState(client, "email:") { live ->
                                        EmailCategoriesSettingsScreen(client, live)
                                    }
                                    "contacts" -> {
                                        if (selected.isEmpty()) WithScopedState(client, "contacts:") { live -> ContactsScreen(client, live, ::select, null) }
                                        else WithScopedState(client, "contacts:") { live -> ContactDetailScreen(client, live, selected) }
                                    }
                                    "email-draft" -> LegacyEmailDraftScreen(client, selected)
                                    "message-settings" -> MessageSettingsScreen(client)
                                    "inbox-settings" -> InboxSettingsScreen(client)
                                    "blocked-accounts" -> BlockedAccountsScreen(client, page.id)
                                    "reports" -> ReportsScreen(client, page.id)
                                    "report-compose" -> ReportComposeScreen(client, ReportTarget(page.field.orEmpty(), selected, page.channel.orEmpty(), page.sequence))
                                    "channel-settings" -> ChannelSettingsScreen(client, page.channel.orEmpty())
                                    "channel-setup" -> ChannelSetupScreen(client)
                                    "channel-invite" -> ChannelInviteScreen(client, page.channel.orEmpty())
                                    "channel-hidden" -> HiddenChannelsScreen(client)
                                    "message-reference" -> ReferencedMessageScreen(client, page.channel.orEmpty(), page.sequence ?: 0u)
                                    "files" -> if (wide) WorkspacePanes(fold, list = { WithScopedState(client, "files:") { live -> FilesScreen(client, live, page.copy(id = null, revision = null), ::select, share) } }, detail = {
                                        if (selected.isNotEmpty()) WithScopedState(client, "files:", "file:restore:", "file:open:", "file:backup:") { live -> FilesScreen(client, live, page, ::select, share) } else EmptyState(str(R.string.text_choose_a_file_2916860), glyph = R.drawable.glyph_file)
                                    }) else WithScopedState(client, "files:", "file:restore:", "file:open:", "file:backup:") { live -> FilesScreen(client, live, page, ::select, share) }
                                    "incoming-shares" -> IncomingSharesScreen(client, page.id)
                                    "workspace-entries" -> WorkspaceEntriesScreen()
                                    "system-autofill" -> SystemExportsScreen(client, net.dmsg.android.platform.ExportPurpose.credentials)
                                    "system-files" -> SystemExportsScreen(client, net.dmsg.android.platform.ExportPurpose.files)
                                    "file-trash" -> WithScopedState(client, "files:", "file:restore:", "file:open:", "file:backup:") { live -> FilesScreen(client, live, page, ::select, share, trash = true) }
                                    "approvals" -> WithScopedState(client, "approval:") { live -> ApprovalsScreen(client, live, selected, ::select) }
                                    "account" -> if (local) LocalSettings(client, ::go) else WithClientState(client) { live -> AccountScreen(client, live, ::go, openLogin) }
                                    "system-integrations" -> SystemIntegrationsScreen(client)
                                    "advanced" -> AdvancedAccountScreen(client)
                                    "about" -> AboutScreen(client, browser) { client.navigation.push(Route("privacy")) }
                                    "privacy" -> PrivacyScreen(browser)
                                    "profile" -> PublicProfileScreen(client)
                                    "browser-connections" -> BrowserConnectionsScreen(client, browser)
                                    "browser-request" -> {
                                        val link = ConnectLink(page.field.orEmpty(), page.channel, page.id)
                                        if (ConnectLink.parse(link.url()) == link) BrowserRequestScreen(client, link, browser) else EmptyState(str(R.string.text_invalid_request_link_0f99d32))
                                    }
                                    "device-transfer" -> DeviceTransferScreen(client, page.id, page.field?.let { it == "predecessor" })
                                    "nearby-receive" -> NearbyReceiveScreen(client)
                                    "nearby-send-files" -> NearbySendFilesScreen(client)
                                    "handovers" -> HandoversScreen(client, page.id)
                                    "handover-review" -> HandoverReviewScreen(client)
                                    "agents" -> AgentsScreen(client)
                                    "agent" -> AgentDetailScreen(client, selected)
                                    "agent-delegations" -> AgentDelegationsScreen(client)
                                    "agent-controller" -> AgentDelegationFormScreen(client, controller = true)
                                    "agent-grant" -> AgentDelegationFormScreen(client, controller = false)
                                    "wallets" -> WalletsScreen(client)
                                    "wallet" -> WalletScreen(client, selected)
                                    "wallet-transfer" -> WalletTransferScreen(client, selected)
                                    "wallet-proposal" -> WalletProposalScreen(client, selected, page.sequence ?: 0u)
                                    "wallet-controls" -> WalletControlsScreen(client, selected)
                                    "wallet-cosigners" -> WalletCosignersScreen(client)
                                    "wallet-keys" -> WalletDeviceKeysScreen(client, selected)
                                    "wallet-native-move" -> WalletNativeMoveScreen(client, selected, (page.sequence ?: 0u).toUInt())
                                    "membership" -> MembershipScreen(client, browser = browser)
                                    "membership-compare" -> MembershipScreen(client, comparison = true)
                                    "accounts" -> AccountsScreen(client)
                                    "display-cache" -> DisplayCacheScreen(client)
                                    "account-remove" -> RemoveLocalAccountScreen(client)
                                    "account-delete" -> AccountDeletionScreen(client)
                                    "security" -> WithClientState(client) { live -> SecurityScreen(client, live) }
                                    "devices" -> DevicesScreen(client)
                                    "recovery" -> RecoveryScreen(client, page.id)
                                    "recovery-policy" -> RecoveryPolicyScreen(client)
                                    "bindings" -> LoginIdentitiesScreen(client, openLogin)
                                    "hardware" -> HardwareScreen(client)
                                    "pair-approve" -> PairApprovalScreen(client)
                                    "key-enrollment" -> PairApprovalScreen(client, enrollmentOnly = true)
                                    "notifications" -> NotificationsScreen(client)
                                    "notification-timezone" -> NotificationTimezoneScreen(client)
                                    "reminders" -> RemindersScreen(client)
                                    "sync" -> SyncScreen(client)
                                    "feedback" -> FeedbackScreen(client)
                                    "file-transfers" -> TransferScreen(client)
                                    "cloud-files" -> CloudFilesScreen(client, selected, showScopes = pageScopeList)
                                    "file-unbacked" -> UnbackedFilesScreen(client)
                                    "file-backup" -> if (page.field == "batch") BatchBackupScreen(client)
                                        else FileBackupScreen(client, selected, page.revision, page.field == "revision")
                                    "file-requests" -> FileRequestsScreen(client, selected)
                                    "file-request-compose" -> FileRequestComposerScreen(client)
                                    "file-request-batch" -> FileRequestBatchScreen(client, selected)
                                    "file-links" -> FileLinksScreen(client, selected)
                                    "vault-links" -> FileLinksScreen(client, "", snapshots = true, vaultItem = page.id)
                                    "file-link-job" -> FileLinkJobScreen(client, selected)
                                    "file-link-compose" -> FileLinkComposerScreen(client, selected, page.revision, false)
                                    "backup-link-compose" -> FileLinkComposerScreen(client, selected, null, true)
                                    "vault-history" -> VaultHistoryScreen(client, selected)
                                    "vault-version" -> HistoricalSecretScreen(client, selected, page.revision.orEmpty(), browser = browser)
                                    "vault-compare" -> VaultComparisonScreen(client, selected, page.revision.orEmpty())
                                    "conflicts" -> VaultConflictsScreen(client, selected, ::select)
                                    "secret-attachments" -> SecretAttachmentsScreen(client, selected)
                                    "secret-reference" -> SecretReferenceScreen(client, selected, page.field.orEmpty())
                                    "secret-health" -> SecretHealthScreen(client)
                                    "secret-rotation" -> SecretRotationScreen(client, selected)
                                    "secret-activity" -> SecretActivityScreen(client)
                                    "secret-compose" -> SecretSnapshotComposer(client, selected, page.channel)
                                    "secret-shares" -> SecretSharesScreen(client)
                                    "secret-share" -> SecretShareScreen(client, selected)
                                    "secret-import" -> SecretPackageScreen(client, page.channel, page.sequence, page.field)
                                    "secret-picker" -> SecretSnapshotPicker(client, page.channel.orEmpty())
                                    "vault-import" -> VaultImportScreen(client) {
                                        client.launchExternal("FILE_UNAVAILABLE", onFailure = { client.vaultImport.result(null) }) {
                                            passwordImport.launch(arrayOf("*/*"))
                                        }
                                    }
                                    "local-import" -> LocalImportScreen(client)
                                    "vault-backup" -> VaultBackupScreen(client)
                                    else -> EmptyState(str(R.string.text_choose_a_destination_f70f6ae), glyph = R.drawable.glyph_account)
                                } }
                                val framedPage: @Composable (PageKey) -> Unit = { key -> pageFrame(key) { pageScopeList -> pageContent(key.route, pageScopeList) } }
                                Box(Modifier.weight(1f).fillMaxWidth()) {
                                    CompositionLocalProvider(LocalScreenChrome provides screenChrome) {
                                        if (!local && wide && navigation.workspace == Workspace.ACCOUNT) WorkspacePanes(fold,
                                            list = { pageFrame(PageKey(Workspace.ACCOUNT, 1, Route("account"))) { WithClientState(client) { live -> AccountScreen(client, live, ::go, openLogin) } } },
                                            detail = {
                                                AnimatedPage(navigation, !showEditor && !previewOpen, client.navigation::back, itemPages = false) { key ->
                                                    if (key.route.page == "account") Box(Modifier.statusBarsPadding()) { EmptyState(str(R.string.text_choose_a_destination_f70f6ae), glyph = R.drawable.glyph_account) }
                                                    else framedPage(key)
                                                }
                                            })
                                        else AnimatedPage(navigation, !showEditor && !previewOpen, client.navigation::back, itemPages = !wide, content = framedPage)
                                    }
                                    // Work in progress shows over the page instead of reserving a strip on every page.
                                    // The page sits in a Column further out, so name the scope-free overload.
                                    androidx.compose.animation.AnimatedVisibility(state.busy, Modifier.align(Alignment.TopCenter).statusBarsPadding().fillMaxWidth(),
                                        enter = fadeIn(Motion.effects()), exit = fadeOut(Motion.effectsFast())) { LinearProgressIndicator(Modifier.fillMaxWidth()) }
                                }
                            }
                        }
                    }
                    }
                }
            }
            NoticeBanner(client)
            NoticeDestinationDialog(client)
            QrScannerHost(client, state.concealed)
            if (previewOpen && state.unlocked && !state.concealed) {
                FullscreenPreviewHost(client, browser, share, snackbar)
            }
            if (showEditor && state.unlocked && !state.concealed) VaultEditor(client, close = ::closeEditor)
            if (discardEditor && state.unlocked && !state.concealed) ConfirmDialog(
                title = str(R.string.text_keep_your_changes_01fdac5),
                confirmLabel = str(R.string.text_keep_draft_89639c8),
                dismissLabel = str(R.string.text_discard_changes_9c7370b),
                onDismiss = { discardEditor = false },
                onDismissAction = { client.vaultDrafts.discard(); discardEditor = false },
                onConfirm = { discardEditor = false; client.vaultDrafts.keep() },
            )
            if (state.unlocked && !state.concealed) MailComposeHost(client)
            if (state.unlocked && !state.concealed && !local && !joiningAccount && !showEditor && !discardEditor && !previewOpen) {
                AppUpdatePromptHost(client, browser)
            }
        }
    }
    }
}

@Composable private fun WithClientState(client: ClientController, content: @Composable (UiState) -> Unit) {
    val state by client.state.collectAsStateWithLifecycle()
    content(state)
}

/**
 * Filter [UiState.operations] to only the operation prefixes [content] inspects,
 * preventing unrelated background tasks (thumbnails, notices, cursors) from recomposing the screen.
 */
@Composable private fun WithScopedState(
    client: ClientController,
    vararg prefixes: String,
    content: @Composable (UiState) -> Unit,
) {
    val live = client.state.collectAsStateWithLifecycle()
    val state by remember(live, *prefixes) {
        derivedStateOf {
            val current = live.value
            val filtered = if (current.operations.isEmpty()) emptySet()
            else current.operations.filterTo(linkedSetOf()) { op ->
                op == "session" || prefixes.any { op.startsWith(it) }
            }
            if (filtered.size == current.operations.size) current else current.copy(operations = filtered)
        }
    }
    content(state)
}

@Composable private fun rememberNavBadges(client: ClientController): Map<String, Int> {
    val channelListing by client.messages.channels.state.collectAsStateWithLifecycle()
    val emailCounts by client.email.counts.collectAsStateWithLifecycle()
    return remember(channelListing, emailCounts) {
        val conversations = unreadConversationCount(channelListing.valueOrNull().orEmpty())
        val total = (conversations.toLong() + emailCounts.inboxUnread).coerceAtMost(Int.MAX_VALUE.toLong()).toInt()
        if (total > 0) mapOf("messages" to total) else emptyMap()
    }
}

@Composable private fun WorkspaceNavRailWithBadges(
    client: ClientController,
    destinations: List<WorkspaceDestination>,
    current: String,
    onSelect: (String) -> Unit,
) {
    WorkspaceNavigationRail(destinations, current, onSelect, rememberNavBadges(client))
}

@Composable private fun WorkspaceNavBarWithBadges(
    client: ClientController,
    show: Boolean,
    bars: RetreatingBars?,
    destinations: List<WorkspaceDestination>,
    current: String,
    onSelect: (String) -> Unit,
) {
    if (!show) return
    val density = LocalDensity.current
    val ime = WindowInsets.ime
    val imeVisible by remember(density, ime) { derivedStateOf { ime.getBottom(density) > 0 } }
    if (!imeVisible) Box(Modifier.retreatsDown(bars, WindowInsets.navigationBars)) { WorkspaceNavigationBar(destinations, current, onSelect, rememberNavBadges(client)) }
}

@Composable private fun ConversationPageBarTitle(
    client: ClientController,
    channelId: String,
    subtitle: String?,
    leading: (@Composable () -> Unit)?,
) {
    val name by remember(client, channelId) {
        client.messages.channels.state.map { it.valueOrNull()?.find { ch -> ch.id == channelId }?.name }.distinctUntilChanged()
    }.collectAsStateWithLifecycle(null)
    PageBarTitle(name ?: str(R.string.text_conversation_654b88b), subtitle, leading)
}

@Composable private fun ActivityBellButton(
    client: ClientController,
    account: String?,
    approvals: ULong?,
    go: (String) -> Unit,
) {
    val syncStatus by client.synchronization.status.collectAsStateWithLifecycle()
    val noticeStatus by client.notifications.status.state.collectAsStateWithLifecycle()
    Box {
        var open by remember { mutableStateOf(false) }
        val reminders = noticeStatus.valueOrNull()?.actionableFor(account)
        val syncError = syncStatus?.error != null
        IconButton(onClick = { open = true }) {
            BadgedBox(badge = { DotBadge((reminders ?: 0uL) > 0uL || (approvals ?: 0uL) > 0uL || syncError) }) {
                Icon(Icons.Outlined.NotificationsNone, str(R.string.text_activity_1d8edfa))
            }
        }
        DropdownMenu(open, { open = false }) {
            val actions = listOf(
                Triple("approvals", str(R.string.text_approvals_1b5e94c), (approvals ?: 0uL) > 0uL),
                Triple("reminders", str(R.string.notice_title), (reminders ?: 0uL) > 0uL),
                Triple("sync", str(R.string.text_account_synchronization_77ccb72), syncError),
            )
            actions.sortedByDescending { it.third }.forEach { (page, label, urgent) ->
                DropdownMenuItem(
                    text = { Text(label) },
                    leadingIcon = {
                        when (page) {
                            "approvals" -> Icon(painterResource(R.drawable.glyph_approvals), null)
                            "reminders" -> Icon(if (urgent) Icons.Outlined.NotificationsActive else Icons.Outlined.NotificationsNone, null)
                            else -> Icon(painterResource(R.drawable.glyph_sync), null,
                                tint = if (syncError) MaterialTheme.colorScheme.error else LocalContentColor.current)
                        }
                    },
                    trailingIcon = when (page) {
                        "approvals" -> approvals?.takeIf { it > 0uL }?.let { count -> { Badge { Text(if (count > 99uL) "99+" else localizedNumber(count)) } } }
                        "reminders" -> reminders?.takeIf { it > 0uL }?.let { count -> { Badge { Text(if (count > 99uL) "99+" else localizedNumber(count)) } } }
                        "sync" -> if (syncError) ({ Icon(Icons.Outlined.ErrorOutline, null, tint = MaterialTheme.colorScheme.error) }) else null
                        else -> null
                    },
                    onClick = { open = false; go(page) },
                )
            }
            HorizontalDivider(Modifier.padding(vertical = 4.dp))
            DropdownMenuItem(
                text = { Text(str(R.string.text_activity_on_this_device_288740a)) },
                leadingIcon = { Icon(painterResource(R.drawable.glyph_audit), null) },
                onClick = { open = false; go("secret-activity") },
            )
        }
    }
}

@Composable private fun FullscreenPreviewHost(
    client: ClientController,
    browser: (String) -> Unit,
    share: (File, String) -> Unit,
    snackbar: SnackbarHostState,
) {
    val activePreview by client.fullscreenPreview.session.collectAsStateWithLifecycle()
    if (activePreview != null) {
        FullscreenFilePreviewOverlay(client, activePreview!!, browser, share, snackbar)
    }
}

@Composable private fun MailComposeHost(client: ClientController) {
    val mailComposition by client.email.editors.composition.collectAsStateWithLifecycle()
    mailComposition?.let { composition ->
        key(composition) { EmailComposeDialog(client, composition) }
    }
}

@Composable private fun AppUpdatePromptHost(client: ClientController, browser: (String) -> Unit) {
    val context = LocalContext.current
    val updateState by client.appUpdates.state.collectAsStateWithLifecycle()
    val updatePrompt = updateState.prompt ?: return
    ConfirmDialog(
        title = str(if (updatePrompt.required) R.string.update_required else R.string.update_available),
        text = appUpdateMessage(updatePrompt.version, updatePrompt.required),
        confirmLabel = str(R.string.update_action),
        dismissLabel = str(R.string.update_later),
        onDismiss = client.appUpdates::dismissPrompt,
        onConfirm = {
            client.appUpdates.acknowledgeOpenStore()
            openAppStore(context, updatePrompt.storeUrl, browser)
        },
    )
}

private data class PageKey(val workspace: Workspace, val depth: Int, val route: Route)

/**
 * Pages move along a shared horizontal axis: forward enters from the end, back from the start;
 * switching workspaces fades through. A page keeps its composition, state and loads while only its
 * selection or folder changes; with [itemPages], a vault item or a conversation, which have screens
 * of their own, opens as a separate page. The back gesture scrubs the back transition, so the
 * previous page shows as the finger moves.
 */
@Composable private fun AnimatedPage(navigation: NavigationState, backEnabled: Boolean, back: () -> Unit,
    itemPages: Boolean, content: @Composable (PageKey) -> Unit) {
    val rtl = LocalLayoutDirection.current == LayoutDirection.Rtl
    val distance = with(LocalDensity.current) { 30.dp.roundToPx() }
    val target = PageKey(navigation.workspace, navigation.stack.size, navigation.current)
    val currentTarget by rememberUpdatedState(target)
    val previous = navigation.stack.getOrNull(navigation.stack.lastIndex - 1)?.let { PageKey(navigation.workspace, navigation.stack.lastIndex, it) }
    fun contentKey(page: PageKey): Any = if (itemPages && page.route.page in setOf("vault", "messages", "contacts", "email")) page else page.workspace to page.route.page
    // A shared slot cannot show both routes. Keep it intact until back commits.
    val preview = previous?.takeIf { contentKey(it) != contentKey(target) }
    val pages = remember { SeekableTransitionState(target) }
    val scope = rememberCoroutineScope()
    LaunchedEffect(target) { pages.animateTo(target) }
    val density = LocalDensity.current
    val ime = WindowInsets.ime
    val imeVisible by remember(density, ime) { derivedStateOf { ime.getBottom(density) > 0 } }
    PredictiveBackHandler(enabled = backEnabled && !imeVisible && previous != null) { progress ->
        try {
            progress.collect { event -> if (preview != null) pages.seekTo(event.progress, preview) }
            back()
        } catch (cancelled: CancellationException) {
            if (preview != null) scope.launch { pages.animateTo(currentTarget) }
            throw cancelled
        }
    }
    rememberTransition(pages, label = "page").AnimatedContent(
        modifier = Modifier.fillMaxSize(),
        contentKey = ::contentKey,
        transitionSpec = {
            val from = initialState
            val to = targetState
            if (from.workspace != to.workspace || from.depth == to.depth) fadeIn(Motion.effects()) togetherWith fadeOut(Motion.effectsFast())
            else {
                val sign = if ((to.depth > from.depth) != rtl) 1 else -1
                (slideInHorizontally(Motion.spatial()) { sign * distance } + fadeIn(Motion.effects())) togetherWith
                    (slideOutHorizontally(Motion.spatial()) { -sign * distance } + fadeOut(Motion.effectsFast()))
            }
        },
    ) { key -> content(key) }
}

private fun title(route: String) = when (route) {
    "system-integrations" -> str(R.string.text_system_integrations_9ea81ce)
    "advanced" -> str(R.string.text_advanced)
    "about" -> str(R.string.text_about_dmsg_630408f)
    "privacy" -> str(R.string.text_privacy_policy_d216307)
    "reminders" -> str(R.string.notice_title)
    "notification-timezone" -> str(R.string.text_time_zone_0298f23)
    "browser-connections" -> str(R.string.text_connected_browsers_e404840)
    "browser-request" -> str(R.string.text_browser_request_0fa188e)
    "incoming-shares" -> str(R.string.text_shared_with_dmsg_0df2fa8)
    "workspace-entries" -> str(R.string.text_home_screen_entries_7e5f087)
    "system-autofill" -> str(R.string.text_password_autofill_872af78)
    "system-files" -> str(R.string.text_files_app_copies_96ebae6)
    "device-transfer" -> str(R.string.text_transfer_between_devices_fc09783)
    "nearby-receive" -> str(R.string.nearby_receive)
    "nearby-send-files" -> str(R.string.nearby_share)
    "handovers" -> str(R.string.text_replace_a_device_fbe5457)
    "handover-review" -> str(R.string.text_review_replacement_686825b)
    "agents", "agent" -> str(R.string.text_agents_dcfd6ed)
    "agent-delegations" -> str(R.string.text_controllers_and_delegations_8ce7d82)
    "agent-controller" -> str(R.string.text_new_controller_4d1faa5)
    "agent-grant" -> str(R.string.text_grant_delegation_ab521bf)
    "wallets" -> str(R.string.text_multisig_wallets_451404c)
    "wallet" -> str(R.string.text_wallet_77c08be)
    "wallet-transfer" -> str(R.string.text_propose_transfer_275bacf)
    "wallet-proposal" -> str(R.string.text_wallet_proposal_45007ea)
    "wallet-controls" -> str(R.string.text_wallet_controls_8173ebf)
    "wallet-cosigners" -> str(R.string.text_hardware_cosigners_dbe97a0)
    "wallet-keys" -> str(R.string.text_device_wallet_keys_76c4225)
    "wallet-native-move" -> str(R.string.text_move_native_address_f617311)
    "account-delete" -> str(R.string.text_delete_service_account_1475636)
    "membership" -> str(R.string.text_membership_ff9b3ff)
    "membership-compare" -> str(R.string.text_compare_all_plans_a6fbd12)
    "accounts" -> str(R.string.text_switch_account_52f71df)
    "display-cache" -> str(R.string.text_cached_data_b29fb6f)
    "account-remove" -> str(R.string.text_remove_local_data_c45125e)
    "message-settings" -> str(R.string.text_message_settings_1a28455)
    "inbox-settings" -> str(R.string.text_receiving_policy_7270844)
    "blocked-accounts" -> str(R.string.text_blocked_accounts_c7f6322)
    "reports" -> str(R.string.text_your_reports_8c328aa)
    "report-compose" -> str(R.string.text_report_content_c9655b3)
    "channel-settings" -> str(R.string.text_conversation_settings_f07a685)
    "channel-setup" -> str(R.string.text_new_conversation_8687862)
    "channel-invite" -> str(R.string.text_invite_member_70798d4)
    "channel-hidden" -> str(R.string.text_hidden_conversations_46b7307)
    "message-reference" -> str(R.string.text_original_message_bd62a38)
    "approvals" -> str(R.string.text_approvals_d0130a6); "devices" -> str(R.string.text_your_devices_cc95bcc); "recovery" -> str(R.string.text_account_recovery_04aaf7e)
    "security" -> str(R.string.text_security_c4c7059); "notifications" -> str(R.string.text_notifications_3e7769a); "profile" -> str(R.string.text_public_profile_a67b108)
    "key-enrollment" -> str(R.string.text_review_an_enrollment_request_65ae501)
    "account-invite" -> str(R.string.text_authorize_another_device_d67d951)
    "pair-approve" -> str(R.string.text_add_device_0912d8b)
    "secret-attachments" -> str(R.string.text_item_attachments_e29ea9d); "secret-reference" -> str(R.string.text_field_reference_f38f4f4)
    "secret-health" -> str(R.string.text_local_security_review_b7f4013); "secret-rotation" -> str(R.string.text_credential_rotation_1ec9a4c)
    "secret-activity" -> str(R.string.text_activity_on_this_device_288740a)
    "secret-compose" -> str(R.string.text_share_secret_snapshot_d4484d8); "secret-shares" -> str(R.string.text_shared_snapshots_08679a9)
    "secret-share" -> str(R.string.text_snapshot_853fcbe); "secret-import" -> str(R.string.text_import_secret_package_51433fa); "secret-picker" -> str(R.string.text_choose_a_secret_2ceded8)
    "vault-import" -> str(R.string.text_import_passwords_16088a6)
    "local-import" -> str(R.string.import_local_account)
    "vault-backup" -> str(R.string.vault_backup_title)
    "vault-history" -> str(R.string.text_version_history_8a6bf11); "vault-version" -> str(R.string.text_historical_version_119b50c); "vault-compare" -> str(R.string.text_compare_versions_9f9b2e0)
    "email-draft" -> str(R.string.email_compose)
    "email" -> str(R.string.email_title)
    "email-settings" -> str(R.string.email_and_domains)
    "email-categories" -> str(R.string.email_categories_manage)
    "contacts" -> str(R.string.contacts_title)
    "hardware" -> str(R.string.text_hardware_security_04e42f4); "recovery-policy" -> str(R.string.text_on_chain_recovery_dcf7d3f)
    "file-transfers" -> str(R.string.text_transfers_6fdfd95)
    "cloud-files" -> str(R.string.text_cloud_backups_ab4daf1)
    "file-unbacked" -> str(R.string.without_backup)
    "file-backup" -> str(R.string.text_back_up_to_cloud_ee48ac0)
    "file-requests" -> str(R.string.text_collect_files_3ad17e5)
    "file-request-compose", "file-request-batch" -> str(R.string.text_collection_links_91ac11d)
    "file-links", "vault-links" -> str(R.string.text_share_links_fe69aa5)
    "file-link-job", "file-link-compose", "backup-link-compose" -> str(R.string.text_share_by_link_05aafef)
    "file-trash" -> str(R.string.text_trash_8af1079)
    "sync" -> str(R.string.text_account_synchronization_77ccb72); "feedback" -> str(R.string.text_feedback_3accf75)
    "bindings" -> str(R.string.text_sign_in_identities_aa0f5b7); "conflicts" -> str(R.string.text_version_conflicts_0df1b3c)
    else -> str(R.string.text_inbox_2cd8ee3)
}
