package net.dmsg.android

import android.graphics.Bitmap
import android.os.ParcelFileDescriptor.AutoCloseInputStream
import androidx.compose.ui.graphics.toArgb
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.lifecycle.Lifecycle
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withTimeout
import net.dmsg.android.core.ReadState
import net.dmsg.android.core.VaultQuery
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import net.dmsg.android.platform.RecentsPrivacy
import net.dmsg.android.ui.DarkColors
import net.dmsg.android.ui.LightColors
import net.dmsg.android.ui.page
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.io.File

class VaultWindowTest {
    @get:Rule val compose = createAndroidComposeRule<QaWorkspaceActivity>()

    @Test fun fieldTypeMenuKeepsItsEditorVisible() {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.state.value.unlocked }
        compose.activityRule.scenario.onActivity { RecentsPrivacy(it).install() }
        compose.runOnIdle { client.dynamicColor(false); client.vaultDrafts.open(null) }
        compose.waitUntil(5_000) { client.vaultDrafts.presented.value }
        compose.onNodeWithText("Customize fields").performScrollTo().performClick()
        for (dark in listOf(false, true)) {
            compose.runOnIdle { client.dark(dark) }
            val fieldType = if (dark) "Phone" else "Text"
            compose.onAllNodesWithText(fieldType).onFirst().performScrollTo().performClick()
            val menu = compose.onNode(hasText("Month") and hasAnyAncestor(isPopup()))
            menu.assertIsDisplayed()
            capture("field-menu", dark) { image ->
                val page = (if (dark) DarkColors else LightColors).page.toArgb()
                assertTrue("The editor page should be visible behind the field menu",
                    (image.height / 8 until image.height * 7 / 8 step 16).any { y ->
                        (0 until image.width step 16).any { x -> image.getPixel(x, y) == page }
                    })
            }
            val type = if (dark) "Month" else "Phone"
            compose.onNode(hasText(type) and hasAnyAncestor(isPopup())).performClick()
            compose.onNodeWithText(type).assertIsDisplayed()
        }
    }

    @Test fun itemAndFieldMenusShowAlignedLabelsAcrossLocales() {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.state.value.unlocked }
        val previous = AppLanguage.selected()
        val previousLocale = compose.activity.resources.configuration.locales[0]
        val oldDark = client.state.value.dark
        val oldDynamicColor = client.state.value.dynamicColor
        try {
            compose.runOnIdle { client.dynamicColor(false) }
            for (language in listOf("zh-Hans", "ar")) {
                compose.activityRule.scenario.onActivity { AppLanguage.choose(it, language) }
                compose.waitUntil(15_000) {
                    AppLanguage.locale().toLanguageTag() == language &&
                        compose.activity.resources.configuration.locales[0].toLanguageTag() == language &&
                        compose.activity.hasWindowFocus()
                }
                // Locale changes recreate the Activity and its window.
                compose.activityRule.scenario.onActivity { RecentsPrivacy(it).install() }
                checkVaultMenus(language, dark = false)
                if (language == "zh-Hans") checkVaultMenus(language, dark = true)
            }
        } finally {
            compose.activityRule.scenario.onActivity {
                it.qaClient.dynamicColor(oldDynamicColor)
                if (oldDark == null) it.qaClient.systemAppearance() else it.qaClient.dark(oldDark)
                AppLanguage.choose(it, previous)
            }
            compose.waitUntil(10_000) {
                AppLanguage.selected() == previous &&
                    compose.activity.resources.configuration.locales[0] == previousLocale
            }
        }
    }

    private fun checkVaultMenus(language: String, dark: Boolean) {
        val client = compose.activity.qaClient
        compose.runOnIdle { client.dark(dark); client.vaultDrafts.open(null) }
        compose.waitUntil(10_000) { client.vaultDrafts.presented.value }
        compose.onNode(hasText(str(R.string.text_type_6172196)) and hasAnyAncestor(hasTestTag("vault-editor"))).performClick()
        compose.onNode(hasText(str(R.string.vault_kind_login)) and hasAnyAncestor(isPopup())).assertIsDisplayed()
        compose.onNode(hasText(str(R.string.text_wallet_secret_58fc026)) and hasAnyAncestor(isPopup())).assertIsDisplayed()
        capture("item-type-menu-$language", dark)
        compose.onNode(hasText(str(R.string.vault_kind_login)) and hasAnyAncestor(isPopup())).performClick()
        compose.onNodeWithText(str(R.string.customize_fields)).performScrollTo().performClick()
        compose.onNodeWithText(str(R.string.text_add_field_a6fc993)).performScrollTo().performClick()
        compose.onNode(hasText(str(R.string.text_hidden_value_b28dd5f)) and hasAnyAncestor(isPopup())).assertIsDisplayed()
        compose.onNode(hasText(str(R.string.text_website_bbb4521)) and hasAnyAncestor(isPopup())).assertIsDisplayed()
        capture("add-field-menu-$language", dark)
        compose.onNode(hasText(str(R.string.text_hidden_value_b28dd5f)) and hasAnyAncestor(isPopup())).performClick()
        compose.onNodeWithContentDescription(str(R.string.text_cancel_998b9c4)).performClick()
        compose.onNodeWithText(str(R.string.text_discard_changes_9c7370b)).performClick()
        compose.waitUntil(10_000) { !client.vaultDrafts.presented.value }
    }

    @Test fun editExistingItemWithPasswordTools() {
        val args = InstrumentationRegistry.getArguments()
        val language = args.getString("language", "en")
        val dark = args.getString("dark") == "true"
        val client = compose.activity.qaClient
        val previous = AppLanguage.selected()
        val oldDark = client.state.value.dark
        try {
            compose.activityRule.scenario.onActivity { AppLanguage.choose(it, language) }
            compose.waitUntil(20_000) {
                client.vault.listing.value()?.items?.any { it.title == "Studio account" } == true &&
                    compose.activity.resources.configuration.locales[0].language == language.substringBefore('-')
            }
            compose.runOnIdle {
                client.dark(dark)
                val id = client.vault.listing.value()!!.items.first { it.title == "Studio account" }.id
                client.perform({ it.vaultItem(id, null).item }) { client.vaultDrafts.open(it) }
            }
            compose.waitUntil(10_000) { client.vaultDrafts.presented.value }
            compose.onNodeWithTag("vault-editor-title").assertTextContains("Studio account")
            compose.onNodeWithTag("vault-editor-save").assertIsNotEnabled()
            capture("vault-form-" + language, dark)
            val show = compose.onNodeWithContentDescription(str(R.string.text_show_draft_5987b01))
            show.performScrollTo().performClick()
            compose.onNodeWithContentDescription(str(R.string.text_hide_draft_a649c8a)).performClick()
            compose.onNodeWithContentDescription(str(R.string.text_generate_password_4fe4cd0)).performClick()
            compose.onNodeWithText(str(R.string.text_use_password_b417e48)).performClick()
            compose.runOnIdle {
                val replacement = client.vaultDrafts.current.value!!.fields.first { it.id == "password" }
                assertTrue(replacement.changed && replacement.value.isNotEmpty())
            }
            compose.onNodeWithTag("vault-editor-save").assertIsEnabled()
            compose.onNodeWithContentDescription(str(R.string.text_cancel_998b9c4)).performClick()
            compose.onNodeWithText(str(R.string.text_keep_draft_89639c8)).assertIsDisplayed()
            compose.onNodeWithText(str(R.string.text_discard_changes_9c7370b)).performClick()
            compose.waitUntil(10_000) { !client.vaultDrafts.presented.value }
            compose.onNodeWithTag("vault-editor").assertDoesNotExist()
        } finally {
            compose.activityRule.scenario.onActivity {
                if (oldDark == null) it.qaClient.systemAppearance() else it.qaClient.dark(oldDark)
                AppLanguage.choose(it, previous)
            }
        }
    }

    @Test fun stoppedVaultReloadsItsFilteredListWhenTheSessionResumes() {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.vault.listing.state.value is ReadState.Ready }
        val query = VaultQuery(kind = "login")
        compose.runOnIdle { client.vault.browse(query) }
        compose.waitUntil(10_000) { client.vault.listing.state.value is ReadState.Ready }
        val scenario = compose.activityRule.scenario
        for (dark in listOf(false, true)) {
            compose.runOnIdle { client.dark(dark) }
            val handle = checkNotNull(client.scopedHandle())
            try {
                val generation = handle.controlGeneration()
                scenario.moveToState(Lifecycle.State.CREATED)
                scenario.onActivity { client.background() }
                compose.waitUntil(10_000) { handle.controlGeneration() != generation }
                // Finish the resume while lifecycle-aware collectors are still stopped.
                scenario.onActivity { client.foreground() }
                runBlocking { withTimeout(10_000) { client.state.first { !it.concealed && it.unlocked } } }
            } finally { handle.destroy() }
            scenario.moveToState(Lifecycle.State.RESUMED)
            compose.waitUntil(10_000) { client.vault.listing.state.value is ReadState.Ready }
            assertEquals(query, client.vault.query)
            compose.onNodeWithText("Studio account").assertIsDisplayed()
            capture("resumed-vault", dark)
        }
    }

    private fun capture(name: String, dark: Boolean, verify: (Bitmap) -> Unit = {}) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val automation = instrumentation.uiAutomation
        compose.waitForIdle()
        // The popup and its parent draw in separate system windows after Compose is idle.
        automation.waitForIdle(250, 5_000)
        val image = checkNotNull(automation.takeScreenshot())
        val mode = if (dark) "dark" else "light"
        try {
            val file = File(instrumentation.targetContext.getExternalFilesDir(null), "$name-$mode.png")
            file.outputStream().use { assertTrue(image.compress(Bitmap.CompressFormat.PNG, 100, it)) }
            // verify.sh collects screenshots from /sdcard/Download/dmsg-*.
            val report = "/sdcard/Download/dmsg-qa"
            for (command in listOf("mkdir -p $report", "cp ${file.absolutePath} $report/${file.name}")) {
                AutoCloseInputStream(automation.executeShellCommand(command)).use { it.readBytes() }
            }
            verify(image)
        } finally { image.recycle() }
    }
}
