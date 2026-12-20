package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.outlined.ViewList
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.testTag
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.R
import net.dmsg.android.core.*
import net.dmsg.android.platform.localizedNumber
import net.dmsg.android.platform.str
import net.dmsg.android.platform.numericExpression

@Composable fun MembershipBadge(client: ClientController) {
    val plan by client.membership.plan.state.collectAsStateWithLifecycle()
    val now = rememberDeadlineClock(plan.valueOrNull()?.lease)
    LaunchedEffect(Unit) { if (plan is ReadState.Idle) client.membership.loadPlan() }
    val current = plan.verifiedPlan(now)
    FilledTonalButton(onClick = { client.navigation.push(Route("membership")) },
        contentPadding = PaddingValues(horizontal = 14.dp), modifier = Modifier.testTag("membership-badge")) {
        Icon(if (current != null) Icons.Outlined.Verified else Icons.Outlined.Info, null, Modifier.size(18.dp))
        Spacer(Modifier.width(6.dp))
        Text(current?.tier ?: str(R.string.text_membership_ff9b3ff))
    }
}

@Composable fun MembershipScreen(client: ClientController, comparison: Boolean = false, browser: (String) -> Unit = {}) {
    val membership = client.membership
    val plan by membership.plan.state.collectAsStateWithLifecycle()
    val catalog by membership.catalog.state.collectAsStateWithLifecycle()
    val usage by membership.usage.state.collectAsStateWithLifecycle()
    val breakdown by membership.breakdown.state.collectAsStateWithLifecycle()
    val state by client.state.collectAsStateWithLifecycle()
    val now = rememberDeadlineClock(plan.valueOrNull()?.lease, usage.valueOrNull()?.execution?.validUntil)
    LaunchedEffect(state.epoch, comparison) {
        if (comparison) {
            if (catalog is ReadState.Idle) membership.loadCatalog()
            if (plan is ReadState.Idle) membership.loadPlan()
        } else {
            membership.loadPlan()
            membership.loadUsage()
            if (catalog is ReadState.Idle) membership.loadCatalog()
            membership.resumePromo()
        }
    }
    val current = plan.valueOrNull()
    val verifiedPlan = plan.verifiedPlan(now)
    val tier = verifiedPlan?.tier
    val list = workspaceListState(client.navigation, if (comparison) "membership:compare" else "membership:overview")
    LazyColumn(Modifier.fillMaxSize().testTag("membership-list"), state = list, contentPadding = pagePadding(), verticalArrangement = Arrangement.spacedBy(12.dp)) {
        if (comparison) {
            item {
                Text(str(R.string.text_every_plan_includes_end_to_end_encryption_and_device_revocation_3f9af04), style = MaterialTheme.typography.bodyMedium)
                ReadFeedback(catalog, membership::loadCatalog)
            }
            items(catalog.valueOrNull()?.plans.orEmpty(), key = { it.tier }) { benefit ->
                DetailCard(Modifier.testTag("plan-card-" + benefit.tier),
                    color = if (benefit.tier == tier) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.card) {
                    Text(benefit.tier, Modifier.semantics { heading() }, style = MaterialTheme.typography.headlineSmall, fontWeight = FontWeight.SemiBold)
                    if (benefit.tier == tier) Text(str(R.string.text_current_plan_7901977), style = MaterialTheme.typography.labelLarge)
                    HorizontalDivider()
                    LabelValue(str(R.string.text_cloud_storage_3a75090), fileSize(benefit.limits.storage))
                    LabelValue(str(R.string.text_active_devices_2bf39f3), localizedNumber(benefit.limits.devices))
                    LabelValue(str(R.string.hosted_agent_ids), benefit.limits.agentIds?.let(::localizedNumber) ?: str(R.string.text_unavailable_4ae32d2))
                    LabelValue(str(R.string.text_cloud_backup_file_limit_b0ce7c9), fileSize(benefit.backupFile))
                    LabelValue(str(R.string.text_active_file_request_links_67f03f4), localizedNumber(benefit.requests))
                    LabelValue(str(R.string.text_conversation_limit_cdef0ca), localizedNumber(benefit.limits.channels))
                    LabelValue(str(R.string.text_monthly_execution_limit_096e8a4), localizedNumber(benefit.limits.executions))
                }
            }
            item { Text(str(R.string.text_limits_are_for_the_base_plan_storage_packs_are_additional_changin_41b82a1), style = MaterialTheme.typography.bodySmall) }
        } else {
            item {
                DetailCard(color = if (tier != null) MaterialTheme.colorScheme.primaryContainer else MaterialTheme.colorScheme.card) {
                    Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                        RowIcon(if (tier != null) Icons.Outlined.Verified else Icons.Outlined.Info, MaterialTheme.colorScheme.surfaceContainer)
                        Column(Modifier.weight(1f)) {
                            Text(str(R.string.text_current_plan_and_limits_1d28c4a), Modifier.semantics { heading() }, style = MaterialTheme.typography.labelLarge)
                            if (current != null) Text(tier ?: str(R.string.text_status_needs_updating_1842722),
                                style = MaterialTheme.typography.headlineMedium, fontWeight = FontWeight.SemiBold)
                        }
                        IconButton(onClick = { membership.loadPlan(true); membership.loadUsage() }, enabled = !state.working("membership:plan") && !state.working("membership:usage")) {
                            Icon(Icons.Outlined.Refresh, str(R.string.text_refresh_membership_5fe7c8a))
                        }
                    }
                    ReadFeedback(plan) { membership.loadPlan(true) }
                    if (current != null) {
                        if (tier != null) {
                            HorizontalDivider(color = MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.16f))
                            LabelValue(str(R.string.text_storage_limit_bda7ca4), fileSize(current.limits.storage))
                            LabelValue(str(R.string.text_conversation_limit_cdef0ca), localizedNumber(current.limits.channels))
                            LabelValue(str(R.string.text_monthly_execution_limit_096e8a4), localizedNumber(current.limits.executions))
                            if (current.source == "Expired") Text(str(R.string.text_your_paid_membership_has_ended_you_are_now_on_free_6b08968))
                        } else if (plan is ReadState.Ready) Notice(str(R.string.text_refresh_your_membership_to_verify_the_current_benefits_90b41c1))
                        current.term?.let { term ->
                            if (tier != null && term.contract != null) Text(str(R.string.text_verified_service_term_33c14bd), style = MaterialTheme.typography.labelMedium)
                            LabelValue(str(if (tier == null) R.string.text_last_recorded_term_7f08136 else R.string.text_current_term_ends_b4c54ff), displayTime(term.endsAt))
                            if (term.method == "Promo" || term.method == "Compensation") {
                                Text(str(R.string.promo_granted), style = MaterialTheme.typography.labelMedium)
                                Text(str(R.string.promo_no_charge), style = MaterialTheme.typography.bodySmall)
                            }
                            if (term.method == "AppStore") Text(str(R.string.text_manage_this_subscription_in_the_apple_account_that_purchased_it_d_7deb40b), style = MaterialTheme.typography.bodySmall)
                            if (term.environment in setOf("Sandbox", "Test")) Text(str(R.string.text_test_subscription_d0447bf), style = MaterialTheme.typography.labelMedium)
                        }
                    }
                }
            }
            item {
                DetailCard {
                    Text(str(R.string.text_usage_ec3a2e3), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge)
                    ReadFeedback(usage, membership::loadUsage)
                    val counts = usage.valueOrNull()
                    counts?.cloud?.displaying(breakdown.valueOrNull())?.let { cloud ->
                        val limit = cloud.limit
                        CloudStorageHighlightBlock(
                            title = str(R.string.text_cloud_storage_3a75090),
                            used = cloud.used,
                            remaining = cloud.remaining,
                            limit = limit,
                            testTagPrefix = "membership-storage-highlight",
                        )
                        LabelValue(str(R.string.text_used_20c05e4), if (limit == null) fileSize(cloud.used) else numericExpression(fileSize(cloud.used) + " / " + fileSize(limit)))
                        LabelValue(str(R.string.text_reserved_for_uploads_c224c25), fileSize(cloud.reserved))
                        LabelValue(str(R.string.text_remaining_storage_78b2855), cloud.remaining?.let(::fileSize) ?: str(R.string.text_unavailable_4ae32d2))
                        if (state.session?.accountKind != "local") {
                            CloudStorageBreakdownPanel(client, "membership", breakdown,
                                refreshing = usage is ReadState.Loading || plan is ReadState.Loading,
                                load = { client.loadStorageBreakdown(membership.breakdown, "membership:breakdown") },
                                testTagPrefix = "membership-storage-breakdown")
                        }
                        HorizontalDivider()
                        val active = cloud.channels?.let(::localizedNumber)
                        val maximum = cloud.channelLimit?.let(::localizedNumber)
                        LabelValue(str(R.string.text_active_conversations_edbf7fc), when {
                            active == null -> str(R.string.text_unavailable_4ae32d2)
                            maximum == null -> active
                            else -> numericExpression("$active / $maximum")
                        })
                        if (active == null && maximum != null) LabelValue(str(R.string.text_conversation_limit_cdef0ca), maximum)
                    }
                    counts?.execution?.let { execution ->
                        HorizontalDivider()
                        Text("UTC · " + (execution.month / 100u) + "-" + (execution.month % 100u).toString().padStart(2, '0'),
                            style = MaterialTheme.typography.labelMedium, color = MaterialTheme.colorScheme.primary)
                        LabelValue(str(R.string.text_monthly_execution_units_9ebde11), numericExpression(localizedNumber(execution.charged) + " / " + localizedNumber(execution.allowed)))
                        LabelValue(str(R.string.text_remaining_executions_307f41b), if (now < execution.validUntil) localizedNumber(execution.remaining) else str(R.string.text_status_needs_updating_1842722))
                    }
                    if (counts != null && (counts.cloudError != null || counts.executionError != null)) {
                        Notice(str(R.string.text_some_usage_is_unavailable_unknown_values_are_not_zero_5950ec4))
                        counts.cloudError?.let { Text(str(R.string.text_cloud_storage_887f8fc) + errorText(it), style = MaterialTheme.typography.bodyMedium) }
                        counts.executionError?.let { Text(str(R.string.text_execution_usage_bf379b7) + errorText(it), style = MaterialTheme.typography.bodyMedium) }
                        if (usage is ReadState.Ready) TextButton(onClick = membership::loadUsage, enabled = !state.working("membership:usage")) { Text(str(R.string.text_retry_usage_367035b)) }
                    }
                }
            }
            item { Section { ListRow(str(R.string.text_compare_all_plans_a6fbd12), icon = Icons.AutoMirrored.Outlined.ViewList) { client.navigation.push(Route("membership-compare")) } } }
            if (state.session?.accountKind != "local") {
                item { PromoRedeemCard(client, state.working("membership:promo")) }
            }
            item { DetailCard { PlayPurchasePanel(client, verifiedPlan, hasPlayTerm = current?.term?.method == "GooglePlay") } }
            item {
                Section {
                    ListRow(str(R.string.text_privacy_policy_d216307), icon = Icons.Outlined.Policy) { client.navigation.push(Route("privacy")) }
                    ListRow(str(R.string.text_terms_of_service_01b68b7), icon = Icons.Outlined.Description) { browser("https://dmsg.net/_/terms") }
                }
            }
        }
    }
}

@Composable private fun PromoRedeemCard(client: ClientController, working: Boolean) {
    val promo by client.membership.promo.collectAsStateWithLifecycle()
    DetailCard(Modifier.testTag("promo-redeem-card")) {
        Text(str(R.string.promo_redeem_title), Modifier.semantics { heading() }, style = MaterialTheme.typography.titleLarge)
        Text(str(R.string.promo_redeem_hint), style = MaterialTheme.typography.bodyMedium, color = MaterialTheme.colorScheme.onSurfaceVariant)
        OutlinedTextField(
            value = promo.code,
            onValueChange = client.membership::editPromoCode,
            modifier = Modifier.fillMaxWidth().testTag("promo-code-input"),
            label = { Text(str(R.string.promo_code_label)) },
            singleLine = true,
            enabled = !working && !promo.retrySubmission,
        )
        if (working) LinearProgressIndicator(Modifier.fillMaxWidth())
        promo.preview?.let { preview ->
            if (preview.eligible) {
                LabelValue(str(R.string.text_recipient_account_id_99c767d), preview.account, code = true)
                preview.plan?.let { LabelValue(str(R.string.promo_preview_plan), it) }
                preview.durationDays?.let { LabelValue(str(R.string.promo_preview_duration), str(R.string.promo_days_format, localizedNumber(it))) }
                preview.expiresAt?.let { LabelValue(str(R.string.text_current_term_ends_b4c54ff), displayTime(it)) }
                Text(str(R.string.promo_no_charge), style = MaterialTheme.typography.bodySmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
            } else {
                Text(errorText(preview.reason ?: "PROMO_UNAVAILABLE"), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
            }
        }
        promo.result?.let { result ->
            when (result.status) {
                "applied" -> Text(str(R.string.promo_applied), color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.bodyMedium)
                "pending" -> Text(str(R.string.promo_pending), style = MaterialTheme.typography.bodyMedium)
                else -> Text(errorText(result.reason ?: "PROMO_UNAVAILABLE"), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium)
            }
        }
        promo.error?.let { Text(errorText(it), color = MaterialTheme.colorScheme.error, style = MaterialTheme.typography.bodyMedium) }
        FlowRow(horizontalArrangement = Arrangement.spacedBy(8.dp), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            OutlinedButton(
                onClick = client.membership::previewPromo,
                enabled = !working && !promo.retrySubmission && promo.code.isNotBlank(),
                modifier = Modifier.testTag("promo-preview-btn"),
            ) { Text(str(R.string.promo_check_code)) }
            Button(
                onClick = if (promo.retrySubmission) client.membership::resumePromo else client.membership::redeemPromo,
                enabled = !working && (promo.retrySubmission || promo.preview?.eligible == true),
                modifier = Modifier.testTag("promo-redeem-btn"),
            ) { Text(str(if (promo.retrySubmission) R.string.text_retry_563171c else R.string.promo_redeem_action)) }
        }
    }
}
