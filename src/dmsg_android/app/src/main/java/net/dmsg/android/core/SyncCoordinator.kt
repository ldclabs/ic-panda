package net.dmsg.android.core

import kotlinx.coroutines.*
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import net.dmsg.core.*

/** Foreground-only drivers. The Rust scheduler owns coalescing, retry and receive-only policy. */
class SyncCoordinator(private val client: ClientController, private val scope: CoroutineScope) {
    private val mutable = MutableStateFlow<ContentSyncStatus?>(null)
    val status = mutable.asStateFlow()
    private val connection = MutableStateFlow(false)
    val connected = connection.asStateFlow()
    private var owner: SessionStamp? = null
    private var sync: Job? = null
    private var hints: Job? = null
    private var unlocked: SessionStamp? = null
    private val automaticMutable = MutableStateFlow(true)
    val automaticEnabled = automaticMutable.asStateFlow()
    val automatic: Boolean get() = automaticMutable.value
    /** Automatic work is on and the phone is not saving power. */
    val running: Boolean get() = automatic && !constraint.value
    private val constraint = MutableStateFlow(false)
    val constrained = constraint.asStateFlow()

    fun start() {
        val stamp = client.currentStamp() ?: return
        if (!client.accepts(stamp) || client.state.value.session?.accountKind == "local") return
        if (owner == stamp && sync?.isActive == true) return
        stop(clear = owner?.account != stamp.account)
        owner = stamp
        val core = client.scopedHandle() ?: return
        val firstUnlock = unlocked != stamp
        unlocked = stamp
        sync = scope.launch {
            try {
                if (firstUnlock && running) {
                    withContext(Dispatchers.IO) {
                        try { core.retrySyncEarly(false) }
                        catch (cancelled: CancellationException) { throw cancelled }
                        catch (_: Throwable) { /* Still start the scheduler with its original deadline. */ }
                    }
                }
                if (running && client.accepts(stamp)) {
                    client.messages.recover(stamp)
                    client.email.syncRemote()
                }
                withContext(Dispatchers.IO) {
                    client.operation { operation -> core.runContentSync(running, object : ContentSyncObserver {
                        override fun status(status: ContentSyncStatus) { scope.launch { if (client.accepts(stamp)) mutable.value = status } }
                        override fun passed(changed: Boolean, error: String?) {
                            scope.launch { if (client.accepts(stamp)) client.contentChanged(changed) }
                        }
                    }, operation) }
                }
            } catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Throwable) { /* Authoritative failure remains in core status; foreground/manual retry can restart. */ }
            finally { core.destroy() }
        }
        val hintsCore = client.scopedHandle() ?: return
        hints = scope.launch {
            try {
                coroutineScope {
                    val hintsScope = this
                    withContext(Dispatchers.IO) {
                        client.operation { operation -> hintsCore.listenHints(object : HintObserver {
                            override fun connected(connected: Boolean) { hintsScope.launch {
                                if (!client.accepts(stamp)) return@launch
                                connection.value = connected
                                if (connected) {
                                    client.safety.syncBlocks()
                                    // Letters that arrived while the channel was down sent no hint.
                                    client.letters.receive()
                                    if (running) {
                                        client.email.syncRemote(early = true)
                                        client.messages.recover(stamp)
                                    }
                                }
                            } }
                            override fun hint(kind: String, resource: String?, news: Boolean) {
                                hintsScope.launch {
                                    if (!client.accepts(stamp)) return@launch
                                    if (kind == "content" && news && running) {
                                        withContext(Dispatchers.IO) { hintsCore.requestContentSync() }
                                    }
                                    client.receivedHint(kind, resource, news)
                                }
                            }
                        }, operation) }
                    }
                }
            } catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Throwable) { if (client.accepts(stamp)) connection.value = false }
            finally { hintsCore.destroy() }
        }
    }

    fun setAutomatic(enabled: Boolean) {
        if (automaticMutable.value == enabled) return
        automaticMutable.value = enabled; stop(clear = false); start()
    }
    fun setConstrained(value: Boolean) {
        if (constraint.value == value) return
        constraint.value = value; stop(clear = false); start()
    }
    fun networkChanged() {
        val stamp = owner ?: return
        if (!client.accepts(stamp)) return
        client.perform({ core ->
            try { if (running) core.retrySyncEarly(true) }
            catch (cancelled: CancellationException) { throw cancelled }
            catch (_: Throwable) { /* Still reconnect and retry what is already due. */ }
            finally {
                core.reconnectHints()
                if (running) core.requestContentSync()
            }
        }, key = "sync:network", quiet = true) {
            if (!running || !client.accepts(stamp)) return@perform
            client.messages.recover(stamp)
            client.email.syncRemote(early = true)
            client.purchases.networkReturned()
        }
    }
    fun manual() {
        start()
        client.perform({ core ->
            client.operation { core.reconcile(it) }
            client.operation { core.sync(false, it) }
            core.contentSyncStatus()
        }, key = "sync:manual", onError = { client.contentChanged(false) }) { status ->
            mutable.value = status
            client.contentChanged(true)
        }
    }
    fun stop(clear: Boolean = false) {
        sync?.cancel(); hints?.cancel(); sync = null; hints = null; owner = null
        client.email.cancelTimers()
        client.messages.cancelTimers()
        connection.value = false
        if (clear) mutable.value = null
    }
}
