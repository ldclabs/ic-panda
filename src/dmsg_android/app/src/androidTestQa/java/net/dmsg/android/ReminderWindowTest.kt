package net.dmsg.android

import android.graphics.Bitmap
import android.os.ParcelFileDescriptor.AutoCloseInputStream
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createAndroidComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import net.dmsg.android.core.Route
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.platform.str
import org.junit.Rule
import org.junit.Test
import java.io.File

class ReminderWindowTest {
    @get:Rule val compose = createAndroidComposeRule<QaWorkspaceActivity>()

    @Test fun reminderRowsAndSettingsFitTranslationsAndLargeText() {
        val client = compose.activity.qaClient
        compose.waitUntil(20_000) { client.state.value.unlocked }
        val previous = AppLanguage.selected()
        val originalFont = shell("settings get system font_scale").trim()
        try {
            compose.runOnIdle { client.perform({ it.seedUiReminders() }) { client.notices.refresh() } }
            for ((language, font) in listOf("zh-Hans" to "1.0", "ar" to "2.0")) {
                shell("settings put system font_scale $font")
                compose.activityRule.scenario.onActivity { AppLanguage.choose(it, language) }
                compose.waitUntil(15_000) {
                    compose.activity.resources.configuration.locales[0].toLanguageTag() == language &&
                        compose.activity.resources.configuration.fontScale == font.toFloat() && compose.activity.hasWindowFocus()
                }
                compose.runOnIdle { client.dark(language == "zh-Hans"); client.notices.dismiss(); client.navigation.open("account"); client.navigation.push(Route("reminders")) }
                compose.waitUntil(10_000) { client.notifications.reminders.value()?.items?.size == 1 }
                val item = client.notifications.reminders.value()!!.items.single()
                compose.runOnIdle { client.notifications.snooze(item, (System.currentTimeMillis() + 900_000).toULong()) }
                compose.waitUntil(10_000) { compose.onAllNodesWithTag("reminder-unsnooze").fetchSemanticsNodes().isNotEmpty() }
                capture("reminders-window-$language")
                compose.onNodeWithTag("reminder-unsnooze").performScrollTo().assertIsDisplayed().performClick()
                compose.waitUntil(10_000) { compose.onAllNodesWithTag("reminder-unsnooze").fetchSemanticsNodes().isEmpty() }
                compose.runOnIdle { client.navigation.push(Route("notifications")) }
                compose.waitUntil(10_000) { client.notifications.preferences.value() != null }
                compose.onNodeWithTag("notification-settings").performScrollToNode(hasText(str(R.string.notice_channel_service)))
                capture("reminder-settings-$language")
            }
        } finally {
            shell(if (originalFont == "null") "settings delete system font_scale" else "settings put system font_scale $originalFont")
            compose.activityRule.scenario.onActivity { it.qaClient.systemAppearance(); AppLanguage.choose(it, previous) }
        }
    }

    private fun shell(command: String): String =
        AutoCloseInputStream(InstrumentationRegistry.getInstrumentation().uiAutomation.executeShellCommand(command)).bufferedReader().use { it.readText() }

    private fun capture(name: String) {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        compose.waitForIdle()
        instrumentation.waitForIdleSync()
        Thread.sleep(250) // System-bar appearance is applied by SystemUI after the Compose frame.
        val bitmap = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
        File(instrumentation.targetContext.getExternalFilesDir(null), "$name.png").outputStream().use { bitmap.compress(Bitmap.CompressFormat.PNG, 100, it) }
    }
}
