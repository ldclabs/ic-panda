package net.dmsg.android.ui

import android.view.accessibility.AccessibilityManager
import androidx.compose.animation.core.animate
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clipToBounds
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.input.nestedscroll.NestedScrollConnection
import androidx.compose.ui.input.nestedscroll.NestedScrollSource
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.layout.layout
import androidx.compose.ui.platform.LocalContext
import kotlin.math.roundToInt
import kotlinx.coroutines.flow.collectLatest

/**
 * A phone list's search bar and the navigation bar, which follow the finger off the screen while the
 * list scrolls down and return as soon as it scrolls up. The page's own bars and its list share one
 * instance, kept by [ScreenChrome], so a page comes back from a detail the way it was left.
 */
@Stable internal class RetreatingBars {
    /** 0 while the bars are in place, 1 once they are gone. */
    var away by mutableFloatStateOf(0f)
        private set
    var searchHeight = 0

    /** Takes the search bar's height out of the scroll, so the rows stay under the finger while the bars move. */
    fun follow(list: LazyListState) = object : NestedScrollConnection {
        override fun onPreScroll(available: Offset, source: NestedScrollSource): Offset {
            val before = away
            if (searchHeight == 0 || before == 0f && available.y < 0 && !list.outgrowsTheBars()) return Offset.Zero
            away = (before - available.y / searchHeight).coerceIn(0f, 1f)
            return Offset(0f, (before - away) * searchHeight)
        }
    }

    /** Finishes a half-way move once the list rests. At its top the bars are always in place. */
    suspend fun settle(list: LazyListState) {
        snapshotFlow { list.isScrollInProgress to (list.firstVisibleItemIndex == 0 && list.firstVisibleItemScrollOffset == 0) }
            .collectLatest { (scrolling, top) -> if (!scrolling) move(if (top || away < 0.5f) 0f else 1f) }
    }

    suspend fun show() = move(0f)

    private suspend fun move(target: Float) {
        if (away != target) animate(away, target, animationSpec = Motion.spatial()) { value, _ -> away = value.coerceIn(0f, 1f) }
    }
}

/** Short lists keep the bars: their last rows would fit once the bars left, and hide again when the bars return. */
private fun LazyListState.outgrowsTheBars(): Boolean {
    val rows = layoutInfo.visibleItemsInfo
    return rows.isNotEmpty() && rows.sumOf { it.size } / rows.size * layoutInfo.totalItemsCount > layoutInfo.viewportSize.height * 3 / 2
}

/** Lets [list] move the [bars] while [enabled]; otherwise they return and stay. */
@Composable internal fun Modifier.moves(bars: RetreatingBars, list: LazyListState, enabled: Boolean): Modifier {
    val moving = enabled && !touchExploration()
    val connection = remember(bars, list) { bars.follow(list) }
    LaunchedEffect(bars, list, moving) { if (moving) bars.settle(list) else bars.show() }
    return if (moving) nestedScroll(connection) else this
}

/** The search bar slides up and gives its height to the list. */
internal fun Modifier.retreatsUp(bars: RetreatingBars?): Modifier = if (bars == null) this else clipToBounds().layout { measurable, constraints ->
    val bar = measurable.measure(constraints)
    bars.searchHeight = bar.height
    val gone = (bar.height * bars.away).roundToInt()
    layout(bar.width, bar.height - gone) { bar.place(0, -gone) }
}

/** The navigation bar slides down; the [system]'s own navigation area stays reserved, as on pages without this bar. */
internal fun Modifier.retreatsDown(bars: RetreatingBars?, system: WindowInsets): Modifier = if (bars == null) this else layout { measurable, constraints ->
    val bar = measurable.measure(constraints)
    val left = (bar.height * (1f - bars.away)).roundToInt()
    val height = maxOf(left, system.getBottom(this))
    layout(bar.width, height) { bar.place(0, height - left) }
}

/** TalkBack reads and reaches what is on screen, so the bars stay there for it. */
@Composable private fun touchExploration(): Boolean {
    val manager = LocalContext.current.getSystemService(AccessibilityManager::class.java)
    return produceState(manager.isTouchExplorationEnabled, manager) {
        val listener = AccessibilityManager.TouchExplorationStateChangeListener { value = it }
        manager.addTouchExplorationStateChangeListener(listener)
        awaitDispose { manager.removeTouchExplorationStateChangeListener(listener) }
    }.value
}
