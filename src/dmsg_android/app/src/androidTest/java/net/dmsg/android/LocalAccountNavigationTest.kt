package net.dmsg.android

import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.test.platform.app.InstrumentationRegistry
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.runBlocking
import kotlinx.coroutines.withContext
import net.dmsg.android.core.ClientController
import net.dmsg.android.core.Route
import net.dmsg.android.core.LOCAL_ACCOUNT
import net.dmsg.android.ui.DMsgApp
import net.dmsg.core.MobileEngine
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import java.io.File
import java.util.UUID

class LocalAccountNavigationTest {
    @get:Rule val compose = createComposeRule()

    @Test fun promotionalMembershipDisplaysItsTermAndNoAutomaticCharge() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val client = ClientController(app)
        try {
            compose.setContent { net.dmsg.android.ui.MembershipScreen(client) }
            compose.runOnIdle {
                val store = client.membership.plan
                val expiry = System.currentTimeMillis() + 30L * 86400000
                val result = net.dmsg.android.core.parseMembershipPlan(kotlinx.serialization.json.Json.parseToJsonElement(
                    """{"plan":"Plus","source":"Active","eligibility":"Eligible","lease_until_ms":$expiry,"limits":{"storage_bytes":1073741824,"active_channels":10,"monthly_execution_units":10,"active_devices":3},"current":{"contract":"${"ab".repeat(32)}","method":"Promo","ends_at_ms":$expiry}}"""
                ))
                store.accept(store.begin(), result)
            }
            compose.onNodeWithText(app.getString(R.string.promo_granted)).performScrollTo().assertIsDisplayed()
            compose.onNodeWithText(app.getString(R.string.promo_no_charge)).performScrollTo().assertIsDisplayed()
        } finally {
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
        }
    }

    @Test fun nearbyDiscoveryFollowsTheReceiveScreen() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val directory = File(net.dmsg.android.platform.PrivateFiles(app).workspace, "nearby-ui-" + UUID.randomUUID())
        val client = ClientController(app) { paths, platform ->
            MobileEngine.open(directory.path, paths.staging.path, OfflineAccountTest.FixtureHardware(platform))
        }
        // Live DNS-SD verification is enabled only on the disposable network test emulator.
        val checkNetwork = InstrumentationRegistry.getArguments().getString("nearbyBrowse") == "1"
        val records = java.util.concurrent.ConcurrentHashMap<String, Set<String>>()
        val latest = kotlinx.coroutines.flow.MutableStateFlow(emptyList<net.dmsg.core.DiscoveredPeer>())
        val browser = if (checkNetwork) net.dmsg.android.platform.DeviceDiscovery(app).browseNearby({ peers ->
            latest.value = peers
            peers.groupBy { it.pkHint }.forEach { (hint, routes) ->
                records.merge(hint, routes.map { it.advert }.toSet()) { old, new -> old + new }
            }
        }, {}) else null
        try {
            compose.runOnUiThread { client.start() }
            compose.setContent { DMsgApp(client, {}, {}, { _, _ -> }) }
            compose.waitUntil(15_000) { client.state.value.session?.state == "logged_out" && !client.state.value.busy }
            compose.runOnIdle { client.openLocal() }
            compose.waitUntil(15_000) { client.state.value.unlocked }
            compose.runOnIdle { client.setNearbyDiscovery(false); client.navigation.push(Route("nearby-receive")) }
            fun waitForDiscovery(want: Boolean) = compose.waitUntil(15_000) {
                val receive = client.nearby.status.value?.receive
                receive?.active == true && receive.discoverable == want && !client.state.value.working("nearby:receive:start")
            }
            fun reopen() {
                compose.runOnIdle { client.navigation.back() }
                compose.waitUntil(10_000) { client.nearby.status.value?.receive?.active != true }
                compose.runOnIdle { client.navigation.push(Route("nearby-receive")) }
            }
            val toggle = compose.onNode(isToggleable())
            waitForDiscovery(false)
            toggle.performScrollTo().assertIsOff().performClick()
            waitForDiscovery(true)
            val previous = client.nearby.status.value!!.receive!!
            if (checkNetwork) compose.waitUntil(15_000) { latest.value.any { it.pkHint == previous.pkHint } }
            reopen()
            waitForDiscovery(true)
            val current = client.nearby.status.value!!.receive!!
            assertNotEquals(previous.advert, current.advert)
            if (checkNetwork) {
                compose.waitUntil(15_000) { latest.value.none { it.pkHint == previous.pkHint } && latest.value.any { it.pkHint == current.pkHint } }
                assertEquals(setOf(previous.advert), records[previous.pkHint])
                assertEquals(setOf(current.advert), records[current.pkHint])
            }
            toggle.performScrollTo().assertIsOn()
            val shot = InstrumentationRegistry.getArguments().getString("nearbyScreenshot")
            if (shot != null) {
                val image = InstrumentationRegistry.getInstrumentation().uiAutomation.takeScreenshot()
                File(app.getExternalFilesDir(null), "nearby-receive.png").outputStream().use {
                    image.compress(android.graphics.Bitmap.CompressFormat.PNG, 100, it)
                }
                image.recycle()
            }
            toggle.performClick()
            waitForDiscovery(false)
            reopen()
            waitForDiscovery(false)
            toggle.performScrollTo().assertIsOff()
            compose.runOnIdle { client.navigation.back() }
            compose.waitUntil(10_000) { client.nearby.status.value?.receive?.active != true }
        } finally {
            browser?.close()
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
            directory.deleteRecursively()
        }
    }

    @Test fun localWorkspaceSurvivesLockAndSigningInToAnotherAccount() {
        val app = InstrumentationRegistry.getInstrumentation().targetContext.applicationContext as DMsgApplication
        val directory = File(net.dmsg.android.platform.PrivateFiles(app).workspace, "local-ui-" + UUID.randomUUID())
        val client = ClientController(app) { paths, platform ->
            MobileEngine.open(directory.path, paths.staging.path, OfflineAccountTest.FixtureHardware(platform))
        }
        try {
            compose.runOnUiThread { client.start() }
            compose.setContent { DMsgApp(client, {}, {}, { _, _ -> }) }
            compose.waitUntil(15_000) { client.state.value.session?.state == "logged_out" && !client.state.value.busy && !client.state.value.concealed }
            compose.onNodeWithText("Open an existing account").performScrollTo().performClick()
            compose.waitUntil(10_000) { client.joiningAccount.value && compose.onAllNodesWithText("Scan invitation").fetchSemanticsNodes().isNotEmpty() }
            compose.onNodeWithText("Scan invitation").performScrollTo().assertIsDisplayed()
            compose.onNodeWithText("Review").assertIsNotEnabled()
            compose.runOnIdle { client.showError("UNAVAILABLE") }
            val unavailable = app.getString(R.string.text_the_service_is_unavailable_local_content_is_still_kept_551ab6a)
            compose.onNodeWithText(unavailable).assertIsDisplayed()
            compose.onNodeWithContentDescription("Close").performClick()
            compose.waitUntil(5_000) { !client.joiningAccount.value }
            compose.onNodeWithTag("access.local").performClick()
            compose.waitUntil(15_000) { client.state.value.unlocked }
            compose.runOnIdle { client.navigation.open("account") }
            compose.onNodeWithText("Lock workspace").performClick()
            compose.waitUntil(15_000) { client.state.value.session?.state == "locked" && !client.state.value.busy }
            assertEquals(LOCAL_ACCOUNT, client.state.value.session?.account)
            compose.onNodeWithText(LOCAL_ACCOUNT).assertHasClickAction().performClick()
            compose.waitUntil(15_000) { client.state.value.unlocked }
            assertEquals(LOCAL_ACCOUNT, client.state.value.session?.account)
            compose.onNodeWithText("Switch account").performClick()
            compose.onNodeWithText("Sign in to another account").performClick()
            compose.waitUntil(15_000) { client.state.value.session?.state == "logged_out" && !client.state.value.busy }
            compose.onNodeWithText("Use a login already linked to the account you want to open.").assertExists()
            compose.onNodeWithText("Sign in with Internet Identity").assertExists()
            compose.onNodeWithText("Cancel").performClick()
            compose.onNodeWithText("Saved accounts").performScrollTo().performClick()
            compose.onNodeWithText("Local account").performClick()
            compose.waitUntil(15_000) { client.state.value.session?.account == LOCAL_ACCOUNT && !client.state.value.busy }
            compose.onNodeWithText("Unlock workspace").performClick()
            compose.waitUntil(15_000) { client.state.value.unlocked }
            compose.runOnIdle { assertEquals(listOf(Route("account")), client.navigation.state.value.stack) }
            compose.onNodeWithText("Switch account").assertHasClickAction()
            compose.onNodeWithContentDescription("Back").assertDoesNotExist()
        } finally {
            runBlocking { withContext(Dispatchers.Main.immediate) { client.shutdown() } }
            directory.deleteRecursively()
        }
    }
}
