package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import net.dmsg.android.platform.str
import android.content.ActivityNotFoundException
import android.content.Context
import android.content.Intent
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import androidx.core.net.toUri
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import net.dmsg.android.BuildConfig
import net.dmsg.android.core.AppUpdateCoordinator
import net.dmsg.android.core.AppUpdateKind
import net.dmsg.android.core.ClientController

internal fun openAppStore(context: Context, url: String, browser: (String) -> Unit) {
    if (BuildConfig.HAS_FCM && AppUpdateCoordinator.isPlayListing(url)) {
        try {
            context.startActivity(Intent(Intent.ACTION_VIEW, AppUpdateCoordinator.PLAY_MARKET_URI.toUri()))
            return
        } catch (_: ActivityNotFoundException) {
            /* fall back to the HTTPS Play Store listing in the browser */
        }
    }
    browser(url)
}

internal fun appUpdateMessage(version: String, required: Boolean): String = when {
    BuildConfig.HAS_FCM && required -> str(R.string.update_required_play, version)
    BuildConfig.HAS_FCM -> str(R.string.update_available_play, version)
    required -> str(R.string.update_required_direct, version)
    else -> str(R.string.update_available_direct, version)
}

@Composable fun AboutScreen(client: ClientController, browser: (String) -> Unit, privacy: () -> Unit) {
    val context = LocalContext.current
    val updateState by client.appUpdates.state.collectAsStateWithLifecycle()
    val availableVersion = updateState.latestVersion?.takeIf { updateState.hasUpdate }
    val storeUrl = updateState.storeUrl
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        DetailCard {
            Text(str(R.string.app_name), style = MaterialTheme.typography.displaySmall)
            Text(str(R.string.product_category), style = MaterialTheme.typography.titleLarge)
            Text(str(R.string.product_summary), style = MaterialTheme.typography.bodyMedium)
            LabelValue(str(R.string.text_version_7e42933), BuildConfig.VERSION_NAME + " (" + BuildConfig.VERSION_CODE + ")")
            if (BuildConfig.IS_STAGING) Text(str(R.string.text_staging_environment_00872b1), color = MaterialTheme.colorScheme.primary)
            Text(str(R.string.text_a_product_of_icpanda_dao_44dd8fa), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            Text(str(R.string.text_dao_proposals_can_upgrade_on_chain_code_app_and_cloud_service_rel_24439eb), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        if (availableVersion != null && storeUrl != null) {
            Notice(
                text = appUpdateMessage(availableVersion, updateState.required),
                warning = updateState.required,
                action = {
                    TextButton(onClick = {
                        client.appUpdates.acknowledgeOpenStore()
                        openAppStore(context, storeUrl, browser)
                    }) { Text(str(R.string.update_to_version, availableVersion)) }
                },
            )
        }
        Section {
            val statusText = when {
                updateState.checking -> str(R.string.update_checking)
                updateState.kind == AppUpdateKind.UpToDate -> str(R.string.update_latest)
                updateState.kind == AppUpdateKind.Failed -> str(R.string.update_check_failed)
                availableVersion != null -> str(R.string.update_to_version, availableVersion)
                else -> null
            }
            ListRow(
                headline = str(R.string.update_check),
                icon = Icons.Outlined.SystemUpdate,
                supporting = statusText,
                enabled = !updateState.checking,
                onClick = client.appUpdates::checkManually,
            )
            ListRow(str(R.string.text_privacy_policy_d216307), icon = Icons.Outlined.Policy, onClick = privacy)
            ListRow(str(R.string.text_terms_of_service_01b68b7), icon = Icons.Outlined.Description) { browser("https://dmsg.net/_/terms") }
            ListRow(str(R.string.text_contact_support_70c3b08), icon = Icons.Outlined.SupportAgent) { browser("https://dmsg.net/_/support") }
            ListRow(str(R.string.delete_account_web), icon = Icons.Outlined.DeleteOutline) { browser("https://dmsg.net/_/delete-account") }
            ListRow(str(R.string.text_website_ad80f52), icon = Icons.Outlined.Public) { browser("https://dmsg.net/") }
            ListRow(str(R.string.text_dao_governance_8b8d8f9), icon = Icons.Outlined.AccountBalance) { browser("https://dashboard.internetcomputer.org/sns/d7wvo-iiaaa-aaaaq-aacsq-cai") }
        }
    }
}

@Composable fun PrivacyScreen(browser: (String) -> Unit) {
    val context = LocalContext.current
    val locale = LocalConfiguration.current.locales[0]
    val language = when {
        locale.language == "zh" && (locale.script == "Hant" || locale.country in setOf("TW", "HK", "MO")) -> "zh-Hant"
        locale.language == "zh" -> "zh"
        locale.language == "pt" -> "pt-BR"
        locale.language == "tl" -> "fil"
        else -> locale.language
    }
    var document by remember(language) { mutableStateOf<String?>(null) }
    var failed by remember(language) { mutableStateOf(false) }
    LaunchedEffect(language) {
        try {
            document = withContext(Dispatchers.IO) {
                val available = context.assets.list("privacy").orEmpty().toSet()
                val name = ("privacy-" + language + ".md").takeIf { it in available } ?: "privacy-en.md"
                context.assets.open("privacy/" + name).bufferedReader().use { it.readText() }
            }
        } catch (_: Exception) { failed = true }
    }
    Column(Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        DetailCard {
            Text(str(R.string.text_android_app_59fb6d0), style = MaterialTheme.typography.titleMedium, color = MaterialTheme.colorScheme.primary)
            Text(str(R.string.text_android_handles_device_authentication_and_credential_providers_dm_df9a5ad), style = MaterialTheme.typography.bodyMedium)
            Text(if (BuildConfig.HAS_FCM) str(R.string.text_if_you_enable_background_reminders_this_edition_can_use_google_fi_0942ee1) else str(R.string.text_this_edition_does_not_use_google_services_for_background_reminder_ccc1e1d),
                style = MaterialTheme.typography.bodyMedium)
            Text(str(R.string.android_purchase_privacy), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
        }
        DetailCard {
            if (failed) Text(str(R.string.text_the_bundled_policy_could_not_be_opened_d37bb90))
            else if (document == null) LinearProgressIndicator(Modifier.fillMaxWidth())
            document?.split(Regex("\\n\\s*\\n"))?.filter(String::isNotBlank)?.forEach { paragraph ->
                val plain = paragraph.replace(Regex("\\[([^]]+)]\\([^)]+\\)"), "$1")
                when {
                    plain.startsWith("# ") -> Text(plain.removePrefix("# "), style = MaterialTheme.typography.titleLarge)
                    plain.startsWith("## ") -> Text(plain.removePrefix("## "), style = MaterialTheme.typography.titleMedium)
                    else -> SelectionContainer { Text(plain, style = MaterialTheme.typography.bodyMedium) }
                }
            }
        }
        Section {
            ListRow(str(R.string.text_read_the_published_policy_3b84e0d), icon = Icons.Outlined.Policy) { browser("https://dmsg.net/_/privacy") }
            ListRow(str(R.string.text_contact_support_70c3b08), icon = Icons.Outlined.SupportAgent) { browser("https://dmsg.net/_/support") }
            ListRow(str(R.string.delete_account_web), icon = Icons.Outlined.DeleteOutline) { browser("https://dmsg.net/_/delete-account") }
        }
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun PublicInformationDialog(client: ClientController, page: String, close: () -> Unit, browser: (String) -> Unit) {
    var current by remember(page) { mutableStateOf(page) }
    fun back() { if (current == "privacy" && page == "about") current = "about" else close() }
    Dialog(onDismissRequest = ::back, properties = DialogProperties(usePlatformDefaultWidth = false)) {
        SyncSystemBars()
        Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
            Column(Modifier.fillMaxSize()) {
                TopAppBar(
                    title = { Text(if (current == "privacy") str(R.string.text_privacy_policy_d216307) else str(R.string.text_about_dmsg_630408f)) },
                    navigationIcon = { IconButton(onClick = ::back) { Icon(Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_back_5db5cac)) } },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                )
                Box(Modifier.weight(1f).navigationBarsPadding()) { if (current == "privacy") PrivacyScreen(browser) else AboutScreen(client, browser) { current = "privacy" } }
            }
        }
    }
}
