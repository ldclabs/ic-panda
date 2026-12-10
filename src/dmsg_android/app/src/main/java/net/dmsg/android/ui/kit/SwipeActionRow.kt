package net.dmsg.android.ui.kit

import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.AnchoredDraggableDefaults
import androidx.compose.foundation.gestures.AnchoredDraggableState
import androidx.compose.foundation.gestures.DraggableAnchors
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.anchoredDraggable
import androidx.compose.foundation.gestures.animateTo
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.platform.LocalLayoutDirection
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.LayoutDirection
import androidx.compose.ui.unit.dp
import kotlinx.coroutines.launch
import net.dmsg.android.ui.Motion
import net.dmsg.android.ui.page
import kotlin.math.roundToInt

internal data class SwipeRowAction(
    val label: String,
    val icon: ImageVector,
    val destructive: Boolean = false,
    val testTag: String? = null,
    val onClick: () -> Unit,
)

private enum class SwipeAnchor { Settled, Start, StartFull, End }

/**
 * Horizontal swipe-to-reveal action container for list rows.
 * Swiping toward the end reveals [startAction] (and triggers directly on a deep swipe);
 * swiping toward the start settles open on [endActions] without accidental full-swipe deletion.
 */
@Composable
internal fun SwipeActionRow(
    key: Any,
    enabled: Boolean,
    revealed: Boolean,
    onRevealedChange: (Boolean) -> Unit,
    startAction: SwipeRowAction? = null,
    endActions: List<SwipeRowAction> = emptyList(),
    foregroundColor: Color = MaterialTheme.colorScheme.page,
    modifier: Modifier = Modifier,
    content: @Composable () -> Unit,
) {
    val density = LocalDensity.current
    val layoutDirection = LocalLayoutDirection.current
    val haptics = LocalHapticFeedback.current
    val scope = rememberCoroutineScope()
    val largeText = density.fontScale >= 1.5f
    val hasStart = startAction != null
    val hasEnd = endActions.isNotEmpty()
    val swipeEnabled = enabled && (hasStart || hasEnd)

    val startWidthPx = with(density) { 84.dp.toPx() }
    val startFullPx = with(density) { 216.dp.toPx() }
    val endWidthPx = with(density) { (76.dp * endActions.size + 12.dp).toPx() }

    val anchors = remember(hasStart, hasEnd, startWidthPx, startFullPx, endWidthPx) {
        DraggableAnchors {
            SwipeAnchor.Settled at 0f
            if (hasStart) {
                SwipeAnchor.Start at startWidthPx
                SwipeAnchor.StartFull at startFullPx
            }
            if (hasEnd) {
                SwipeAnchor.End at -endWidthPx
            }
        }
    }

    val dragState = remember(key) { AnchoredDraggableState(initialValue = SwipeAnchor.Settled) }
    SideEffect { dragState.updateAnchors(anchors) }

    val latestStart by rememberUpdatedState(startAction)
    val latestOnRevealed by rememberUpdatedState(onRevealedChange)

    LaunchedEffect(dragState.currentValue) {
        latestOnRevealed(dragState.currentValue != SwipeAnchor.Settled)
    }

    LaunchedEffect(dragState.settledValue) {
        if (dragState.settledValue == SwipeAnchor.StartFull) {
            val action = latestStart
            if (action != null) {
                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                action.onClick()
            }
            dragState.animateTo(SwipeAnchor.Settled)
        }
    }

    LaunchedEffect(revealed, swipeEnabled) {
        if ((!revealed || !swipeEnabled) && dragState.currentValue != SwipeAnchor.Settled) {
            dragState.animateTo(SwipeAnchor.Settled)
        }
    }

    val flingBehavior = AnchoredDraggableDefaults.flingBehavior(
        state = dragState,
        positionalThreshold = { distance -> distance * 0.42f },
        animationSpec = Motion.spatial(),
    )

    val allActions = buildList {
        startAction?.let(::add)
        addAll(endActions)
    }
    val offsetPx = dragState.offset.takeIf { !it.isNaN() } ?: 0f

    Box(
        modifier = modifier
            .fillMaxWidth()
            .clip(MaterialTheme.shapes.small)
            .semantics {
                if (swipeEnabled && allActions.isNotEmpty()) {
                    customActions = allActions.map { action ->
                        CustomAccessibilityAction(action.label) {
                            action.onClick()
                            true
                        }
                    }
                }
            },
    ) {
        if (offsetPx > 1f && startAction != null) {
            Box(
                modifier = Modifier
                    .matchParentSize()
                    .background(MaterialTheme.colorScheme.page)
                    .padding(horizontal = 4.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                SwipeActionButton(startAction, largeText) {
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                    scope.launch { dragState.animateTo(SwipeAnchor.Settled) }
                    startAction.onClick()
                }
            }
        } else if (offsetPx < -1f && endActions.isNotEmpty()) {
            Row(
                modifier = Modifier
                    .matchParentSize()
                    .background(MaterialTheme.colorScheme.page)
                    .padding(horizontal = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.End),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                endActions.forEach { action ->
                    SwipeActionButton(action, largeText) {
                        haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                        scope.launch { dragState.animateTo(SwipeAnchor.Settled) }
                        action.onClick()
                    }
                }
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .offset { IntOffset(x = offsetPx.roundToInt(), y = 0) }
                .anchoredDraggable(
                    state = dragState,
                    orientation = Orientation.Horizontal,
                    enabled = swipeEnabled,
                    reverseDirection = layoutDirection == LayoutDirection.Rtl,
                    flingBehavior = flingBehavior,
                )
                .background(foregroundColor, MaterialTheme.shapes.small),
        ) {
            content()
        }
    }
}

@Composable
private fun SwipeActionButton(
    action: SwipeRowAction,
    iconOnly: Boolean,
    onTrigger: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val container = if (action.destructive) colors.error else colors.primary
    val content = if (action.destructive) colors.onError else colors.onPrimary
    Column(
        modifier = Modifier
            .widthIn(min = 68.dp, max = 76.dp)
            .heightIn(min = 56.dp)
            .clip(MaterialTheme.shapes.small)
            .clickable(role = Role.Button, onClick = onTrigger)
            .then(action.testTag?.let { Modifier.testTag(it) } ?: Modifier)
            .padding(horizontal = 2.dp, vertical = 4.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Surface(
            modifier = Modifier.width(56.dp).height(34.dp),
            shape = CircleShape,
            color = container,
            contentColor = content,
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(action.icon, if (iconOnly) action.label else null, Modifier.size(20.dp))
            }
        }
        if (!iconOnly) {
            Spacer(Modifier.height(4.dp))
            Text(
                text = action.label,
                style = MaterialTheme.typography.labelSmall,
                color = colors.onSurfaceVariant,
                maxLines = 1,
                overflow = TextOverflow.Ellipsis,
            )
        }
    }
}
