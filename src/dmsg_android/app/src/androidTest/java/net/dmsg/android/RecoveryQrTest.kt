package net.dmsg.android

import android.graphics.Bitmap
import androidx.compose.runtime.mutableStateOf
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.NativeBootstrap
import net.dmsg.android.core.RecoveryDraft
import net.dmsg.android.platform.str
import net.dmsg.android.ui.DMsgTheme
import net.dmsg.android.ui.RecoveryPolicyScreen
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import java.io.File

class RecoveryQrTest {
    @get:Rule val compose = createComposeRule()

    @Test fun enlargedRecoveryCardIdentifiesTheSecretInBothThemes() {
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val app = instrumentation.targetContext.applicationContext as DMsgApplication
        assertTrue(NativeBootstrap.initialize(app))
        val client = ClientController(app)
        val dark = mutableStateOf(false)
        try {
            client.account.editRecovery(RecoveryDraft(contentRecovery = "offline_pq_kit", generatedCardText = "DMSG-PQK1-UI-FIXTURE"))
            compose.setContent { DMsgTheme(isDark = dark.value) { RecoveryPolicyScreen(client) } }
            val title = str(R.string.pq_recovery_kit)
            for (night in listOf(false, true)) {
                compose.runOnIdle { dark.value = night }
                val trigger = hasClickAction() and hasContentDescription(title)
                compose.waitUntil(10_000) { compose.onAllNodes(trigger).fetchSemanticsNodes().isNotEmpty() }
                compose.onNode(trigger).performScrollTo().performClick()
                compose.onNode(hasText(title) and hasAnyAncestor(isDialog())).assertIsDisplayed()
                captureFixture(if (night) "dark" else "light")
                compose.onNodeWithContentDescription(str(R.string.text_close_6cf4a77)).performClick()
            }
        } finally {
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        }
    }

    private fun captureFixture(name: String) {
        if (InstrumentationRegistry.getArguments().getString("captureRecoveryQrUi") != "true") return
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        instrumentation.uiAutomation.waitForIdle(500, 5_000)
        val shot = checkNotNull(instrumentation.uiAutomation.takeScreenshot())
        try {
            File(instrumentation.targetContext.cacheDir, "recovery-qr-$name.png").outputStream().use {
                assertTrue(shot.compress(Bitmap.CompressFormat.PNG, 100, it))
            }
        } finally { shot.recycle() }
    }
}
