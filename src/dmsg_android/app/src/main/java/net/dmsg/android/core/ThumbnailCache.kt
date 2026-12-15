package net.dmsg.android.core

import android.graphics.Bitmap
import kotlinx.coroutines.sync.Semaphore
import kotlinx.coroutines.sync.withPermit

/** Bounded in-memory LRU cache for session-scoped decoded thumbnails; cleared on lock/account change. */
class ThumbnailCache(private val maxBytes: Int = 16 * 1024 * 1024) {
    private val lock = Any()
    private val entries = LinkedHashMap<String, Bitmap>(32, 0.75f, true)
    private var totalBytes = 0
    private val gate = Semaphore(3)

    fun get(key: String): Bitmap? = synchronized(lock) { entries[key] }

    fun put(key: String, bitmap: Bitmap) {
        val size = bitmapBytes(bitmap)
        if (size <= 0 || size > maxBytes / 2) return
        synchronized(lock) {
            entries.put(key, bitmap)?.let { old -> totalBytes -= bitmapBytes(old) }
            totalBytes += size
            val iterator = entries.entries.iterator()
            while (totalBytes > maxBytes && iterator.hasNext()) {
                val oldest = iterator.next()
                totalBytes -= bitmapBytes(oldest.value)
                iterator.remove()
            }
        }
    }

    suspend fun <T> permit(block: suspend () -> T): T = gate.withPermit { block() }

    fun clear() = synchronized(lock) {
        entries.clear()
        totalBytes = 0
    }

    private fun bitmapBytes(bitmap: Bitmap): Int = runCatching { bitmap.allocationByteCount }.getOrDefault(0).coerceAtLeast(1)
}
