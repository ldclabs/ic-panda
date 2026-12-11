package net.dmsg.android

import android.content.res.Configuration
import android.graphics.Bitmap
import android.os.LocaleList
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Archive
import androidx.compose.material.icons.outlined.Delete
import androidx.compose.material.icons.outlined.MarkEmailRead
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.EmailSummary
import net.dmsg.android.core.UiState
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.ui.DMsgTheme
import net.dmsg.android.ui.EmailScreen
import net.dmsg.android.ui.kit.BrowseRow
import net.dmsg.android.ui.kit.SwipeActionRow
import net.dmsg.android.ui.kit.SwipeRowAction
import net.dmsg.android.ui.page
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test
import java.io.File
import java.io.FileOutputStream
import java.util.Locale

class EmailListActionsDeviceTest {
    @get:Rule val compose = createComposeRule()

    private fun sampleEmails(): List<EmailSummary> {
        val now = System.currentTimeMillis().toULong()
        return listOf(
            EmailSummary(
                emailId = "regular-1",
                folder = "inbox",
                from = "Mira Chen",
                to = listOf("studio@dmsg.net"),
                subject = "Friday design review",
                snippet = "The revised notes are ready for review.",
                dateMs = now - 300_000uL,
                read = true,
                hasAttachments = true,
                securityTier = "dmsg_e2ee_pq",
                signatureVerified = true,
                postQuantumSigned = true,
                source = "dmsg_internal",
            ),
            EmailSummary(
                emailId = "regular-2",
                folder = "inbox",
                from = "Robin Patel",
                to = listOf("studio@dmsg.net"),
                subject = "Release checklist",
                snippet = "All three clients are ready for QA.",
                dateMs = now - 900_000uL,
                read = false,
                securityTier = "external_tls",
                source = "smtp_inbound",
            ),
            EmailSummary(
                emailId = "legacy:1111",
                folder = "inbox",
                from = "JK",
                subject = "",
                snippet = "Legacy private letter from JK",
                dateMs = now - 1_800_000uL,
                read = false,
                securityTier = "legacy_letter",
                source = "legacy_letter",
            ),
        )
    }

    private fun saveShot(name: String) {
        val targetContext = InstrumentationRegistry.getInstrumentation().targetContext
        val dir = File(targetContext.getExternalFilesDir(null), "email-qa-shots").apply { mkdirs() }
        val file = File(dir, "$name.png")
        val bitmap = compose.onRoot().captureToImage().asAndroidBitmap()
        FileOutputStream(file).use { out ->
            bitmap.compress(Bitmap.CompressFormat.PNG, 100, out)
        }
    }

    @Test fun swipeActionsAndBatchSelectionWorkAcrossThemesLocalesRtlAndLargeFont() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val client = ClientController(app)
        // EmailScreen also resolves labels through AppLanguage outside CompositionLocals.
        val appResources = AppLanguage.context().resources
        val originalConfig = Configuration(appResources.configuration)
        @Suppress("DEPRECATION")
        fun useResourceConfig(config: Configuration) {
            appResources.updateConfiguration(config, appResources.displayMetrics)
        }
        fun useLanguage(tag: String) {
            useResourceConfig(Configuration(originalConfig).apply { setLocales(LocaleList.forLanguageTags(tag)) })
        }
        var darkMode by mutableStateOf(false)
        var localeTag by mutableStateOf("en")
        var layoutDir by mutableStateOf(LayoutDirection.Ltr)
        var fontScale by mutableStateOf(1.0f)
        var epoch by mutableStateOf(1L)

        try {
            useLanguage("en")
            compose.setContent {
                val base = LocalContext.current
                val locale = Locale.forLanguageTag(localeTag)
                val cfg = Configuration(base.resources.configuration).apply {
                    setLocales(LocaleList(locale))
                    setLayoutDirection(locale)
                    this.fontScale = fontScale
                }
                val localized = base.createConfigurationContext(cfg)
                val baseDensity = LocalDensity.current
                CompositionLocalProvider(
                    LocalContext provides localized,
                    LocalResources provides localized.resources,
                    LocalConfiguration provides cfg,
                    LocalLayoutDirection provides layoutDir,
                    LocalDensity provides Density(baseDensity.density, fontScale = fontScale),
                ) {
                    DMsgTheme(isDark = darkMode) {
                        Surface(color = MaterialTheme.colorScheme.page, modifier = Modifier.fillMaxSize()) {
                            EmailScreen(
                                client = client,
                                state = UiState(epoch = epoch),
                                select = {},
                                openMessages = {},
                                openSettings = {},
                                folderHint = "inbox",
                                selectedId = null,
                            )
                        }
                    }
                }
            }

            fun loadFixture() {
                compose.runOnIdle {
                    val token = client.email.emails.begin()
                    client.email.emails.accept(token, sampleEmails())
                }
                compose.waitForIdle()
            }

            // 1. Light mode (EN): left swipe reveals Archive + Trash on regular row, Archive-only on legacy row, right swipe reveals Mark Unread.
            loadFixture()
            compose.onNodeWithTag("email-row-regular-1").assertIsDisplayed()
            compose.onNodeWithTag("email-row-legacy:1111").assertIsDisplayed()

            compose.onNodeWithTag("email-row-regular-1").performTouchInput {
                swipeLeft(startX = right * 0.85f, endX = right * 0.45f, durationMillis = 350)
            }
            compose.waitForIdle()
            compose.onNodeWithTag("email-swipe-archive-regular-1").assertIsDisplayed()
            compose.onNodeWithTag("email-swipe-trash-regular-1").assertIsDisplayed()
            saveShot("01-swipe-end-light")

            compose.onNodeWithTag("email-row-legacy:1111").performTouchInput {
                swipeLeft(startX = right * 0.85f, endX = right * 0.52f, durationMillis = 350)
            }
            compose.waitForIdle()
            compose.onNodeWithTag("email-swipe-archive-legacy:1111").assertIsDisplayed()
            compose.onNodeWithTag("email-swipe-trash-legacy:1111").assertDoesNotExist()
            saveShot("02-swipe-legacy-light")

            // Right swipe reveal on read message (regular-1) offers Archive; on unread message (regular-2) offers Mark as read.
            compose.onNodeWithTag("email-row-regular-1").performTouchInput {
                swipeRight(startX = left + width * 0.15f, endX = left + width * 0.36f, durationMillis = 450)
            }
            compose.waitForIdle()
            compose.onNodeWithTag("email-swipe-start-archive-regular-1").assertIsDisplayed()
            saveShot("03-swipe-start-read-archive-light")

            compose.onNodeWithTag("email-row-regular-2").performTouchInput {
                swipeRight(startX = left + width * 0.15f, endX = left + width * 0.36f, durationMillis = 450)
            }
            compose.waitForIdle()
            compose.onNodeWithTag("email-swipe-read-regular-2").assertIsDisplayed()
            saveShot("03-swipe-start-light")

            // Avatar tap enters multi-select mode and pins contextual batch bar.
            compose.onNodeWithTag("email-avatar-regular-1").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("email-batch-bar").assertIsDisplayed()
            compose.onNodeWithTag("email-batch-select-all").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("email-batch-read").assertIsDisplayed()
            compose.onNodeWithTag("email-batch-archive").assertIsDisplayed()
            compose.onNodeWithTag("email-batch-trash").assertIsDisplayed()
            saveShot("04-batch-light")

            // 2. Dark mode + Simplified Chinese (zh-Hans).
            darkMode = true
            useLanguage("zh-Hans")
            localeTag = "zh-Hans"
            epoch += 1L
            loadFixture()
            compose.onNodeWithTag("email-row-regular-1").performTouchInput {
                swipeLeft(startX = right * 0.85f, endX = right * 0.45f, durationMillis = 350)
            }
            compose.waitForIdle()
            saveShot("05-swipe-zh-dark")
            compose.onNodeWithTag("email-avatar-regular-2").performClick()
            compose.waitForIdle()
            compose.onNodeWithContentDescription("全选").assertIsDisplayed()
            compose.onNodeWithTag("email-batch-select-all").performClick()
            compose.waitForIdle()
            saveShot("06-batch-zh-dark")

            // 3. Arabic RTL (dark mode).
            useLanguage("ar")
            localeTag = "ar"
            layoutDir = LayoutDirection.Rtl
            epoch += 1L
            loadFixture()
            // In RTL, end actions (Archive + Trash) are on the left edge, revealed by swiping right!
            compose.onNodeWithTag("email-row-regular-1").performTouchInput {
                swipeRight(startX = left + width * 0.15f, endX = left + width * 0.55f, durationMillis = 350)
            }
            compose.waitForIdle()
            compose.onNodeWithTag("email-swipe-archive-regular-1").assertIsDisplayed()
            compose.onNodeWithTag("email-swipe-trash-regular-1").assertIsDisplayed()
            saveShot("07-swipe-ar-rtl-dark")
            compose.onNodeWithTag("email-avatar-regular-2").performClick()
            compose.waitForIdle()
            compose.onNodeWithContentDescription("تحديد الكل").assertIsDisplayed()
            compose.onNodeWithTag("email-batch-select-all").performClick()
            compose.waitForIdle()
            saveShot("08-batch-ar-rtl-dark")

            // 4. 200% font scale (light mode, EN) — verifies icon-only swipe adaptation and batch bar readability.
            darkMode = false
            useLanguage("en")
            localeTag = "en"
            layoutDir = LayoutDirection.Ltr
            fontScale = 2.0f
            epoch += 1L
            loadFixture()
            compose.onNodeWithTag("email-row-regular-1").performTouchInput {
                swipeLeft(startX = right * 0.85f, endX = right * 0.45f, durationMillis = 350)
            }
            compose.waitForIdle()
            saveShot("09-swipe-200-light")
            compose.onNodeWithTag("email-avatar-regular-2").performClick()
            compose.waitForIdle()
            compose.onNodeWithTag("email-batch-select-all").performClick()
            compose.waitForIdle()
            compose.onNodeWithText("3").assertIsDisplayed()
            saveShot("10-batch-200-light")
        } finally {
            useResourceConfig(originalConfig)
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        }
    }

    @Test fun fullSwipeTriggersReadAndArchiveWithoutSecondTap() {
        var readCount = 0
        var archiveCount = 0
        var trashCount = 0
        var revealed by mutableStateOf(false)
        compose.setContent {
            DMsgTheme(isDark = false) {
                Surface(color = MaterialTheme.colorScheme.page, modifier = Modifier.fillMaxSize()) {
                    val archiveAction = SwipeRowAction(
                        label = "Archive",
                        icon = Icons.Outlined.Archive,
                        testTag = "test-swipe-archive",
                        onClick = { archiveCount += 1 },
                    )
                    val trashAction = SwipeRowAction(
                        label = "Delete",
                        icon = Icons.Outlined.Delete,
                        destructive = true,
                        testTag = "test-swipe-trash",
                        onClick = { trashCount += 1 },
                    )
                    SwipeActionRow(
                        key = "row-1",
                        enabled = true,
                        revealed = revealed,
                        onRevealedChange = { revealed = it },
                        startAction = SwipeRowAction(
                            label = "Mark as read",
                            icon = Icons.Outlined.MarkEmailRead,
                            testTag = "test-swipe-read",
                            onClick = { readCount += 1 },
                        ),
                        endActions = listOf(trashAction, archiveAction),
                        endFullAction = archiveAction,
                    ) {
                        BrowseRow(
                            title = "support@google.com",
                            modifier = Modifier.testTag("test-swipe-row"),
                            leading = { Text("S") },
                            supporting = { Text("Single-line subject preview", maxLines = 1) },
                        )
                    }
                }
            }
        }
        compose.waitForIdle()
        // Right full-swipe triggers Mark as read immediately.
        compose.onNodeWithTag("test-swipe-row").performTouchInput {
            swipeRight(startX = left + width * 0.08f, endX = left + width * 0.85f, durationMillis = 260)
        }
        compose.waitUntil(5_000) { readCount == 1 }
        compose.waitForIdle()
        assertEquals(1, readCount)
        assertEquals(0, archiveCount)
        assertEquals(0, trashCount)

        // Left full-swipe triggers Archive immediately and never triggers Delete.
        compose.onNodeWithTag("test-swipe-row").performTouchInput {
            swipeLeft(startX = right * 0.92f, endX = right * 0.08f, durationMillis = 260)
        }
        compose.waitUntil(5_000) { archiveCount == 1 }
        compose.waitForIdle()
        assertEquals(1, readCount)
        assertEquals(1, archiveCount)
        assertEquals(0, trashCount)
    }
}
