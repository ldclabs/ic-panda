package net.dmsg.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import net.dmsg.android.R
import net.dmsg.android.platform.str

internal val mailboxKeyboard = KeyboardOptions(keyboardType = KeyboardType.Email, autoCorrectEnabled = false)
internal val identifierKeyboard = KeyboardOptions(keyboardType = KeyboardType.Ascii, autoCorrectEnabled = false)

/** The same full-screen form chrome as the vault editor, including room for the IME. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun MailContactForm(title: String, action: String, enabled: Boolean, busy: Boolean,
    close: () -> Unit, save: () -> Unit, mailActions: (@Composable RowScope.() -> Unit)? = null, content: @Composable () -> Unit) {
    Dialog(onDismissRequest = { if (!busy) close() },
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false, dismissOnClickOutside = false)) {
        SyncSystemBars()
        Scaffold(containerColor = MaterialTheme.colorScheme.page, modifier = Modifier.fillMaxSize().imePadding(),
            topBar = {
                TopAppBar(title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = { IconButton(enabled = !busy, onClick = close) {
                        Icon(if (mailActions == null) Icons.Outlined.Close else Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_close_6cf4a77))
                    } },
                    actions = mailActions ?: { TextButton(enabled = enabled && !busy, onClick = save) { Text(action) } },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page))
            }) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) {
                if (busy && mailActions == null) LinearProgressIndicator(Modifier.fillMaxWidth())
                Box(Modifier.fillMaxSize().padding(horizontal = pageMargin())) { content() }
            }
        }
    }
}
