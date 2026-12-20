package net.dmsg.android.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.ExpandLess
import androidx.compose.material.icons.outlined.ExpandMore
import androidx.compose.material.icons.outlined.Refresh
import androidx.compose.material.icons.outlined.Schedule
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.numericExpression
import net.dmsg.android.platform.str
import net.dmsg.android.ui.kit.*

/**
 * Highlighted account cloud storage summary showing used, available and total
 * quota at a glance, using theme roles for contrast across light and dark modes.
 */
@Composable internal fun CloudStorageHighlightBlock(
    title: String,
    used: ULong,
    remaining: ULong?,
    limit: ULong?,
    modifier: Modifier = Modifier,
    progressDescription: String = str(R.string.text_cloud_storage_3a75090),
    testTagPrefix: String = "storage-highlight",
) {
    val occupied = if (limit != null && limit > 0uL) (used.toDouble() / limit.toDouble()).coerceIn(0.0, 1.0).toFloat() else 0f
    val overLimit = limit != null && used > limit
    val containerColor = if (overLimit) MaterialTheme.colorScheme.errorContainer else MaterialTheme.colorScheme.primaryContainer
    val contentColor = if (overLimit) MaterialTheme.colorScheme.onErrorContainer else MaterialTheme.colorScheme.onPrimaryContainer

    Surface(
        modifier = modifier.fillMaxWidth().testTag(testTagPrefix),
        shape = MaterialTheme.shapes.medium,
        color = containerColor,
        contentColor = contentColor,
    ) {
        Column(Modifier.padding(14.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            FlowRow(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.SpaceBetween,
                verticalArrangement = Arrangement.spacedBy(4.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Row(
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Icon(painterResource(R.drawable.glyph_sync), null, Modifier.size(18.dp))
                    Text(title, style = MaterialTheme.typography.titleSmall, fontWeight = FontWeight.SemiBold)
                }
                if (limit != null) {
                    Text(
                        str(R.string.storage_of_limit_format, numericExpression(fileSize(limit))),
                        style = MaterialTheme.typography.labelLarge.tabular(),
                    )
                }
            }
            FlowRow(
                Modifier.fillMaxWidth(),
                horizontalArrangement = Arrangement.spacedBy(12.dp),
                verticalArrangement = Arrangement.spacedBy(4.dp),
                itemVerticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    str(R.string.storage_used_format, numericExpression(fileSize(used))),
                    Modifier.testTag("$testTagPrefix-used"),
                    style = MaterialTheme.typography.titleMedium.tabular(),
                    fontWeight = FontWeight.SemiBold,
                )
                remaining?.let { avail ->
                    Text(
                        str(R.string.storage_available_format, numericExpression(fileSize(avail))),
                        Modifier.testTag("$testTagPrefix-available"),
                        style = MaterialTheme.typography.titleMedium.tabular(),
                        fontWeight = FontWeight.SemiBold,
                    )
                }
            }
            if (limit != null && limit > 0uL) {
                Progress(
                    fraction = occupied,
                    modifier = Modifier.fillMaxWidth().semantics { contentDescription = progressDescription },
                    color = if (overLimit) contentColor else MaterialTheme.colorScheme.primary,
                    trackColor = contentColor.copy(alpha = 0.2f),
                )
            }
        }
    }
}

/**
 * On-demand read-only breakdown of cloud storage across features. Nothing is
 * requested from the relay until the user explicitly expands this section.
 */
@Composable internal fun CloudStorageBreakdownPanel(
    client: ClientController,
    currentPage: String,
    testTagPrefix: String = "storage-breakdown",
) {
    val state by client.state.collectAsStateWithLifecycle()
    val breakdown by client.membership.breakdown.state.collectAsStateWithLifecycle()
    var expanded by remember(state.epoch) { mutableStateOf(false) }

    Column(Modifier.fillMaxWidth().testTag(testTagPrefix), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        Row(
            Modifier
                .fillMaxWidth()
                .clip(MaterialTheme.shapes.small)
                .clickable(role = Role.Button) {
                    val next = !expanded
                    expanded = next
                    if (next && (breakdown is ReadState.Idle || breakdown is ReadState.Failed)) {
                        client.membership.loadBreakdown()
                    }
                }
                .heightIn(min = 48.dp)
                .padding(horizontal = 4.dp, vertical = 8.dp)
                .testTag("$testTagPrefix-toggle"),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Text(
                str(R.string.storage_breakdown),
                Modifier.weight(1f),
                style = MaterialTheme.typography.titleSmall,
                fontWeight = FontWeight.Medium,
            )
            Icon(
                if (expanded) Icons.Outlined.ExpandLess else Icons.Outlined.ExpandMore,
                null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
        Reveal(visible = expanded) {
            Column(Modifier.fillMaxWidth().padding(top = 2.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
                Row(
                    Modifier.fillMaxWidth(),
                    verticalAlignment = Alignment.CenterVertically,
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text(
                        str(R.string.storage_breakdown_hint),
                        Modifier.weight(1f),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                    IconButton(
                        onClick = client.membership::loadBreakdown,
                        enabled = breakdown !is ReadState.Loading && !state.working("membership:breakdown"),
                        modifier = Modifier.testTag("$testTagPrefix-refresh"),
                    ) {
                        Icon(Icons.Outlined.Refresh, str(R.string.text_refresh_cba212b))
                    }
                }
                if (breakdown is ReadState.Loading) {
                    LinearProgressIndicator(Modifier.fillMaxWidth())
                    Text(
                        str(R.string.vault_loading),
                        style = MaterialTheme.typography.bodyMedium,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
                val failureCode = when (val current = breakdown) {
                    is ReadState.Failed -> current.code
                    is ReadState.Stale -> current.reason
                    else -> null
                }
                if (failureCode != null) {
                    Box(Modifier.testTag("$testTagPrefix-error")) {
                        Notice(errorText(failureCode), warning = true) {
                            TextButton(
                                onClick = client.membership::loadBreakdown,
                                enabled = !state.working("membership:breakdown"),
                                colors = ButtonDefaults.textButtonColors(contentColor = MaterialTheme.colorScheme.onErrorContainer),
                                modifier = Modifier.testTag("$testTagPrefix-retry"),
                            ) {
                                Text(str(R.string.text_retry_563171c))
                            }
                        }
                    }
                }
                val report = breakdown.valueOrNull()
                if (report != null) {
                    val rows = remember(report) { report.rows() }
                    if (report.used == 0uL && rows.all { it.bytes == 0uL }) {
                        Text(
                            str(R.string.storage_breakdown_empty),
                            Modifier.testTag("$testTagPrefix-empty"),
                            style = MaterialTheme.typography.bodyMedium,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    } else {
                        Column(Modifier.fillMaxWidth().testTag("$testTagPrefix-list"), verticalArrangement = Arrangement.spacedBy(10.dp)) {
                            rows.forEach { row ->
                                BreakdownCategoryRow(row, currentPage, client, testTagPrefix)
                            }
                        }
                    }
                    if (report.pendingRelease.total > 0uL) {
                        if (report.cleanupErrors > 0uL) {
                            Box(Modifier.testTag("$testTagPrefix-cleanup-error")) {
                                Notice(str(R.string.storage_cleanup_error), warning = true)
                            }
                        } else {
                            Text(
                                str(R.string.storage_pending_cleanup_hint),
                                Modifier.testTag("$testTagPrefix-pending"),
                                style = MaterialTheme.typography.bodySmall,
                                color = MaterialTheme.colorScheme.onSurfaceVariant,
                            )
                        }
                    }
                    if (!report.reconciled) {
                        Text(
                            str(R.string.storage_breakdown_unsettled),
                            Modifier.testTag("$testTagPrefix-unsettled"),
                            style = MaterialTheme.typography.bodySmall,
                            color = MaterialTheme.colorScheme.onSurfaceVariant,
                        )
                    }
                }
            }
        }
    }
}

@Composable private fun BreakdownCategoryRow(
    row: CloudBreakdownRow,
    currentPage: String,
    client: ClientController,
    testTagPrefix: String,
) {
    val label = str(
        when (row.kind) {
            CloudBreakdownKind.Backups -> R.string.text_cloud_backups_ab4daf1
            CloudBreakdownKind.Links -> R.string.text_links_0974fd3
            CloudBreakdownKind.Email -> R.string.email_title
            CloudBreakdownKind.Channels -> R.string.text_conversations_23a085e
            CloudBreakdownKind.Vault -> R.string.storage_cat_vault
            CloudBreakdownKind.FileRequests -> R.string.text_collect_files_3ad17e5
            CloudBreakdownKind.PendingRelease -> R.string.storage_cat_pending
            CloudBreakdownKind.Other -> R.string.text_other_71e9878
        }
    )
    val routePage = when (row.kind) {
        CloudBreakdownKind.Backups -> "cloud-files"
        CloudBreakdownKind.Links -> "file-links"
        CloudBreakdownKind.Email -> "email"
        CloudBreakdownKind.Channels -> "messages"
        CloudBreakdownKind.Vault -> "vault"
        CloudBreakdownKind.FileRequests -> "file-requests"
        CloudBreakdownKind.PendingRelease, CloudBreakdownKind.Other -> null
    }
    val warn = row.kind == CloudBreakdownKind.PendingRelease
    val active = row.bytes > 0uL
    val tint = when {
        warn -> MaterialTheme.colorScheme.error
        active -> MaterialTheme.colorScheme.primary
        else -> MaterialTheme.colorScheme.onSurfaceVariant
    }
    val openRoute: (() -> Unit)? = routePage?.takeIf { it != currentPage }?.let { target ->
        {
            when (target) {
                "vault" -> client.navigation.open("vault")
                "messages" -> client.navigation.open("messages")
                "email" -> client.navigation.messageScope("email")
                else -> client.navigation.push(Route(target))
            }
        }
    }
    val tag = "$testTagPrefix-row-${row.kind.name.lowercase()}"
    Column(
        Modifier
            .fillMaxWidth()
            .then(
                if (openRoute != null) {
                    Modifier.clip(MaterialTheme.shapes.small).clickable(role = Role.Button, onClick = openRoute)
                } else {
                    Modifier
                }
            )
            .padding(vertical = 4.dp)
            .testTag(tag),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Row(
            Modifier.fillMaxWidth(),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(10.dp),
        ) {
            if (row.kind == CloudBreakdownKind.PendingRelease) {
                Icon(Icons.Outlined.Schedule, null, Modifier.size(18.dp), tint = tint)
            } else {
                val glyph = when (row.kind) {
                    CloudBreakdownKind.Backups -> R.drawable.glyph_cloud_up
                    CloudBreakdownKind.Links -> R.drawable.glyph_link
                    CloudBreakdownKind.Email -> R.drawable.glyph_mail
                    CloudBreakdownKind.Channels -> R.drawable.glyph_channels
                    CloudBreakdownKind.Vault -> R.drawable.glyph_vault
                    CloudBreakdownKind.FileRequests -> R.drawable.glyph_cloud_down
                    else -> R.drawable.glyph_database
                }
                Icon(painterResource(glyph), null, Modifier.size(18.dp), tint = tint)
            }
            Column(Modifier.weight(1f), verticalArrangement = Arrangement.spacedBy(2.dp)) {
                FlowRow(
                    Modifier.fillMaxWidth(),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalArrangement = Arrangement.spacedBy(2.dp),
                    itemVerticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        label,
                        Modifier.padding(end = 8.dp),
                        style = MaterialTheme.typography.bodyMedium,
                        fontWeight = if (active) FontWeight.Medium else FontWeight.Normal,
                        color = if (warn) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.onSurface,
                    )
                    Text(
                        numericExpression(fileSize(row.bytes)),
                        style = MaterialTheme.typography.titleSmall.tabular(),
                        color = when {
                            warn -> MaterialTheme.colorScheme.error
                            active -> MaterialTheme.colorScheme.onSurface
                            else -> MaterialTheme.colorScheme.onSurfaceVariant
                        },
                    )
                }
                if (row.kind == CloudBreakdownKind.Links && active) {
                    Text(
                        str(R.string.storage_links_note),
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onSurfaceVariant,
                    )
                }
            }
        }
        if (active) {
            Progress(
                fraction = row.shareFraction,
                modifier = Modifier.fillMaxWidth(),
                color = if (warn) MaterialTheme.colorScheme.error else MaterialTheme.colorScheme.primary,
            )
        }
    }
}
