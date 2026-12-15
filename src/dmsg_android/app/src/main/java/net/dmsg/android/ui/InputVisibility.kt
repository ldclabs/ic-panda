package net.dmsg.android.ui

import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.ime
import androidx.compose.foundation.relocation.BringIntoViewRequester
import androidx.compose.foundation.relocation.bringIntoViewRequester
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.composed
import androidx.compose.ui.focus.onFocusChanged
import androidx.compose.ui.platform.LocalDensity

/** Recheck the scroll viewport after the IME changes size, including its animation. */
internal fun Modifier.revealFocusedInput(): Modifier = composed {
    val requester = remember { BringIntoViewRequester() }
    var focused by remember { mutableStateOf(false) }
    if (focused) {
        val keyboard = WindowInsets.ime.getBottom(LocalDensity.current)
        LaunchedEffect(keyboard) {
            if (keyboard > 0) {
                withFrameNanos { }
                requester.bringIntoView()
            }
        }
    }
    bringIntoViewRequester(requester).onFocusChanged { focused = it.hasFocus }
}
