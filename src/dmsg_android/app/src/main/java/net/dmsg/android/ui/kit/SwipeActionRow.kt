package net.dmsg.android.ui.kit

import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.Animatable
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.gestures.Orientation
import androidx.compose.foundation.gestures.draggable
import androidx.compose.foundation.gestures.rememberDraggableState
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onSizeChanged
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
import kotlin.math.abs
import kotlin.math.roundToInt

internal data class SwipeRowAction(
    val label: String,
    val icon: ImageVector,
    val destructive: Boolean = false,
    val testTag: String? = null,
    val onClick: () -> Unit,
)

/**
 * Horizontal swipe-to-reveal and full-swipe action container for list rows.
 * Swiping toward the end reveals [startAction] and triggers it directly once past the
 * full-swipe threshold; swiping toward the start reveals [endActions] and triggers
 * [endFullAction] (non-destructive) directly once past the full-swipe threshold.
 */
@Composable
internal fun SwipeActionRow(
    key: Any,
    enabled: Boolean,
    revealed: Boolean,
    onRevealedChange: (Boolean) -> Unit,
    startAction: SwipeRowAction? = null,
    endActions: List<SwipeRowAction> = emptyList(),
    endFullAction: SwipeRowAction? = null,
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
    val resolvedEndFull = endFullAction?.takeUnless { it.destructive }
    val hasEndFull = hasEnd && resolvedEndFull != null
    val swipeEnabled = enabled && (hasStart || hasEnd)

    // Keep measured row width outside Compose snapshot state so initial row measurement
    // during LazyColumn scrolling never triggers a second recomposition pass per row.
    val widthRef = remember { FloatArray(1) }
    val startWidthPx = with(density) { 84.dp.toPx() }
    val endWidthPx = with(density) { (76.dp * endActions.size + 12.dp).toPx() }
    val startTriggerMinPx = with(density) { 156.dp.toPx() }
    val endTriggerMarginPx = with(density) { 56.dp.toPx() }
    val extraPullPx = with(density) { 64.dp.toPx() }
    val overPullPx = with(density) { 24.dp.toPx() }
    val flingVelocityPx = with(density) { 720.dp.toPx() }

    fun currentStartTriggerPx(): Float = maxOf(startTriggerMinPx, widthRef[0] * 0.48f)
    fun currentEndTriggerPx(): Float = maxOf(endWidthPx + endTriggerMarginPx, widthRef[0] * 0.52f)
    fun currentMaxStartPx(hasStartFlag: Boolean): Float =
        if (hasStartFlag) maxOf(currentStartTriggerPx() + extraPullPx, widthRef[0] * 0.70f) else 0f
    fun currentMaxEndPx(hasEndFlag: Boolean, hasEndFullFlag: Boolean): Float = when {
        !hasEndFlag -> 0f
        hasEndFullFlag -> maxOf(currentEndTriggerPx() + extraPullPx, widthRef[0] * 0.74f)
        else -> endWidthPx + overPullPx
    }

    val offsetAnim = remember(key) { Animatable(0f) }
    var settledOpen by remember(key) { mutableStateOf(false) }

    val latestStart by rememberUpdatedState(startAction)
    val latestEndFull by rememberUpdatedState(resolvedEndFull)
    val latestOnRevealed by rememberUpdatedState(onRevealedChange)
    val latestHasStart by rememberUpdatedState(hasStart)
    val latestHasEnd by rememberUpdatedState(hasEnd)
    val latestHasEndFull by rememberUpdatedState(hasEndFull)
    val latestStartWidth by rememberUpdatedState(startWidthPx)
    val latestEndWidth by rememberUpdatedState(endWidthPx)

    LaunchedEffect(revealed, swipeEnabled) {
        if ((!revealed || !swipeEnabled) && (settledOpen || abs(offsetAnim.value) > 0.5f)) {
            settledOpen = false
            offsetAnim.animateTo(0f, animationSpec = Motion.spatial())
        }
    }

    val draggableState = rememberDraggableState { delta ->
        val current = offsetAnim.value
        val candidate = current + delta
        val next = when {
            candidate > 0f && !latestHasStart -> 0f
            candidate < 0f && !latestHasEnd -> 0f
            candidate > 0f -> {
                val maxStart = currentMaxStartPx(latestHasStart)
                if (candidate <= maxStart) candidate else maxStart
            }
            candidate < 0f -> {
                if (!latestHasEndFull && candidate < -latestEndWidth) {
                    val excess = -candidate - latestEndWidth
                    -(latestEndWidth + (excess * 0.25f).coerceAtMost(overPullPx))
                } else {
                    candidate.coerceAtLeast(-currentMaxEndPx(latestHasEnd, latestHasEndFull))
                }
            }
            else -> 0f
        }
        scope.launch { offsetAnim.snapTo(next) }
    }

    // Read offsetAnim.value only inside derivedStateOf / offset / graphicsLayer so
    // horizontal dragging never recomposes row content.
    val swipeDirection by remember {
        derivedStateOf {
            val x = offsetAnim.value
            when {
                abs(x) <= 1f -> 0
                x > 0f -> 1
                else -> -1
            }
        }
    }
    val armedSide by remember(hasStart, hasEndFull, endWidthPx) {
        derivedStateOf {
            val x = offsetAnim.value
            when {
                abs(x) <= 1f -> 0
                hasStart && x >= currentStartTriggerPx() -> 1
                hasEndFull && x <= -currentEndTriggerPx() -> -1
                else -> 0
            }
        }
    }
    LaunchedEffect(armedSide) {
        if (armedSide != 0) haptics.performHapticFeedback(HapticFeedbackType.TextHandleMove)
    }

    val allActions = buildList {
        startAction?.let(::add)
        addAll(endActions)
    }.distinctBy { it.label }

    val startArmed = armedSide == 1
    val endArmed = armedSide == -1

    Box(
        modifier = modifier
            .fillMaxWidth()
            .onSizeChanged { widthRef[0] = it.width.toFloat() }
            .clip(MaterialTheme.shapes.small)
            .draggable(
                state = draggableState,
                orientation = Orientation.Horizontal,
                enabled = swipeEnabled,
                reverseDirection = layoutDirection == LayoutDirection.Rtl,
                onDragStopped = { velocity ->
                    val x = offsetAnim.value
                    val fullStart = latestHasStart && (
                        x >= currentStartTriggerPx() ||
                            (x > latestStartWidth * 0.85f && velocity >= flingVelocityPx)
                        )
                    val fullEnd = latestHasEndFull && (
                        x <= -currentEndTriggerPx() ||
                            (x < -latestEndWidth * 0.85f && velocity <= -flingVelocityPx)
                        )
                    scope.launch {
                        when {
                            fullStart -> {
                                settledOpen = false
                                latestOnRevealed(false)
                                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                                latestStart?.onClick()
                                offsetAnim.animateTo(0f, animationSpec = Motion.spatial())
                            }
                            fullEnd -> {
                                settledOpen = false
                                latestOnRevealed(false)
                                haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                                latestEndFull?.onClick()
                                offsetAnim.animateTo(0f, animationSpec = Motion.spatial())
                            }
                            latestHasStart && x > 0f && velocity >= -flingVelocityPx * 0.35f &&
                                (x >= latestStartWidth * 0.45f || velocity > flingVelocityPx * 0.5f) -> {
                                settledOpen = true
                                latestOnRevealed(true)
                                offsetAnim.animateTo(latestStartWidth, animationSpec = Motion.spatial())
                            }
                            latestHasEnd && x < 0f && velocity <= flingVelocityPx * 0.35f &&
                                (x <= -latestEndWidth * 0.45f || velocity < -flingVelocityPx * 0.5f) -> {
                                settledOpen = true
                                latestOnRevealed(true)
                                offsetAnim.animateTo(-latestEndWidth, animationSpec = Motion.spatial())
                            }
                            else -> {
                                settledOpen = false
                                latestOnRevealed(false)
                                offsetAnim.animateTo(0f, animationSpec = Motion.spatial())
                            }
                        }
                    }
                },
            )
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
        if (swipeDirection > 0 && startAction != null) {
            val startBg by animateColorAsState(
                targetValue = if (startArmed) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.page,
                animationSpec = Motion.effects(),
                label = "swipe-start-bg",
            )
            Box(
                modifier = Modifier
                    .matchParentSize()
                    .background(startBg)
                    .padding(horizontal = 4.dp),
                contentAlignment = Alignment.CenterStart,
            ) {
                SwipeActionButton(
                    action = startAction,
                    iconOnly = largeText,
                    armed = startArmed,
                    revealFraction = { (offsetAnim.value / startWidthPx).coerceIn(0f, 1f) },
                ) {
                    haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                    settledOpen = false
                    latestOnRevealed(false)
                    scope.launch { offsetAnim.animateTo(0f, animationSpec = Motion.spatial()) }
                    startAction.onClick()
                }
            }
        } else if (swipeDirection < 0 && endActions.isNotEmpty()) {
            val endBg by animateColorAsState(
                targetValue = if (endArmed) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.page,
                animationSpec = Motion.effects(),
                label = "swipe-end-bg",
            )
            Row(
                modifier = Modifier
                    .matchParentSize()
                    .background(endBg)
                    .padding(horizontal = 4.dp),
                horizontalArrangement = Arrangement.spacedBy(4.dp, Alignment.End),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                endActions.forEach { action ->
                    val isPrimary = resolvedEndFull != null && action === resolvedEndFull
                    val dimmed = endArmed && !isPrimary
                    SwipeActionButton(
                        action = action,
                        iconOnly = largeText,
                        armed = endArmed && isPrimary,
                        dimmed = dimmed,
                        revealFraction = { (-offsetAnim.value / endWidthPx).coerceIn(0f, 1f) },
                    ) {
                        haptics.performHapticFeedback(HapticFeedbackType.Confirm)
                        settledOpen = false
                        latestOnRevealed(false)
                        scope.launch { offsetAnim.animateTo(0f, animationSpec = Motion.spatial()) }
                        action.onClick()
                    }
                }
            }
        }

        Box(
            modifier = Modifier
                .fillMaxWidth()
                .heightIn(min = if (largeText) 56.dp else 64.dp)
                .offset { IntOffset(x = offsetAnim.value.roundToInt(), y = 0) }
                .background(foregroundColor, MaterialTheme.shapes.small),
            contentAlignment = Alignment.CenterStart,
        ) {
            content()
        }
    }
}

@Composable
private fun SwipeActionButton(
    action: SwipeRowAction,
    iconOnly: Boolean,
    armed: Boolean = false,
    dimmed: Boolean = false,
    revealFraction: () -> Float = { 1f },
    onTrigger: () -> Unit,
) {
    val colors = MaterialTheme.colorScheme
    val container = if (action.destructive) colors.error else colors.primary
    val content = if (action.destructive) colors.onError else colors.onPrimary
    val armedScale by animateFloatAsState(
        targetValue = if (armed) 1.1f else 1f,
        animationSpec = Motion.spatialFast(),
        label = "swipe-action-scale",
    )
    val dimAlpha by animateFloatAsState(
        targetValue = if (dimmed) 0f else 1f,
        animationSpec = Motion.effectsFast(),
        label = "swipe-action-dim",
    )
    Column(
        modifier = Modifier
            .widthIn(min = 68.dp, max = 76.dp)
            .fillMaxHeight()
            .graphicsLayer {
                val p = revealFraction()
                val scale = (0.86f + 0.14f * p) * armedScale
                scaleX = scale
                scaleY = scale
                alpha = (0.35f + 0.65f * p) * dimAlpha
            }
            .clip(MaterialTheme.shapes.small)
            .clickable(enabled = !dimmed, role = Role.Button, onClick = onTrigger)
            .then(action.testTag?.let { Modifier.testTag(it) } ?: Modifier)
            .padding(horizontal = 2.dp, vertical = 2.dp),
        horizontalAlignment = Alignment.CenterHorizontally,
        verticalArrangement = Arrangement.Center,
    ) {
        Surface(
            modifier = Modifier.width(52.dp).height(30.dp),
            shape = CircleShape,
            color = container,
            contentColor = content,
        ) {
            Box(contentAlignment = Alignment.Center) {
                Icon(action.icon, if (iconOnly) action.label else null, Modifier.size(18.dp))
            }
        }
        if (!iconOnly) {
            Spacer(Modifier.height(3.dp))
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
