package net.dmsg.android.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.material.icons.automirrored.outlined.ArrowBack
import androidx.compose.material.icons.Icons
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.text.input.VisualTransformation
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

/** Full-screen document editors keep their actions available while the keyboard is open. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun EditorForm(
    title: String, action: String, enabled: Boolean, busy: Boolean, close: () -> Unit, save: () -> Unit,
    modifier: Modifier = Modifier, actionModifier: Modifier = Modifier, actionIcon: ImageVector? = null,
    closeLabel: String = str(R.string.text_close_6cf4a77),
    tools: @Composable RowScope.() -> Unit = {}, content: @Composable () -> Unit,
) {
    Dialog(onDismissRequest = { if (!busy) close() },
        properties = DialogProperties(usePlatformDefaultWidth = false, decorFitsSystemWindows = false, dismissOnClickOutside = false)) {
        SyncSystemBars()
        Scaffold(containerColor = MaterialTheme.colorScheme.page, modifier = modifier.fillMaxSize().imePadding(),
            topBar = {
                TopAppBar(title = { Text(title, maxLines = 1, overflow = TextOverflow.Ellipsis) },
                    navigationIcon = { IconButton(enabled = !busy, onClick = close) {
                        Icon(Icons.AutoMirrored.Outlined.ArrowBack, closeLabel)
                    } },
                    actions = {
                        tools()
                        if (actionIcon == null) {
                            TextButton(enabled = enabled && !busy, onClick = save, modifier = actionModifier) { Text(action) }
                        } else {
                            IconButton(enabled = enabled && !busy, onClick = save, modifier = actionModifier) { Icon(actionIcon, action) }
                        }
                    },
                    colors = TopAppBarDefaults.topAppBarColors(containerColor = MaterialTheme.colorScheme.page))
            }) { padding ->
            Column(Modifier.fillMaxSize().padding(padding)) {
                if (busy) LinearProgressIndicator(Modifier.fillMaxWidth())
                Box(Modifier.fillMaxSize().padding(horizontal = pageMargin())) { content() }
            }
        }
    }
}

/** Material text editing, with the quiet separators and page surface of the mail composer. */
@Composable
internal fun EditorField(
    value: String, onValueChange: (String) -> Unit, modifier: Modifier = Modifier,
    label: @Composable () -> Unit, enabled: Boolean = true, isError: Boolean = false,
    placeholder: (@Composable () -> Unit)? = null, supportingText: (@Composable () -> Unit)? = null,
    trailingIcon: (@Composable () -> Unit)? = null, singleLine: Boolean = false, minLines: Int = 1,
    maxLines: Int = if (singleLine) 1 else Int.MAX_VALUE,
    keyboardOptions: KeyboardOptions = KeyboardOptions.Default, visualTransformation: VisualTransformation = VisualTransformation.None,
) {
    TextField(value = value, onValueChange = onValueChange, modifier = modifier, enabled = enabled,
        label = label, placeholder = placeholder, supportingText = supportingText, trailingIcon = trailingIcon,
        isError = isError, singleLine = singleLine, minLines = minLines, maxLines = maxLines,
        keyboardOptions = keyboardOptions, visualTransformation = visualTransformation,
        colors = TextFieldDefaults.colors(
            focusedContainerColor = Color.Transparent, unfocusedContainerColor = Color.Transparent,
            disabledContainerColor = Color.Transparent, errorContainerColor = Color.Transparent,
            unfocusedIndicatorColor = MaterialTheme.colorScheme.outlineVariant,
        ))
}
