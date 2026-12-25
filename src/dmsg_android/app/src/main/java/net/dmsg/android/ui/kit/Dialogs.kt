package net.dmsg.android.ui.kit

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.outlined.Close
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Dialog
import androidx.compose.ui.window.DialogProperties
import net.dmsg.android.R
import net.dmsg.android.platform.str
import net.dmsg.android.ui.SyncSystemBars
import net.dmsg.android.ui.page

/** Standard confirmation or informational dialog with title, optional text/custom body, and confirm/dismiss actions. */
@Composable internal fun ConfirmDialog(
    title: String,
    onDismiss: () -> Unit,
    confirmLabel: String,
    onConfirm: () -> Unit,
    text: String? = null,
    dismissLabel: String? = str(R.string.text_cancel_998b9c4),
    onDismissAction: () -> Unit = onDismiss,
    confirmEnabled: Boolean = true,
    dismissEnabled: Boolean = true,
    destructive: Boolean = false,
    scrollable: Boolean = false,
    body: (@Composable ColumnScope.() -> Unit)? = null,
) {
    val bodyContent: (@Composable () -> Unit)? = when {
        body != null -> {
            {
                val modifier = if (scrollable) Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState()) else Modifier
                Column(modifier, verticalArrangement = Arrangement.spacedBy(8.dp)) {
                    if (text != null) Text(text)
                    body()
                }
            }
        }
        text != null -> {
            {
                if (scrollable) Text(text, Modifier.heightIn(max = 400.dp).verticalScroll(rememberScrollState()))
                else Text(text)
            }
        }
        else -> null
    }
    AlertDialog(
        onDismissRequest = onDismiss,
        title = { Text(title) },
        text = bodyContent,
        confirmButton = {
            TextButton(onClick = onConfirm, enabled = confirmEnabled) {
                Text(
                    confirmLabel,
                    color = if (destructive && confirmEnabled) MaterialTheme.colorScheme.error else Color.Unspecified,
                )
            }
        },
        dismissButton = dismissLabel?.let { label ->
            { TextButton(onClick = onDismissAction, enabled = dismissEnabled) { Text(label) } }
        },
    )
}

/** Full-screen modal dialog with synced system bars and a TopAppBar. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable internal fun FullScreenDialog(
    title: String,
    onDismiss: () -> Unit,
    modifier: Modifier = Modifier,
    backIcon: Boolean = false,
    closeTag: String? = null,
    titleMaxLines: Int = 1,
    decorFitsSystemWindows: Boolean = true,
    containerColor: Color = MaterialTheme.colorScheme.page,
    actions: @Composable RowScope.() -> Unit = {},
    content: @Composable ColumnScope.() -> Unit,
) {
    Dialog(
        onDismissRequest = onDismiss,
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = decorFitsSystemWindows),
    ) {
        SyncSystemBars()
        Scaffold(
            modifier = modifier.fillMaxSize(),
            containerColor = containerColor,
            contentWindowInsets = if (decorFitsSystemWindows) WindowInsets(0) else WindowInsets.safeDrawing,
            topBar = {
                TopAppBar(
                    title = { Text(title, maxLines = titleMaxLines, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = {
                        val iconModifier = if (closeTag != null) Modifier.testTag(closeTag) else Modifier
                        IconButton(onClick = onDismiss, modifier = iconModifier) {
                            if (backIcon) Icon(Icons.AutoMirrored.Outlined.ArrowBack, str(R.string.text_back_5db5cac))
                            else Icon(Icons.Outlined.Close, str(R.string.text_close_6cf4a77))
                        }
                    },
                    actions = actions,
                    windowInsets = if (decorFitsSystemWindows) WindowInsets(0) else TopAppBarDefaults.windowInsets,
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page),
                )
            },
        ) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) { content() }
        }
    }
}
