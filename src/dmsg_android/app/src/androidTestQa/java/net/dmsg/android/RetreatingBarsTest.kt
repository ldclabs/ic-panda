package net.dmsg.android

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.height
import net.dmsg.android.ui.*
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Before
import org.junit.Rule
import org.junit.Test

class RetreatingBarsTest {
    @get:Rule val compose = createComposeRule()
    private var rows by mutableIntStateOf(80)
    private var busy by mutableStateOf(false)
    private val search get() = compose.onNodeWithTag("browse-search-entry")
    private val list get() = compose.onNodeWithTag("list")
    private fun height() = list.getUnclippedBoundsInRoot().height

    /** Rests before lifting, so the list moves by the finger alone. */
    private fun drag(distance: Float) {
        list.performTouchInput {
            down(center)
            repeat(16) { moveBy(Offset(0f, distance.dp.toPx() / 16)) }
            advanceEventTime(300)
            move()
            up()
        }
        compose.waitForIdle()
    }

    @Before fun show() = compose.setContent { DMsgTheme(false) {
        val bars = remember { RetreatingBars() }
        Scaffold(bottomBar = { Box(Modifier.retreatsDown(bars, WindowInsets.navigationBars)) { WorkspaceNavigationBar(workspaceDestinations, "vault", {}) } }) { padding ->
            CompositionLocalProvider(LocalBrowseChrome provides BrowseChrome(null, bars) {}) { WorkspaceBody(padding) {
                val state = rememberLazyListState()
                WorkspaceBrowser("Vault", "", {}, "Search", state, busy, actions = {}) {
                    LazyColumn(Modifier.fillMaxSize().testTag("list"), state) { items(rows) { Text("Row $it", Modifier.fillMaxWidth().height(56.dp)) } }
                }
            } }
        }
    } }

    @Test fun barsGiveTheirRoomToALongListAndComeBack() {
        val before = height()
        val top = compose.onNodeWithText("Row 5").getUnclippedBoundsInRoot().top
        drag(-160f)
        search.assertIsNotDisplayed()
        assertTrue("The list takes the room of both bars", height() > before + 100.dp)
        // The rows follow the finger: what the search bar gave up is not scrolled a second time.
        val moved = top - compose.onNodeWithText("Row 5").getUnclippedBoundsInRoot().top
        assertTrue("Rows moved by $moved", moved in 120.dp..161.dp)
        drag(60f)
        search.assertIsDisplayed()
        assertEquals(before, height())
    }

    @Test fun theLastRowShowsWithoutTheBars() {
        repeat(16) { drag(-300f) }
        search.assertIsNotDisplayed()
        compose.onNodeWithText("Row 79").assertIsDisplayed()
    }

    @Test fun aShortMoveSettlesBackAtTheTop() {
        val before = height()
        drag(-50f)
        search.assertIsDisplayed()
        assertEquals(before, height())
    }

    @Test fun shortListsKeepTheBars() {
        rows = 14
        compose.waitForIdle()
        val before = height()
        drag(-200f)
        search.assertIsDisplayed()
        assertEquals(before, height())
    }

    @Test fun barsReturnForASelectionAndForAListThatEmpties() {
        val before = height()
        drag(-300f)
        search.assertIsNotDisplayed()
        busy = true
        compose.waitForIdle()
        search.assertIsDisplayed()
        busy = false
        drag(-300f)
        search.assertIsNotDisplayed()
        rows = 2
        compose.waitForIdle()
        search.assertIsDisplayed()
        assertEquals(before, height())
    }
}
