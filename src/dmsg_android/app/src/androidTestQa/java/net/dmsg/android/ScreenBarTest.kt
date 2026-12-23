package net.dmsg.android

import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.*
import androidx.compose.ui.test.*
import androidx.compose.ui.test.junit4.createComposeRule
import net.dmsg.android.ui.DMsgTheme
import net.dmsg.android.ui.DetailPane
import net.dmsg.android.ui.ScreenBar
import org.junit.Assert.assertEquals
import org.junit.Rule
import org.junit.Test

class ScreenBarTest {
    @get:Rule val compose = createComposeRule()

    /** A local read can finish before the frame in which the bar first shows the page's actions. */
    @Test fun actionsFollowDataThatArrivesWithTheFirstBar() {
        var opened: String? = null
        compose.setContent { DMsgTheme(false) { DetailPane {
            var entry by remember { mutableStateOf<String?>(null) }
            LaunchedEffect(Unit) { entry = "Leila" }
            val shown = entry
            ScreenBar("Contacts", actions = {
                if (shown != null) TextButton(onClick = { opened = shown }) { Text("Edit") }
            })
            Text(shown ?: "Loading")
        } } }
        compose.onNodeWithText("Leila").assertExists()
        compose.onNodeWithText("Edit").performClick()
        compose.runOnIdle { assertEquals("Leila", opened) }
    }
}
