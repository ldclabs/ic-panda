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
                withContext(Dispatchers.IO) {
                    if (firstUnlock && automatic && !constraint.value) {
                        try { core.retrySyncEarly(false) }
                        catch (cancelled: CancellationException) { throw cancelled }
                        catch (_: Throwable) { /* Still start the scheduler with its original deadline. */ }
                    }
                    client.operation { operation -> core.runContentSync(automatic && !constraint.value, object : ContentSyncObserver {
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
        if (automatic && !constraint.value) {
            client.messages.recover(stamp)
            client.email.syncRemote()
        }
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
                                    client.letters.refresh()
                                    if (automatic && !constraint.value) {
                                        client.email.syncRemote(early = true)
                                        client.messages.recover(stamp)
                                    }
                                }
                            } }
                            override fun hint(kind: String, resource: String?, news: Boolean) {
                                hintsScope.launch {
                                    if (!client.accepts(stamp)) return@launch
                                    if (kind == "content" && news && automatic && !constraint.value) {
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
            try { if (automatic && !constraint.value) core.retrySyncEarly(true) }
            finally {
                core.reconnectHints()
                if (automatic && !constraint.value) core.requestContentSync()
            }
        }, key = "sync:network", quiet = true)
        if (!automatic || constraint.value) return
        client.messages.recover(stamp)
        client.email.syncRemote(early = true)
        client.purchases.networkReturned()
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
        connection.value = false
        if (clear) mutable.value = null
    }
}
