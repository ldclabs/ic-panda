package net.dmsg.android.core

import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.serialization.json.JsonElement
import kotlinx.serialization.json.JsonNull

/** Per-resource state; its request number prevents older reads replacing a newer edit. */
class ReadStore<T>(private val empty: (T) -> Boolean = { false }) {
    private var revision = 0L
    private val mutable = MutableStateFlow<ReadState<T>>(ReadState.Idle)
    val state = mutable.asStateFlow()
    fun value(): T? = mutable.value.valueOrNull()
    fun begin(keep: Boolean = true): Long {
        val next = ++revision
        mutable.value = ReadState.Loading(if (keep) value() else null)
        return next
    }
    fun refreshing(request: Long, previous: T): Boolean {
        if (request != revision) return false
        mutable.value = ReadState.Loading(previous)
        return true
    }
    fun accept(request: Long, value: T): Boolean {
        if (request != revision) return false
        mutable.value = if (empty(value)) ReadState.Empty(value) else ReadState.Ready(value)
        return true
    }
    fun fail(request: Long, code: String) {
        if (request != revision) return
        val previous = value()
        mutable.value = if (previous != null) ReadState.Stale(previous, code) else ReadState.Failed(code)
    }
    fun reset() { revision += 1; mutable.value = ReadState.Idle }
}

/** Keep the saved value readable without marking a stale entitlement verified. */
internal fun <T : Any> ClientController.display(
    kind: String, store: ReadStore<T>, parse: (JsonElement) -> T,
    force: Boolean = false, key: String = "display:$kind", apply: (T) -> Unit = {},
) {
    val request = store.begin()
    fun decode(value: JsonElement): Pair<T?, Boolean> {
        val row = value.objectValue()
        val data = row["data"]?.takeIf { it != JsonNull }
        return data?.let(parse) to row.requiredFlag("stale")
    }
    fun failed(error: String) = store.fail(request, error)
    fun refresh() {
        perform({ core -> decode(operation { core.refreshDisplay(kind, "", force, it) }.decode()) },
            key = key, replace = true, quiet = true, onError = ::failed) { (next, _) ->
            if (next == null) failed("CACHE_MISSING")
            else if (store.accept(request, next)) apply(next)
        }
    }
    perform({ decode(it.cachedDisplay(kind, "").decode()) }, key = key, replace = true,
        quiet = true, onError = ::failed) { (cached, stale) ->
        val due = force || stale || cached == null
        if (cached != null) {
            val current = if (due) store.refreshing(request, cached) else store.accept(request, cached)
            if (!current) return@perform
            apply(cached)
        }
        if (due) refresh()
    }
}
