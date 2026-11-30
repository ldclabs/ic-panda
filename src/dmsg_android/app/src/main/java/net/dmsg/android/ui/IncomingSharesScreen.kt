package net.dmsg.android.ui

import net.dmsg.android.ui.kit.*
import net.dmsg.android.R
import net.dmsg.android.platform.str
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.Image
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.res.pluralStringResource
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import net.dmsg.android.core.*
import net.dmsg.android.platform.IncomingShare

@Composable fun IncomingSharesScreen(client: ClientController, batch: String? = null) {
    val entries by client.incoming.entries.state.collectAsStateWithLifecycle()
    val intake by client.incoming.intake.collectAsStateWithLifecycle()
    val previews by client.incoming.previews.collectAsStateWithLifecycle()
    val images by client.incoming.images.collectAsStateWithLifecycle()
    val tree by client.library.tree.state.collectAsStateWithLifecycle()
    val state by client.state.collectAsStateWithLifecycle()
    var destination by remember(batch, state.epoch) { mutableStateOf(emptyList<LibraryFolder>()) }
    val folder = destination.folderId
    fun displayFolder(id: String?): String = when (id) {
        null, folder -> destination.folderLabel
        "root" -> str(R.string.text_files_c79ddc2)
        else -> tree.valueOrNull()?.find { it.id == id }?.let { (it.path + it.name).joinToString(" / ") } ?: str(R.string.file_original_folder)
    }
    LaunchedEffect(Unit) { if (client.library.tree.value() == null) client.library.loadTree() }
    var choosing by remember(batch, state.epoch) { mutableStateOf(false) }
    var discard by remember(batch, state.epoch) { mutableStateOf<List<IncomingShare>?>(null) }
    var importing by remember(batch, state.epoch) { mutableStateOf<List<IncomingShare>?>(null) }
    LaunchedEffect(state.epoch, batch) { client.incoming.load(); client.incoming.acknowledge() }
    val groups = entries.valueOrNull().orEmpty().filter { batch == null || it.batch == batch }.groupBy { it.reviewGroup }
    LazyColumn(Modifier.fillMaxSize(), contentPadding = pagePadding(), verticalArrangement = Arrangement.spacedBy(16.dp)) {
        item {
            Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
                intake.error?.let { Notice(errorText(it), true) }
                    ?: if (intake.duplicate) Notice(str(R.string.text_this_shared_copy_was_already_received_it_will_not_be_imported_twi_64ed5e3))
                    else Notice(str(R.string.text_shared_items_wait_in_an_independently_encrypted_copy_on_this_devi_ac0b59d))
                state.session?.account?.let {
                    DetailCard { TransferIdentity(str(R.string.text_import_account_2335d8d), it) }
                }
                Section {
                    ListRow(str(R.string.text_destination_63c1289), supporting = destination.folderLabel, icon = Icons.Outlined.Folder) { choosing = true }
                    ListRow(str(R.string.text_choose_another_account_bd5c007), icon = Icons.Outlined.SwitchAccount) { client.navigation.push(Route("accounts")) }
                }
                if (intake.working) DetailCard {
                    LinearProgressIndicator(Modifier.fillMaxWidth())
                    Text(str(R.string.text_encrypting_the_shared_items_dcc2984), style = MaterialTheme.typography.bodyMedium)
                    OutlinedButton(onClick = client.incoming::stop, modifier = Modifier.fillMaxWidth()) { Text(str(R.string.text_stop_receiving_d2c4d33)) }
                }
                ReadFeedback(entries, client.incoming::load)
                if (entries.valueOrNull() != null && groups.isEmpty() && !intake.working) EmptyState(str(R.string.text_no_shared_items_waiting_0f756a2), icon = Icons.Outlined.MoveToInbox)
            }
        }
        groups.forEach { (id, files) ->
            item(key = id) {
                val importingKey = "incoming:import:" + id
                val running = state.working(importingKey)
                val busy = intake.working || running || state.working("incoming:discard")
                val available = files.all { it.complete && (it.account == null || it.account == state.session?.account) }
                DetailCard {
                    Text(pluralStringResource(R.plurals.files, files.size, files.size), style = MaterialTheme.typography.titleMedium)
                    files.forEach { file ->
                        val allowed = file.account == null || file.account == state.session?.account
                        val image = file.mime.startsWith("image/") && file.size <= 8 * 1024 * 1024
                        val preview = allowed && file.complete && (image || file.mime.startsWith("text/"))
                        ListRow(file.name, supporting = fileSize(file.size.toULong()), icon = if (image) Icons.Outlined.Image else Icons.Outlined.Description,
                            onClick = if (preview) ({ if (image) client.incoming.previewImage(file) else client.incoming.preview(file) }) else null)
                        images[file.id]?.takeIf { allowed }?.let { Image(it.asImageBitmap(), file.name, Modifier.fillMaxWidth().heightIn(max = 220.dp), contentScale = ContentScale.Fit) }
                        previews[file.id]?.takeIf { allowed }?.let { text ->
                            Text(str(R.string.text_preview_up_to_128_kib_87caec2), style = MaterialTheme.typography.labelSmall, color = MaterialTheme.colorScheme.onSurfaceVariant)
                            SelectionContainer { Text(text, modifier = Modifier.heightIn(max = 240.dp).verticalScroll(rememberScrollState())) }
                        }
                        if (allowed) file.folder?.let { LabelValue(str(R.string.text_destination_63c1289), displayFolder(it)) }
                    }
                    if (running) {
                        LinearProgressIndicator(Modifier.fillMaxWidth())
                        TextButton(onClick = { client.transfers.cancel(importingKey); client.incoming.load() }) { Text(str(R.string.text_stop_importing_f7fe029)) }
                    }
                    if (available) {
                        Button(onClick = { importing = files }, enabled = !busy, modifier = Modifier.fillMaxWidth()) {
                            Icon(Icons.Outlined.Download, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_import_into_this_account_098cc0d))
                        }
                        OutlinedButton(onClick = {
                            client.nearby.prepareSendFiles(files.map(::NearbySelectedFile))
                            client.navigation.push(Route("nearby-send-files"))
                        }, enabled = !busy, modifier = Modifier.fillMaxWidth()) {
                            Icon(Icons.Outlined.WifiTethering, null); Spacer(Modifier.width(8.dp)); Text(str(R.string.nearby_share))
                        }
                    } else if (files.any { !it.complete }) Notice(str(R.string.text_the_source_copy_was_interrupted_discard_it_and_share_the_source_a_12f4b77), true)
                    else Notice(str(R.string.text_continue_this_import_in_the_account_originally_selected_92d1041))
                    TextButton(onClick = { discard = files }, enabled = !busy, modifier = Modifier.fillMaxWidth()) {
                        Icon(Icons.Outlined.DeleteOutline, null, tint = MaterialTheme.colorScheme.error); Spacer(Modifier.width(8.dp)); Text(str(R.string.text_discard_staged_copy_5a040f7), color = MaterialTheme.colorScheme.error)
                    }
                }
            }
        }
    }
    importing?.let { files -> AlertDialog(onDismissRequest = { importing = null }, title = { Text(str(R.string.text_import_into_this_account_098cc0d)) }, text = {
        Column(Modifier.verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(12.dp)) {
            Text(files.joinToString("\n") { it.name })
            TransferIdentity(str(R.string.text_account_4ab56e9), state.session?.account.orEmpty())
            LabelValue(str(R.string.text_destination_63c1289), files.map { displayFolder(it.folder) }.distinct().joinToString("\n"))
        }
    }, confirmButton = { TextButton(onClick = { importing = null; client.incoming.import(files, folder) }) { Text(str(R.string.text_import_1a200b3)) } }, dismissButton = { TextButton(onClick = { importing = null }) { Text(str(R.string.text_cancel_998b9c4)) } }) }
    discard?.let { files -> AlertDialog(onDismissRequest = { discard = null }, title = { Text(str(R.string.text_discard_staged_copy_5a040f7)) }, text = {
        Text(files.joinToString("\n") { it.name }, modifier = Modifier.verticalScroll(rememberScrollState()))
    }, confirmButton = {
        TextButton(onClick = { discard = null; client.incoming.discard(files) }) { Text(str(R.string.text_discard_475cd3e), color = MaterialTheme.colorScheme.error) }
    }, dismissButton = { TextButton(onClick = { discard = null }) { Text(str(R.string.text_cancel_998b9c4)) } }) }
    if (choosing) FileFolderDialog(client, str(R.string.text_import_destination_4146867), { choosing = false }, initial = destination) {
        destination = it; choosing = false
    }
}
