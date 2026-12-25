package net.dmsg.android.ui

import androidx.compose.foundation.ScrollState
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.runtime.*
import net.dmsg.android.core.WorkspaceNavigation

/** Only integer positions are saved. Text, selections and secrets stay with their owners. */
@Composable internal fun workspaceListState(navigation: WorkspaceNavigation, key: String): LazyListState {
    val owner = navigation.scrollOwner()
    val state = remember(owner, key) { navigation.scrollPosition(key).let { LazyListState(it.first, it.offset) } }
    LaunchedEffect(owner, key, state) {
        snapshotFlow { state.isScrollInProgress }.collect { scrolling ->
            if (!scrolling) {
                navigation.rememberScroll(owner, key, WorkspaceNavigation.ScrollPosition(state.firstVisibleItemIndex, state.firstVisibleItemScrollOffset))
            }
        }
    }
    DisposableEffect(owner, key, state) {
        onDispose {
            navigation.rememberScroll(owner, key, WorkspaceNavigation.ScrollPosition(state.firstVisibleItemIndex, state.firstVisibleItemScrollOffset))
        }
    }
    return state
}

@Composable internal fun workspaceScrollState(navigation: WorkspaceNavigation, key: String): ScrollState {
    val owner = navigation.scrollOwner()
    val state = remember(owner, key) { ScrollState(navigation.scrollPosition(key).offset) }
    LaunchedEffect(owner, key, state) {
        snapshotFlow { state.isScrollInProgress }.collect { scrolling ->
            if (!scrolling) navigation.rememberScroll(owner, key, WorkspaceNavigation.ScrollPosition(offset = state.value))
        }
    }
    DisposableEffect(owner, key, state) {
        onDispose { navigation.rememberScroll(owner, key, WorkspaceNavigation.ScrollPosition(offset = state.value)) }
    }
    return state
}
