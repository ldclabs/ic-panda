package net.dmsg.android

import android.content.res.Configuration
import android.graphics.Bitmap
import android.os.LocaleList
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.asAndroidBitmap
import androidx.compose.ui.platform.LocalConfiguration
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.LocalResources
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import net.dmsg.android.core.*
import net.dmsg.android.platform.AppLanguage
import net.dmsg.android.ui.DMsgTheme
import net.dmsg.android.ui.PlayPurchaseContent
import net.dmsg.android.ui.page
import net.dmsg.android.ui.kit.DetailCard
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.runner.RunWith
import java.io.File
import java.util.Locale

/** Presentation fixtures only. No Play account, SDK payment or entitlement is created. */
@RunWith(AndroidJUnit4::class)
class PlayPurchaseUiTest {
    @get:Rule val compose = createComposeRule()
    private val offer = PlayOffer(PlaySelection("example.plus","annual",null,PlayKind.SUBSCRIPTION,"Plus",null,true),"Sample annual subscription","Sample price for UI validation only.",listOf(PlayPricePhase("€12.00","P1Y",0,true)),System.currentTimeMillis())
    private fun capture(name: String, tag: String? = null) {
        compose.waitForIdle()
        val instrumentation = InstrumentationRegistry.getInstrumentation()
        val node = if (tag != null) compose.onNodeWithTag(tag) else compose.onRoot()
        val bitmap = node.captureToImage().asAndroidBitmap()
        val file = File(File(instrumentation.targetContext.getExternalFilesDir(null), "play-qa").apply { mkdirs() }, "$name.png")
        try {
            file.outputStream().use { check(bitmap.compress(Bitmap.CompressFormat.PNG, 100, it)) }
        } finally {
            bitmap.recycle()
        }
        // The app directory is removed when the connected test uninstalls the app. Copy as the shell user,
        // like the other QA screenshots, so later runs can overwrite the pullable copy.
        shell(instrumentation, "mkdir -p /sdcard/Download/dmsg-play-qa")
        shell(instrumentation, "cp " + file.absolutePath + " /sdcard/Download/dmsg-play-qa/$name.png")
    }
    private fun shell(instrumentation: android.app.Instrumentation, command: String) {
        android.os.ParcelFileDescriptor.AutoCloseInputStream(instrumentation.uiAutomation.executeShellCommand(command)).use { it.readBytes() }
    }
    /** The review sheet is a separate dialog window; wait for it instead of relying on disabled system animations. */
    private fun awaitReviewSheet() {
        compose.waitUntil(5_000) { runCatching { compose.onNodeWithTag("play-review").assertIsDisplayed() }.isSuccess }
    }
    @Test fun reviewShowsActualOfferPhasesAndCannotDoubleStartWhilePreparing() {
        var view by mutableStateOf(PurchaseView(beneficiary="040g2081040g2081040g",offers=listOf(offer),canBuy=true))
        var purchases=0
        compose.setContent { DMsgTheme(false) { Surface { Column(Modifier.safeDrawingPadding().padding(20.dp).verticalScroll(rememberScrollState())) {
            Text("UI fixture · no payment")
            PlayPurchaseContent(view,null,true,{view=view.copy(selected=it)},{},{},{view=view.copy(selected=null)}, {purchases++;view=view.copy(phase=PurchasePhase.PREPARING)}, {},{})
        } } } }
        compose.onNodeWithTag("play-offer-${offer.selection.id}").performScrollTo().performClick()
        awaitReviewSheet()
        compose.onNodeWithText("040g2081040g2081040g").assertExists()
        compose.onNodeWithText("Each year").performScrollTo().assertIsDisplayed()
        compose.runOnIdle { view = view.copy(beneficiary = null) }
        compose.onNodeWithTag("play-buy").assertIsNotEnabled()
        compose.runOnIdle { view = view.copy(beneficiary = "040g2081040g2081040g", cancelled = true) }
        compose.onNodeWithText("Cancelled").assertExists()
        compose.onNodeWithTag("play-buy").performScrollTo().assertIsEnabled()
        capture("qa-play-review", "play-review")
        compose.onNodeWithTag("play-buy").performClick()
        compose.onNodeWithTag("play-buy").assertIsNotEnabled()
        compose.onNodeWithText("1 · Preparing your purchase").assertExists()
        compose.runOnIdle { assertEquals(1,purchases);view=view.copy(phase=PurchasePhase.FAILED,error="PLAY_SERVICE_UNAVAILABLE",canBuy=false) }
        compose.onNodeWithText("Check the original purchase").performScrollTo().assertIsDisplayed()
        capture("qa-play-recovery", "play-review")
        compose.onNodeWithText("Close").performClick()
        compose.onNodeWithTag("play-review").assertDoesNotExist()
    }
    @Test fun pendingDeliveryBlocksAnotherPurchaseAndShowsScheduledChangeWithoutEarlyTierChange() {
        val receipt=PlayReceipt("11".repeat(32),"example.plus",PlayKind.SUBSCRIPTION,"Test","Pending",null,false,true,false,"example.pro",null)
        var attempts=0
        var view by mutableStateOf(PurchaseView(PurchasePhase.PENDING,offers=listOf(offer),receipts=listOf(receipt),pending=1,canBuy=true,selected=offer))
        compose.setContent { DMsgTheme(true) { Surface { Column(Modifier.safeDrawingPadding().padding(20.dp).verticalScroll(rememberScrollState())) {
            Text("UI fixture · no payment")
            PlayPurchaseContent(view,null,true,{},{},{},{view=view.copy(selected=null)},{attempts++},{},{})
        } } } }
        awaitReviewSheet()
        compose.onNodeWithTag("play-buy").performScrollTo().assertIsNotEnabled()
        capture("qa-play-pending", "play-review")
        compose.onNodeWithText("Close").performScrollTo().performClick()
        compose.onNodeWithText("Test purchase").performScrollTo().assertIsDisplayed()
        compose.onNodeWithText("A change is scheduled for the next term. Current benefits remain until then.").performScrollTo().assertIsDisplayed()
        compose.runOnIdle { assertEquals(0,attempts) }
    }
    @Test fun managementLinkFallsBackToSubscriptionsCenterWhenProductIsUnknown() {
        val center = "https://play.google.com/store/account/subscriptions"
        val pkg = "net.dmsg.android"
        val now = 100uL
        val receipt = PlayReceipt("11".repeat(32), "example.pro", PlayKind.SUBSCRIPTION, "Production",
            "Active", now + 1uL, true, false, false, null, null)
        assertEquals("$center?sku=example.pro&package=$pkg", playManagementUri(pkg, listOf(receipt), now).toString())
        assertEquals(center, playManagementUri(pkg, emptyList(), now).toString())
        assertEquals(center, playManagementUri(pkg, listOf(receipt.copy(delivered = false)), now).toString())
        assertEquals(center, playManagementUri(pkg, listOf(receipt), now + 1uL).toString())
        for (state in listOf("OnHold", "Paused")) {
            assertEquals("$center?sku=example.pro&package=$pkg", playManagementUri(pkg, listOf(receipt.copy(state = state, expires = now - 1uL)), now).toString())
        }
        assertEquals(center, playManagementUri(pkg, listOf(receipt.copy(state = "Expired")), now).toString())
        assertEquals(center, playManagementUri(pkg, listOf(receipt, receipt.copy(tokenHash = "22".repeat(32), state = "OnHold")), now).toString())
    }

    @Test fun currentPlanAndExternalPlanCardsDisableInvalidSelection() {
        val appResources = AppLanguage.context().resources
        val originalConfig = Configuration(appResources.configuration)
        val originalDefaultLocale = Locale.getDefault()
        @Suppress("DEPRECATION")
        fun useResourceConfig(config: Configuration) {
            appResources.updateConfiguration(config, appResources.displayMetrics)
        }
        fun useLanguage(tag: String) {
            val locale = Locale.forLanguageTag(tag)
            Locale.setDefault(locale)
            useResourceConfig(Configuration(originalConfig).apply { setLocales(LocaleList(locale)) })
        }
        val now = System.currentTimeMillis().toULong()
        val limits = PlanLimits(1_073_741_824uL, 100uL, 100uL, 3uL, 3uL)
        val proOffer = PlayOffer(PlaySelection("example.pro","annual",null,PlayKind.SUBSCRIPTION,"Pro",null,true),"Sample Pro","Pro plan.",listOf(PlayPricePhase("$49.99","P1Y",0,true)),now.toLong())
        val catalog = MembershipCatalog(listOf(
            PlanBenefit("Free", PlanLimits(268_435_456uL, 10uL, 10uL, 2uL, 1uL), 104_857_600uL, 0uL, 0uL),
            PlanBenefit("Plus", limits, 104_857_600uL, 10uL, 1uL),
            PlanBenefit("Pro", PlanLimits(10_737_418_240uL, 1000uL, 1000uL, 5uL, 5uL), 104_857_600uL, 50uL, 3uL),
            PlanBenefit("Max", PlanLimits(107_374_182_400uL, 10000uL, 10000uL, 10uL, 10uL), 1_048_576_000uL, 200uL, 10uL),
        ), null)
        val playPlus = MembershipPlan("Plus", "Active", "Eligible", now + 3_600_000uL, limits, MembershipTerm(now + 86_400_000uL, "GooglePlay", "Production", "11".repeat(32)))
        val externalPlus = playPlus.copy(term = MembershipTerm(now + 86_400_000uL, "AppStore", "Production", "22".repeat(32)))
        var plan by mutableStateOf<ReadState<MembershipPlan>>(ReadState.Ready(playPlus))
        var dark by mutableStateOf(false)
        var localeTag by mutableStateOf("en")
        var rtl by mutableStateOf(false)
        var fontScale by mutableFloatStateOf(1f)
        val view = PurchaseView(beneficiary="040g2081040g2081040g", offers=listOf(offer, proOffer), canBuy=true)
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
                val density = LocalDensity.current
                CompositionLocalProvider(
                    LocalContext provides localized,
                    LocalResources provides localized.resources,
                    LocalConfiguration provides cfg,
                    LocalDensity provides Density(density.density, fontScale),
                    LocalLayoutDirection provides if (rtl) LayoutDirection.Rtl else LayoutDirection.Ltr,
                ) {
                    DMsgTheme(dark) {
                        Surface(color = MaterialTheme.colorScheme.page, modifier = Modifier.fillMaxSize()) {
                            Column(Modifier.safeDrawingPadding().padding(16.dp).verticalScroll(rememberScrollState())) {
                                DetailCard { PlayPurchaseContent(view, plan.verifiedPlan(now), true, {}, {}, {}, {}, {}, {}, {},
                                    catalog = catalog, hasPlayTerm = plan.valueOrNull()?.term?.method == "GooglePlay") }
                            }
                        }
                    }
                }
            }
            compose.onNodeWithTag("play-offer-${offer.selection.id}").assertIsNotEnabled()
            compose.onNodeWithTag("play-offer-${proOffer.selection.id}").assertIsEnabled()
            capture("qa-play-current-light")
            compose.runOnIdle { dark = true }
            capture("qa-play-current-dark")
            compose.runOnIdle { dark = false; useLanguage("zh-Hans"); localeTag = "zh-Hans" }
            compose.onNodeWithText("当前套餐").assertIsDisplayed()
            capture("qa-play-current-zh")
            compose.runOnIdle { useLanguage("ar"); localeTag = "ar"; rtl = true; fontScale = 2f }
            compose.onNodeWithText("الخطة الحالية").assertIsDisplayed()
            capture("qa-play-current-ar-200")
            compose.runOnIdle { useLanguage("en"); localeTag = "en"; rtl = false; fontScale = 1f; plan = ReadState.Ready(externalPlus) }
            compose.onNodeWithTag("play-external-plan").assertIsDisplayed()
            compose.onNodeWithTag("play-offer-${offer.selection.id}").assertIsNotEnabled()
            compose.onNodeWithTag("play-offer-${proOffer.selection.id}").assertIsNotEnabled()
            capture("qa-play-external-light")
            compose.runOnIdle { plan = ReadState.Stale(externalPlus, "MEMBERSHIP_STALE") }
            compose.onNodeWithTag("play-external-plan").assertDoesNotExist()
            compose.onNodeWithTag("play-offer-${offer.selection.id}").assertIsEnabled()
            compose.runOnIdle { plan = ReadState.Stale(playPlus, "MEMBERSHIP_STALE") }
            compose.onNodeWithTag("play-offer-${offer.selection.id}").assertIsEnabled()
            compose.onNodeWithTag("play-manage").performScrollTo().assertIsEnabled()
        } finally {
            Locale.setDefault(originalDefaultLocale)
            useResourceConfig(originalConfig)
        }
    }
}
