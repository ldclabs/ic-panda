package net.dmsg.android

import android.graphics.Bitmap
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Cameraswitch
import androidx.compose.material.icons.outlined.FlashlightOn
import androidx.compose.material.icons.outlined.Image
import androidx.compose.material.icons.outlined.Key
import androidx.compose.material3.ButtonDefaults
import androidx.compose.material3.DropdownMenuItem
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.test.platform.app.InstrumentationRegistry
import net.dmsg.android.core.ReadState
import net.dmsg.android.ui.*
import net.dmsg.android.ui.kit.*
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import java.io.File

/**
 * Renders the component kit in light, dark and right-to-left at 200% text, checks touch targets
 * and saves screenshots to the app's external files (`kit-gallery/`) and /sdcard/Download/dmsg-kit-gallery for visual review.
 */
class KitGalleryTest {
    @get:Rule val compose = createComposeRule()

    private data class Look(val name: String, val dark: Boolean, val rtl: Boolean, val fontScale: Float)

    private val looks = listOf(
        Look("light", dark = false, rtl = false, fontScale = 1f),
        Look("dark", dark = true, rtl = false, fontScale = 1f),
        Look("rtl-200", dark = false, rtl = true, fontScale = 2f),
    )

    @Test fun readFeedbackKeepsOnlyTheCurrentRetryAction() {
        var read by mutableStateOf<ReadState<Unit>>(ReadState.Failed("UNAVAILABLE"))
        compose.setContent {
            DMsgTheme(false) { Column { ReadFeedback(read) {} } }
        }
        val action = compose.onNode(hasClickAction())
        action.assertIsEnabled()

        compose.mainClock.autoAdvance = false
        compose.runOnIdle { read = ReadState.Stale(Unit, "UNAVAILABLE") }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        action.assertIsEnabled()

        compose.runOnIdle { read = ReadState.Ready(Unit) }
        compose.mainClock.advanceTimeByFrame()
        compose.mainClock.advanceTimeByFrame()
        action.assertIsNotEnabled()

        compose.mainClock.autoAdvance = true
        action.assertDoesNotExist()
    }

    @Test fun kitRendersInEveryLookWithFullTouchTargets() {
        var look by mutableStateOf(looks.first())
        var page by mutableIntStateOf(0)
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, look.fontScale),
                LocalLayoutDirection provides if (look.rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
            ) {
                DMsgTheme(look.dark) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
                        Column(Modifier.padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(16.dp)) {
                            if (page == 0) SettingsPage(look.rtl) else BrowsePage(look.rtl)
                        }
                    }
                }
            }
        }
        val output = File(InstrumentationRegistry.getInstrumentation().targetContext.getExternalFilesDir(null), "kit-gallery")
        output.mkdirs()
        for (next in looks) for (index in 0..1) {
            compose.runOnIdle { look = next; page = index }
            compose.waitForIdle()
            val minimum = with(compose.density) { 48.dp.toPx() } - 1f
            // Chips scrolled out of the filter row have no visible bounds and are skipped.
            compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().filter { !it.boundsInRoot.isEmpty }.forEach { node ->
                val bounds = node.touchBoundsInRoot
                assertTrue("${next.name} page $index: ${node.config} touch target $bounds",
                    bounds.width >= minimum && bounds.height >= minimum)
            }
            val image = compose.onRoot().captureToImage().asAndroidBitmap()
            File(output, "${next.name}-$index.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
        }
        // scripts/android/verify.sh collects /sdcard/Download/dmsg-* as the screenshot baseline.
        val shell = InstrumentationRegistry.getInstrumentation().uiAutomation
        for (command in listOf("mkdir -p /sdcard/Download/dmsg-kit-gallery", "cp -r ${output.absolutePath}/. /sdcard/Download/dmsg-kit-gallery/")) {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(shell.executeShellCommand(command)).use { it.readBytes() }
        }
    }

    @Test fun accountSyncRowRendersStatesAcrossLooks() {
        data class SyncLook(val name: String, val dark: Boolean, val rtl: Boolean, val fontScale: Float, val section: String, val label: String)
        val variants = listOf(
            SyncLook("sync-en-light", false, false, 1f, "Sync and storage", "Account synchronization"),
            SyncLook("sync-en-dark", true, false, 1f, "Sync and storage", "Account synchronization"),
            SyncLook("sync-zh-light", false, false, 1f, "同步与存储", "账号同步"),
            SyncLook("sync-zh-dark", true, false, 1f, "同步与存储", "账号同步"),
            SyncLook("sync-ar-rtl", false, true, 1f, "المزامنة والتخزين", "مزامنة الحساب"),
            SyncLook("sync-en-200", false, false, 2f, "Sync and storage", "Account synchronization"),
        )
        var current by mutableStateOf(variants.first())
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, current.fontScale),
                LocalLayoutDirection provides if (current.rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
            ) {
                DMsgTheme(current.dark) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
                        Column(Modifier.padding(pagePadding())) {
                            SectionTitle(current.section)
                            Section(iconColor = MaterialTheme.colorScheme.secondaryContainer) {
                                ListRow(current.label, glyph = R.drawable.glyph_sync, trailing = { AccountSyncTrailing(spinning = true, pending = 2uL) }) {}
                                ListRow(current.label, glyph = R.drawable.glyph_sync, trailing = { AccountSyncTrailing(spinning = true, pending = 0uL) }) {}
                                ListRow(current.label, glyph = R.drawable.glyph_sync, trailing = { AccountSyncTrailing(spinning = false, pending = 2uL) }) {}
                                ListRow(current.label, glyph = R.drawable.glyph_sync, trailing = { AccountSyncTrailing(spinning = false, pending = 0uL) }) {}
                            }
                        }
                    }
                }
            }
        }
        val output = File(InstrumentationRegistry.getInstrumentation().targetContext.getExternalFilesDir(null), "kit-gallery")
        output.mkdirs()
        for (variant in variants) {
            compose.runOnUiThread { current = variant }
            compose.mainClock.advanceTimeBy(450)
            val minimum = with(compose.density) { 48.dp.toPx() } - 1f
            compose.onAllNodes(hasClickAction()).fetchSemanticsNodes().forEach { node ->
                val bounds = node.touchBoundsInRoot
                assertTrue("${variant.name}: touch target $bounds", bounds.width >= minimum && bounds.height >= minimum)
            }
            val image = compose.onRoot().captureToImage().asAndroidBitmap()
            File(output, "${variant.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            image.recycle()
        }
        val shell = InstrumentationRegistry.getInstrumentation().uiAutomation
        for (command in listOf("mkdir -p /sdcard/Download/dmsg-kit-gallery", "cp -r ${output.absolutePath}/. /sdcard/Download/dmsg-kit-gallery/")) {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(shell.executeShellCommand(command)).use { it.readBytes() }
        }
    }

    @Test fun cloudStorageHighlightRendersAcrossLooks() {
        data class StorageLook(val name: String, val dark: Boolean, val rtl: Boolean, val fontScale: Float, val title: String)
        val variants = listOf(
            StorageLook("storage-en-light", false, false, 1f, "Account cloud storage"),
            StorageLook("storage-en-dark", true, false, 1f, "Account cloud storage"),
            StorageLook("storage-zh-light", false, false, 1f, "账户云端存储"),
            StorageLook("storage-zh-dark", true, false, 1f, "账户云端存储"),
            StorageLook("storage-ar-rtl", false, true, 1f, "التخزين السحابي للحساب"),
            StorageLook("storage-en-200", false, false, 2f, "Account cloud storage"),
        )
        val mib = 1024uL * 1024uL
        val used = 5_347_737uL
        val limit = 256uL * mib
        var current by mutableStateOf(variants.first())
        compose.mainClock.autoAdvance = false
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, current.fontScale),
                LocalLayoutDirection provides if (current.rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
            ) {
                DMsgTheme(current.dark) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
                        Column(Modifier.padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                            DetailCard {
                                CloudStorageHighlightBlock(
                                    title = current.title,
                                    used = used,
                                    remaining = limit - used,
                                    limit = limit,
                                    testTagPrefix = "gallery-storage",
                                )
                            }
                            DetailCard {
                                CloudStorageHighlightBlock(
                                    title = current.title,
                                    used = limit + 10uL * mib,
                                    remaining = 0uL,
                                    limit = limit,
                                    testTagPrefix = "gallery-storage-over",
                                )
                            }
                        }
                    }
                }
            }
        }
        val output = File(InstrumentationRegistry.getInstrumentation().targetContext.getExternalFilesDir(null), "kit-gallery")
        output.mkdirs()
        for (variant in variants) {
            compose.runOnUiThread { current = variant }
            compose.mainClock.advanceTimeBy(450)
            val image = compose.onRoot().captureToImage().asAndroidBitmap()
            File(output, "${variant.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            image.recycle()
        }
        val shell = InstrumentationRegistry.getInstrumentation().uiAutomation
        for (command in listOf("mkdir -p /sdcard/Download/dmsg-kit-gallery", "cp -r ${output.absolutePath}/. /sdcard/Download/dmsg-kit-gallery/")) {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(shell.executeShellCommand(command)).use { it.readBytes() }
        }
    }

    @Test fun qrScannerViewfinderRendersAcrossLooks() {
        data class QrLook(
            val name: String,
            val dark: Boolean,
            val rtl: Boolean,
            val fontScale: Float,
            val title: String,
            val notice: String,
            val guidance: String,
            val readImage: String,
            val pasteText: String,
        )
        val variants = listOf(
            QrLook("qr-en-light", false, false, 1f, "Scan a QR code", "Scanned input stays in this draft until you review and save it.", "Place the QR code inside the frame.", "Read from an image", "Use pasted text"),
            QrLook("qr-en-dark", true, false, 1f, "Scan a QR code", "Scanned input stays in this draft until you review and save it.", "Place the QR code inside the frame.", "Read from an image", "Use pasted text"),
            QrLook("qr-zh-light", false, false, 1f, "扫描二维码", "扫描内容会留在草稿中，核对并保存后才会生效。", "将二维码放入框内。", "从图片读取", "使用粘贴文本"),
            QrLook("qr-zh-dark", true, false, 1f, "扫描二维码", "扫描内容会留在草稿中，核对并保存后才会生效。", "将二维码放入框内。", "从图片读取", "使用粘贴文本"),
            QrLook("qr-ar-rtl", false, true, 1f, "مسح رمز QR", "يبقى الإدخال الممسوح في هذه المسودة حتى تراجعه وتحفظه.", "ضع رمز QR داخل الإطار.", "القراءة من صورة", "استخدام النص الملصق"),
            QrLook("qr-en-200", false, false, 2f, "Scan a QR code", "Scanned input stays in this draft until you review and save it.", "Place the QR code inside the frame.", "Read from an image", "Use pasted text"),
        )
        var current by mutableStateOf(variants.first())
        compose.setContent {
            val density = LocalDensity.current
            CompositionLocalProvider(
                LocalDensity provides Density(density.density, current.fontScale),
                LocalLayoutDirection provides if (current.rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
            ) {
                DMsgTheme(current.dark) {
                    Surface(Modifier.fillMaxSize(), color = MaterialTheme.colorScheme.page) {
                        Column(Modifier.fillMaxSize()) {
                            Row(
                                Modifier.fillMaxWidth().padding(horizontal = pageMargin(), vertical = 12.dp),
                                verticalAlignment = Alignment.CenterVertically,
                            ) {
                                Text(current.title, Modifier.weight(1f), style = MaterialTheme.typography.titleLarge)
                                IconButton(onClick = {}) { Icon(Icons.Outlined.FlashlightOn, null) }
                                IconButton(onClick = {}) { Icon(Icons.Outlined.Cameraswitch, null) }
                            }
                            Column(Modifier.weight(1f).fillMaxWidth().padding(pagePadding()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
                                Notice(current.notice)
                                Surface(
                                    Modifier.fillMaxWidth().weight(1f),
                                    shape = MaterialTheme.shapes.large,
                                    color = MaterialTheme.colorScheme.secondaryContainer,
                                ) {
                                    QrViewfinderOverlay(Modifier.fillMaxSize())
                                }
                                Text(
                                    current.guidance,
                                    modifier = Modifier.fillMaxWidth(),
                                    style = MaterialTheme.typography.bodyMedium,
                                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                                    textAlign = TextAlign.Center,
                                )
                            }
                            BottomActionBar {
                                OutlinedButton(onClick = {}, modifier = Modifier.fillMaxWidth()) {
                                    Icon(Icons.Outlined.Image, null); Spacer(Modifier.width(8.dp)); Text(current.readImage)
                                }
                                TextButton(onClick = {}, modifier = Modifier.fillMaxWidth()) { Text(current.pasteText) }
                            }
                        }
                    }
                }
            }
        }
        val output = File(InstrumentationRegistry.getInstrumentation().targetContext.getExternalFilesDir(null), "kit-gallery")
        output.mkdirs()
        for (variant in variants) {
            compose.runOnIdle { current = variant }
            compose.waitForIdle()
            val image = compose.onRoot().captureToImage().asAndroidBitmap()
            File(output, "${variant.name}.png").outputStream().use { image.compress(Bitmap.CompressFormat.PNG, 100, it) }
            image.recycle()
        }
        val shell = InstrumentationRegistry.getInstrumentation().uiAutomation
        for (command in listOf("mkdir -p /sdcard/Download/dmsg-kit-gallery", "cp -r ${output.absolutePath}/. /sdcard/Download/dmsg-kit-gallery/")) {
            android.os.ParcelFileDescriptor.AutoCloseInputStream(shell.executeShellCommand(command)).use { it.readBytes() }
        }
    }

    @Composable private fun SettingsPage(rtl: Boolean) {
        var toggled by remember { mutableStateOf(true) }
        var checked by remember { mutableStateOf(false) }
        var radio by remember { mutableIntStateOf(0) }
        Section(title = if (rtl) "الأمان" else "Security", footer = if (rtl) "يبقى المحتوى المشفّر على هذا الجهاز." else "Encrypted content stays on this device.") {
            ListRow(if (rtl) "الأجهزة" else "Devices", glyph = R.drawable.glyph_device, value = "3") {}
            ListRow(if (rtl) "الاسترداد" else "Recovery", glyph = R.drawable.glyph_recovery,
                supporting = if (rtl) "مفتاحا استرداد" else "Two recovery keys") {}
            ListRow(if (rtl) "كلمات المرور" else "Passwords", icon = Icons.Outlined.Key) {}
            ListRow(if (rtl) "الموافقات" else "Approvals", glyph = R.drawable.glyph_approvals, trailing = { CountBadge(12) { it.toString() } }) {}
            CodeRow("SHA-256", "7ff80e0924f1a71ca4c98d7deb0ee606") {}
            SettingToggle(if (rtl) "المزامنة في الخلفية" else "Background sync", toggled, { toggled = it })
            SelectionRow(if (rtl) "نسخة مستقلة" else "Independent copy", checked) { checked = it }
            RadioChoiceRow(if (rtl) "الأحدث" else "Newest", radio == 0) { radio = 0 }
            RadioChoiceRow(if (rtl) "الاسم" else "Name", radio == 1) { radio = 1 }
        }
        Notice(if (rtl) "تمت المزامنة قبل ٣ دقائق." else "Synchronized 3 minutes ago.")
        Notice(if (rtl) "تعذّر الوصول إلى الخدمة." else "The service is unavailable.", warning = true) {
            TextButton(onClick = {}, colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onErrorContainer)) { Text(if (rtl) "إعادة المحاولة" else "Try again") }
        }
        CopyButton(if (rtl) "نسخ معرّف الجهاز" else "Copy device ID", outlined = true) {}
    }

    @Composable private fun BrowsePage(rtl: Boolean) {
        var scope by remember { mutableIntStateOf(0) }
        var favorites by remember { mutableStateOf(false) }
        var sort by remember { mutableStateOf("title") }
        BrowseScopes(trailing = { SortMenu(sort, listOf("title" to R.string.text_title_4c18fa6, "updated" to R.string.text_updated_9306ca8)) { sort = it } }) {
            BrowseChoice(if (rtl) "الكل" else "All", scope == 0) { scope = 0 }
            BrowseChoice(if (rtl) "المفضلة" else "Favorites", favorites, toggle = true) { favorites = !favorites }
            BrowseChoice(if (rtl) "كلمات المرور" else "Passwords", scope == 1) { scope = 1 }
            BrowseChoice(if (rtl) "الملاحظات" else "Notes", scope == 2) { scope = 2 }
            MenuChoice(if (rtl) "النوع" else "Type", scope == 3) { close -> DropdownMenuItem(text = { Text("SSH") }, onClick = { close(); scope = 3 }) }
        }
        listOf("login" to "Studio account", "note" to "Project notebook", "ssh" to "Build server").forEach { (kind, title) ->
            BrowseRow(title, Modifier, leading = { BrowseIcon(vaultGlyph(kind)) }) { Text("demo@example.test") }
        }
        SkeletonRows(count = 2)
        EmptyState(if (rtl) "لا توجد عناصر" else "No items yet", glyph = R.drawable.glyph_vault,
            detail = if (rtl) "أضف أول عنصر." else "Add the first item.")
    }
}
