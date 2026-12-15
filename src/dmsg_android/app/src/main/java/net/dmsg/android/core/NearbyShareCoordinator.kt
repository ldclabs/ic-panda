package net.dmsg.android.core

import android.os.Build
import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.*
import net.dmsg.android.platform.DeviceDiscovery
import net.dmsg.android.platform.IncomingShare
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import net.dmsg.core.*

data class NearbyFailure(val code: String, val message: String)
data class NearbyFileSummary(val index: UInt, val name: String, val mime: String, val size: ULong)
data class NearbyProgress(val totalItems: UInt, val completedItems: UInt, val totalBytes: ULong, val bytes: ULong, val currentName: String?)
data class NearbyPendingPeer(
    val peerId: String,
    val sas: String,
    val qrBound: Boolean,
    val transport: String,
    val kind: String,
    val files: List<NearbyFileSummary>,
    val packageSize: ULong?,
    val alias: String?,
)
data class NearbyReceivedFile(val index: UInt, val fileId: String, val versionId: String, val name: String, val size: ULong)
data class NearbyPeerIdentity(val environment: String, val account: String, val device: String, val handle: String?, val status: String)
data class NearbyReceiveOutcome(val kind: String, val files: List<NearbyReceivedFile>, val packagePreview: SecretPackage?, val identity: NearbyPeerIdentity?)
data class NearbySendOutcome(val kind: String, val sentItems: UInt, val bytes: ULong, val packageDigest: String?, val identity: NearbyPeerIdentity?)

data class NearbyReceiveStatus(
    val id: ULong,
    val state: String,
    val alias: String,
    val discoverable: Boolean,
    val advert: String,
    val pkHint: String,
    val port: UShort,
    val addrs: List<String>,
    val offer: String,
    val expiresAt: ULong,
    val relayReady: Boolean,
    val transport: String?,
    val pendingPeers: List<NearbyPendingPeer>,
    val verificationCodes: List<String>,
    val activePeer: String?,
    val progress: NearbyProgress,
    val outcome: NearbyReceiveOutcome?,
    val error: NearbyFailure?,
) {
    val active: Boolean get() = state in setOf("waiting", "running")
}

data class NearbySendStatus(
    val id: ULong,
    val state: String,
    val kind: String,
    val transport: String?,
    val sas: String?,
    val transcript: String?,
    val qrBound: Boolean,
    val peerLabel: String,
    val shareJobId: String?,
    val progress: NearbyProgress,
    val outcome: NearbySendOutcome?,
    val error: NearbyFailure?,
) {
    val active: Boolean get() = state in setOf("connecting", "awaiting_sas", "awaiting_accept", "running")
}

data class NearbyStatus(val receive: NearbyReceiveStatus?, val send: NearbySendStatus?)
data class NearbySelectedFile(val id: String, val version: String?, val name: String, val size: ULong, val staged: IncomingShare? = null) {
    constructor(item: IncomingShare) : this(item.id, null, item.name, item.size.toULong(), item)
}

// A nonbreaking numeric separator keeps both groups in protocol order in RTL text.
fun groupedNearbySas(sas: String): String =
    if (sas.length == 6) sas.substring(0, 3) + "\u00a0" + sas.substring(3) else sas

private fun parseNearbyFailure(value: JsonElement?): NearbyFailure? {
    val row = value?.takeIf { it != JsonNull }?.objectValue() ?: return null
    return NearbyFailure(row.required("code"), row.text("message") ?: row.required("code"))
}

private fun parseNearbyProgress(row: JsonObject): NearbyProgress = NearbyProgress(
    row.requiredUInt("total_items"),
    row.requiredUInt("completed_items"),
    row.requiredUnsigned("total_bytes"),
    row.requiredUnsigned("bytes"),
    row.text("current_name"),
)

private fun parseNearbyIdentity(value: JsonElement?): NearbyPeerIdentity? {
    val row = value?.takeIf { it != JsonNull }?.objectValue() ?: return null
    return NearbyPeerIdentity(row.required("environment"), row.required("account"), row.required("device"), row.text("handle"), row.required("status"))
}

fun parseNearbyStatus(value: JsonElement): NearbyStatus {
    val root = value.objectValue()
    val receive = root["receive"]?.takeIf { it != JsonNull }?.objectValue()?.let { row ->
        val port = row.requiredUnsigned("port").also { check(it in 1uL..65535uL) { "INTEGRITY_FAILED" } }.toUShort()
        val pending = row.rows("pending_peers").map { peer ->
            val files = peer.rows("files").map { file ->
                NearbyFileSummary(file.requiredUInt("index"), file.required("name"), file.required("mime"), file.requiredUnsigned("size"))
            }
            NearbyPendingPeer(
                peer.required("peer_id"),
                peer.required("sas"),
                peer.requiredFlag("qr_bound"),
                peer.required("transport"),
                peer.required("kind"),
                files,
                peer.unsigned("package_size"),
                peer.text("alias"),
            )
        }
        val outcome = row["outcome"]?.takeIf { it != JsonNull }?.objectValue()?.let { out ->
            val files = out.rows("files").map { f ->
                NearbyReceivedFile(f.requiredUInt("index"), f.required("file_id"), f.required("version_id"), f.required("name"), f.requiredUnsigned("size"))
            }
            val preview = out["package_preview"]?.takeIf { it != JsonNull }?.let(::parseSecretPackage)
            NearbyReceiveOutcome(out.required("kind"), files, preview, parseNearbyIdentity(out["identity"]))
        }
        NearbyReceiveStatus(
            row.requiredUnsigned("id"),
            row.required("state"),
            row.required("alias"),
            row.requiredFlag("discoverable"),
            row.required("advert"),
            row.required("pk_hint"),
            port,
            row.strings("addrs"),
            row.required("offer"),
            row.requiredUnsigned("expires_at"),
            row.requiredFlag("relay_ready"),
            row.text("transport"),
            pending,
            row.strings("verification_codes"),
            row.text("active_peer"),
            parseNearbyProgress(row["progress"]!!.objectValue()),
            outcome,
            parseNearbyFailure(row["error"]),
        )
    }
    val send = root["send"]?.takeIf { it != JsonNull }?.objectValue()?.let { row ->
        val outcome = row["outcome"]?.takeIf { it != JsonNull }?.objectValue()?.let { out ->
            NearbySendOutcome(
                out.required("kind"),
                out.requiredUInt("sent_items"),
                out.requiredUnsigned("bytes"),
                out.text("package_digest"),
                parseNearbyIdentity(out["identity"]),
            )
        }
        NearbySendStatus(
            row.requiredUnsigned("id"),
            row.required("state"),
            row.required("kind"),
            row.text("transport"),
            row.text("sas"),
            row.text("transcript"),
            row.requiredFlag("qr_bound"),
            row.required("peer_label"),
            row.text("share_job_id"),
            parseNearbyProgress(row["progress"]!!.objectValue()),
            outcome,
            parseNearbyFailure(row["error"]),
        )
    }
    return NearbyStatus(receive, send)
}

/** Coordinates foreground face-to-face nearby sharing (LAN + blind relay) and mDNS discovery. */
class NearbyShareCoordinator(
    private val client: ClientController,
    private val scope: CoroutineScope,
    private val discovery: DeviceDiscovery,
    private val engine: () -> MobileEngine?,
) {
    private val statusValue = MutableStateFlow<NearbyStatus?>(null)
    val status = statusValue.asStateFlow()
    private val peersValue = MutableStateFlow<List<DiscoveredReceiver>>(emptyList())
    val peers = peersValue.asStateFlow()
    private val browsingValue = MutableStateFlow(false)
    val browsing = browsingValue.asStateFlow()
    private val localNetworkDeniedValue = MutableStateFlow(false)
    val localNetworkDenied = localNetworkDeniedValue.asStateFlow()
    private val errorValue = MutableStateFlow<String?>(null)
    val error = errorValue.asStateFlow()
    private val selectedFilesValue = MutableStateFlow<List<NearbySelectedFile>>(emptyList())
    val selectedFiles = selectedFilesValue.asStateFlow()

    private var watch: Job? = null
    private var advertJob: Job? = null
    private var advert: DeviceDiscovery.Advertisement? = null
    private var browser: DeviceDiscovery.Advertisement? = null
    private val receiveCommands = Mutex()
    private val sendCommands = Mutex()
    private var browseSequence = 0L
    private var sequence = 0L
    private var reloadedReceiveId: ULong? = null

    private fun deviceAlias(): String {
        val model = Build.MODEL?.trim().orEmpty()
        val manufacturer = Build.MANUFACTURER?.trim().orEmpty()
        val raw = if (model.isEmpty()) "Android" else if (manufacturer.isNotEmpty() && !model.startsWith(manufacturer, ignoreCase = true)) "$manufacturer $model" else model
        return nearbySanitizeAlias(raw)
    }

    fun prepareSendFiles(files: List<NearbySelectedFile>) {
        selectedFilesValue.value = files
        errorValue.value = null
    }

    fun startReceive(discoverable: Boolean) {
        val stamp = client.currentStamp() ?: return
        val current = ++sequence
        stopAdvert()
        stopWatch()
        client.cancelOperation("nearby:status")
        statusValue.value = statusValue.value?.copy(receive = null)
        errorValue.value = null
        localNetworkDeniedValue.value = false
        client.perform({ core ->
            parseNearbyStatus(core.nearbyReceiveStart(deviceAlias(), discoverable).decode())
        }, key = "nearby:receive:start", replace = true, serial = receiveCommands, quiet = true, onError = {
            if (current == sequence) errorValue.value = it
        }) { next ->
            if (current != sequence) return@perform
            statusValue.value = next
            val recv = next.receive
            if (discoverable && recv?.discoverable == true && recv.state == "waiting") {
                advertJob = scope.launch {
                    try {
                        val registered = discovery.advertiseNearby(recv.advert, recv.port, recv.alias, recv.pkHint)
                        if (current == sequence && client.accepts(stamp)) advert = registered else registered.close()
                    } catch (_: CancellationException) { }
                    catch (err: Throwable) {
                        if (current == sequence) {
                            if (err.message == "LOCAL_NETWORK_DENIED") localNetworkDeniedValue.value = true
                            else errorValue.value = "DISCOVERY_UNAVAILABLE"
                        }
                    }
                }
            }
            startWatch(stamp, current)
        }
    }

    fun accept(peerId: String, folder: String, selected: List<UInt>, shareIdentity: Boolean) {
        val stamp = client.currentStamp() ?: return
        val current = sequence
        errorValue.value = null
        client.perform({ core ->
            parseNearbyStatus(core.nearbyReceiveAccept(peerId, folder, selected, shareIdentity).decode())
        }, key = "nearby:receive:decision", replace = true, quiet = true, onError = {
            if (current == sequence) errorValue.value = it
        }) { next ->
            if (current != sequence) return@perform
            if (next.receive?.state == "running") stopAdvert()
            statusValue.value = next
            startWatch(stamp, current)
        }
    }

    fun reject(peerId: String) {
        errorValue.value = null
        client.perform({ core ->
            parseNearbyStatus(core.nearbyReceiveReject(peerId).decode())
        }, key = "nearby:receive:decision", replace = true, quiet = true, onError = {
            errorValue.value = it
        }) { next ->
            statusValue.value = next
        }
    }

    fun cancelReceive() {
        val current = ++sequence
        stopWatch()
        stopAdvert()
        client.cancelOperation("nearby:status")
        client.cancelOperation("nearby:receive:start")
        client.perform({ core ->
            parseNearbyStatus(core.nearbyReceiveCancel().decode())
        }, key = "nearby:receive:cancel", replace = true, serial = receiveCommands, quiet = true) { next ->
            if (current == sequence) statusValue.value = next
        }
    }

    fun startBrowse() {
        stopBrowse()
        localNetworkDeniedValue.value = false
        browsingValue.value = true
        val current = browseSequence
        browser = discovery.browseNearby(
            onPeers = { routes ->
                scope.launch {
                    if (current != browseSequence) return@launch
                    val own = statusValue.value?.receive
                    peersValue.value = nearbyGroupReceivers(routes).filterNot { own != null && it.advert == own.advert && it.pkHint == own.pkHint }
                }
            },
            onDenied = {
                scope.launch { if (current == browseSequence) localNetworkDeniedValue.value = true }
            },
        )
    }

    fun stopBrowse() {
        ++browseSequence
        browser?.close()
        browser = null
        peersValue.value = emptyList()
        browsingValue.value = false
    }

    private fun destination(offer: String?, peer: DiscoveredReceiver?, knownPeers: List<DiscoveredReceiver>): NearbyDestination {
        val text = offer?.trim()?.takeIf { it.isNotEmpty() }
        val receiver = peer ?: text?.let {
            val parsed = runCatching { Json.parseToJsonElement(nearbyParseOffer(it, null)).objectValue() }.getOrNull() ?: return@let null
            knownPeers.firstOrNull { row -> row.advert == parsed.text("advert") && row.pkHint == parsed.text("pk_hint") }
        }
        return NearbyDestination(text, receiver?.routes.orEmpty(), emptyList())
    }

    fun sendFiles(offer: String?, peer: DiscoveredReceiver?, files: List<NearbySelectedFile>, shareIdentity: Boolean) {
        if (files.isEmpty()) return
        val stamp = client.currentStamp() ?: return
        val current = ++sequence
        errorValue.value = null
        val knownPeers = peersValue.value
        client.perform({ core ->
            val target = destination(offer, peer, knownPeers)
            val staged = files.mapNotNull { it.staged }
            val result = if (staged.isNotEmpty()) {
                check(staged.size == files.size) { "INVALID_INPUT" }
                core.nearbySendStagedFiles(target,
                    staged.map { NearbyStagedFile(it.name, it.mime, it.size.toULong(), it.digest) },
                    staged.map { client.incoming.nearbyReader(it, stamp) }, deviceAlias(), shareIdentity)
            } else {
                core.nearbySendFiles(target, files.map { NearbyFileItem(it.id, it.version) }, deviceAlias(), shareIdentity)
            }
            parseNearbyStatus(result.decode())
        }, key = "nearby:send:start", replace = true, serial = sendCommands, quiet = true, onError = {
            if (current == sequence) errorValue.value = it
        }) { next ->
            if (current != sequence) return@perform
            statusValue.value = next
            startWatch(stamp, current, files.mapNotNull { it.staged }, next.send?.id)
        }
    }

    fun sendVault(offer: String?, peer: DiscoveredReceiver?, input: SecretSnapshotInput, shareIdentity: Boolean) {
        val stamp = client.currentStamp() ?: return
        val current = ++sequence
        errorValue.value = null
        val knownPeers = peersValue.value
        client.perform({ core ->
            val target = destination(offer, peer, knownPeers)
            parseNearbyStatus(
                core.nearbySendVault(
                    destination = target,
                    input = input,
                    alias = deviceAlias(),
                    shareIdentity = shareIdentity,
                ).decode()
            )
        }, key = "nearby:send:start", replace = true, serial = sendCommands, quiet = true, onError = {
            if (current == sequence) errorValue.value = it
        }) { next ->
            if (current != sequence) return@perform
            statusValue.value = next
            startWatch(stamp, current)
        }
    }

    fun confirmSas() {
        errorValue.value = null
        client.perform({ core ->
            parseNearbyStatus(core.nearbySendConfirmSas().decode())
        }, key = "nearby:send:sas", replace = true, quiet = true, onError = {
            errorValue.value = it
        }) { next ->
            statusValue.value = next
        }
    }

    fun cancelSend() {
        client.cancelOperation("nearby:send:start")
        client.perform({ core ->
            parseNearbyStatus(core.nearbySendCancel().decode())
        }, key = "nearby:send:cancel", replace = true, serial = sendCommands, quiet = true) { next ->
            statusValue.value = next
            if (next.receive?.active != true) stopWatch()
        }
    }

    private fun startWatch(stamp: SessionStamp, current: Long, staged: List<IncomingShare> = emptyList(), sendId: ULong? = null) {
        var awaitingSent = staged.isNotEmpty()
        stopWatch()
        watch = scope.launch {
            while (isActive && current == sequence && client.accepts(stamp)) {
                delay(350)
                if (client.isWorking("nearby:status")) continue
                client.perform({ core -> parseNearbyStatus(core.nearbyStatus().decode()) }, key = "nearby:status", quiet = true) { next ->
                    if (current != sequence) return@perform
                    statusValue.value = next
                    if (awaitingSent && next.send?.state == "done" && next.send.id == sendId) {
                        awaitingSent = false
                        client.incoming.sent(staged)
                    }
                    val recv = next.receive
                    if (recv != null && !recv.active && recv.progress.completedItems > 0u && recv.outcome?.kind != "secret_package" && reloadedReceiveId != recv.id) {
                        reloadedReceiveId = recv.id
                        client.library.browse()
                    }
                    if (recv?.state != "waiting") stopAdvert()
                    if (recv?.active != true && next.send?.active != true) stopWatch()
                }
            }
        }
    }

    private fun stopAdvert() {
        advertJob?.cancel()
        advertJob = null
        advert?.close()
        advert = null
    }

    private fun stopWatch() {
        watch?.cancel()
        watch = null
    }

    fun background() {
        ++sequence
        stopWatch()
        stopAdvert()
        stopBrowse()
        client.cancelOperation("nearby:receive:start")
        client.cancelOperation("nearby:receive:decision")
        client.cancelOperation("nearby:send:start")
        client.cancelOperation("nearby:status")
        engine()?.let { core ->
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                sendCommands.withLock { withContext(Dispatchers.IO) { runCatching { core.nearbySendCancel() } } }
            }
            scope.launch(start = CoroutineStart.UNDISPATCHED) {
                receiveCommands.withLock { withContext(Dispatchers.IO) { runCatching { core.nearbyReceiveCancel() } } }
            }
        }
        statusValue.value = null
    }

    fun clear() {
        background()
        peersValue.value = emptyList()
        localNetworkDeniedValue.value = false
        errorValue.value = null
        selectedFilesValue.value = emptyList()
        reloadedReceiveId = null
    }
}
