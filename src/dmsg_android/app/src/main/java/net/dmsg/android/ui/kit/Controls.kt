package net.dmsg.android.ui.kit

import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import net.dmsg.android.R
import net.dmsg.android.core.longPassword
import net.dmsg.android.platform.str
import net.dmsg.android.ui.Motion
import net.dmsg.android.ui.page
import net.dmsg.android.ui.pageMargin

/** Sticky footer container aligned with the page margin and separated by a subtle hairline. */
@Composable internal fun BottomActionBar(
    modifier: Modifier = Modifier,
    content: @Composable ColumnScope.() -> Unit,
) {
    Surface(modifier.fillMaxWidth(), color = MaterialTheme.colorScheme.page) {
        Column(Modifier.fillMaxWidth()) {
            HorizontalDivider(color = MaterialTheme.colorScheme.outlineVariant)
            Column(Modifier.fillMaxWidth().padding(horizontal = pageMargin(), vertical = 12.dp),
                verticalArrangement = Arrangement.spacedBy(8.dp), content = content)
        }
    }
}

/** A password or secret input with a consistent reveal/hide icon toggle. */
@Composable internal fun SecretTextField(
    value: String,
    onValueChange: (String) -> Unit,
    label: String,
    modifier: Modifier = Modifier,
    enabled: Boolean = true,
    isError: Boolean = false,
    supportingText: (@Composable () -> Unit)? = null,
) {
    var visible by remember { mutableStateOf(false) }
    OutlinedTextField(
        value = value,
        onValueChange = onValueChange,
        modifier = modifier.fillMaxWidth(),
        enabled = enabled,
        singleLine = true,
        isError = isError,
        label = { Text(label) },
        supportingText = supportingText,
        visualTransformation = if (visible) VisualTransformation.None else PasswordVisualTransformation(),
        keyboardOptions = KeyboardOptions(autoCorrectEnabled = false, keyboardType = KeyboardType.Password),
        trailingIcon = {
            IconButton(onClick = { visible = !visible }, enabled = enabled) {
                Icon(if (visible) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                    str(if (visible) R.string.text_hide_d2e660d else R.string.text_reveal_5917b8a))
            }
        },
    )
}

/** The rule a new optional password still misses, for its field's supporting text. */
internal fun passwordRule(value: String): (@Composable () -> Unit)? =
    if (value.isEmpty() || longPassword(value)) null else ({ Text(str(R.string.password_too_short)) })

/** A determinate progress bar that glides to each new value instead of jumping. */
@Composable internal fun Progress(
    fraction: Float,
    modifier: Modifier = Modifier.fillMaxWidth(),
    color: Color = MaterialTheme.colorScheme.primary,
    trackColor: Color = ProgressIndicatorDefaults.linearTrackColor,
) {
    val shown by animateFloatAsState(fraction.coerceIn(0f, 1f), Motion.progress(), label = "progress")
    LinearProgressIndicator(progress = { shown }, modifier = modifier, color = color, trackColor = trackColor)
}

/**
 * A secret being shown develops from a blur each time a new [value] appears (a reveal, a new
 * one-time code); hiding it, when [value] turns null, is instant.
 */
@Composable internal fun Modifier.develop(value: Any?): Modifier {
    // A new value starts blurred in the same frame that shows it.
    val clarity = remember(value) { Animatable(if (value == null) 1f else 0f) }
    LaunchedEffect(clarity) { if (clarity.value < 1f) clarity.animateTo(1f, Motion.effects()) }
    val current = clarity.value
    if (current >= 1f) return this
    return blur(((1f - current) * 6f).dp).graphicsLayer { alpha = 0.35f + 0.65f * current }
}
