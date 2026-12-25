package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull

/** Per-resource state; its request number prevents older reads replacing a newer edit. */
class ReadStore<T>(private val empty: (T) -> Boolean = { false }) {
    private var revision = 0L
    private var verified = true
    private val mutable = MutableStateFlow<ReadState<T>>(ReadState.Idle)
    val state = mutable.asStateFlow()
    fun value(): T? = mutable.value.valueOrNull()
    fun begin(keep: Boolean = true): Long {
        val next = ++revision
        mutable.value = ReadState.Loading(if (keep) value() else null)
        return next
    }
    fun refreshing(request: Long, previous: T, observed: Boolean = true): Boolean {
        if (request != revision) return false
        verified = observed
        mutable.value = ReadState.Loading(previous)
        return true
    }
    fun absent(request: Long): Boolean {
        if (request != revision) return false
        mutable.value = ReadState.Empty<T>(null)
        return true
    }
    fun accept(request: Long, value: T, observed: Boolean = true): Boolean {
        if (request != revision) return false
        verified = observed
        mutable.value = if (empty(value)) ReadState.Empty(value) else ReadState.Ready(value)
        return true
    }
    fun fail(request: Long, code: String) {
        if (request != revision) return
        val previous = value()
        mutable.value = if (previous != null && verified) ReadState.Stale(previous, code) else ReadState.Failed(code, previous)
    }
    fun reset() { revision += 1; mutable.value = ReadState.Idle }
}

/** Standard request-fenced read into a [ReadStore], replacing in-flight reads and skipping session snapshots by default. */
internal fun <T> ClientController.read(
    store: ReadStore<T>,
    key: String,
    keep: Boolean = true,
    replace: Boolean = true,
    quiet: Boolean = true,
    refreshSession: Boolean = false,
    debounceMs: Long = 0L,
    work: suspend (net.dmsg.core.MobileEngine) -> T,
    apply: (T) -> Unit = {},
) {
    val request = store.begin(keep)
    perform(work, key = key, replace = replace, quiet = quiet, refreshSession = refreshSession, debounceMs = debounceMs, onError = { store.fail(request, it) }) {
        if (store.accept(request, it)) apply(it)
    }
}

private data class Observation<T>(val data: T?, val absent: Boolean, val stale: Boolean, val observed: Boolean)

/** Keep the saved value readable without marking a stale entitlement verified. */
internal fun <T : Any> ClientController.display(
    kind: String, store: ReadStore<T>, parse: (JsonElement) -> T,
    force: Boolean = false, key: String = "display:$kind", apply: (T) -> Unit = {},
) {
    val request = store.begin()
    fun decode(value: JsonElement): Observation<T> {
        val row = value.objectValue()
        val state = row.required("state")
        val data = row["data"]?.takeIf { it != JsonNull && state == "present" }?.let(parse)
        return Observation(data, state == "absent", row.requiredFlag("stale"), (row.unsigned("observed_at_ms") ?: 0uL) > 0uL)
    }
    fun failed(error: String) = store.fail(request, error)
    fun refresh() {
        perform({ core -> decode(operation { core.refreshDisplay(kind, "", force, it) }.decode()) },
            key = key, replace = true, quiet = true, refreshSession = false, onError = ::failed) { next ->
            if (next.absent) store.absent(request)
            else if (next.data == null) failed("CACHE_MISSING")
            else if (store.accept(request, next.data, next.observed)) apply(next.data)
        }
    }
    perform({ decode(it.cachedDisplay(kind, "").decode()) }, key = key, replace = true,
        quiet = true, refreshSession = false, onError = ::failed) { (cached, absent, stale, observed) ->
        val due = force || stale || (cached == null && !absent)
        if (absent && !store.absent(request)) return@perform
        if (cached != null) {
            val current = if (due) store.refreshing(request, cached, observed) else store.accept(request, cached, observed)
            if (!current) return@perform
            apply(cached)
        }
        if (due) refresh()
    }
}
