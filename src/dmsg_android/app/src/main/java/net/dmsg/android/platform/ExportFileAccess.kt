package net.dmsg.android.platform

import android.app.KeyguardManager
import android.content.Context
import android.os.SystemClock
import android.provider.DocumentsContract

/** RAM only. Process death, device lock, workspace lock and replacement end it. */
object ExportFileAccess {
    private var session: OpenExport? = null
    private var deadline = 0L
    private var cachedPart: Pair<String, ByteArray>? = null
    @Synchronized fun grant(context: Context, store: SystemExportStore, opened: OpenExport) {
        check(store.purpose == ExportPurpose.files && store.current(opened.header) && !context.getSystemService(KeyguardManager::class.java).isDeviceLocked) { "LOCKED" }
        lock(); session = OpenExport(opened.header, opened.key.copyOf()); deadline = SystemClock.elapsedRealtime() + 300_000
        changed(context)
    }
    @Synchronized fun lock() { session?.close(); session = null; deadline = 0; clearPart() }
    @Synchronized internal fun clearPart() {
        cachedPart?.second?.fill(0)
        cachedPart = null
    }
    // Provider callbacks run on one IO handler. Keep one part per grant, even if
    // callers leave many descriptors open. Never hold the grant lock over IO.
    private inline fun <T> withPart(store: SystemExportStore, opened: OpenExport, name: String, expected: Int, block: (ByteArray) -> T): T {
        synchronized(this) {
            check(session?.header === opened.header) { "EXPORT_LOCKED" }
            cachedPart?.takeIf { it.first == name }?.second?.let { return block(it) }
        }
        val bytes = store.plain(opened, name)
        synchronized(this) {
            if (bytes.size != expected || session?.header !== opened.header) {
                bytes.fill(0)
                error(if (bytes.size != expected) "INTEGRITY_FAILED" else "EXPORT_LOCKED")
            }
            clearPart()
            cachedPart = name to bytes
            return block(bytes)
        }
    }
    internal fun part(store: SystemExportStore, opened: OpenExport, name: String, expected: Int): ByteArray =
        withPart(store, opened, name, expected) { it }
    internal fun copyPart(
        store: SystemExportStore,
        opened: OpenExport,
        name: String,
        expected: Int,
        srcOffset: Int,
        dest: ByteArray,
        destOffset: Int,
        maxCount: Int,
    ): Int = withPart(store, opened, name, expected) { bytes ->
        val count = minOf(maxCount, bytes.size - srcOffset)
        bytes.copyInto(dest, destOffset, srcOffset, srcOffset + count)
        count
    }
    fun <T> read(context: Context, store: SystemExportStore, snapshot: String? = null, block: (OpenExport) -> T): T {
        val grant: OpenExport
        val copy = synchronized(this) {
            grant = session ?: error("EXPORT_LOCKED")
            if (context.getSystemService(KeyguardManager::class.java).isDeviceLocked || SystemClock.elapsedRealtime() >= deadline || !store.current(grant.header)) {
                lock(); error("EXPORT_LOCKED")
            }
            check(snapshot == null || snapshot == grant.header.id) { "EXPORT_EXPIRED" }
            OpenExport(grant.header, grant.key.copyOf())
        }
        val result = copy.use(block)
        synchronized(this) {
            check(session === grant) { "EXPORT_LOCKED" }
            if (SystemClock.elapsedRealtime() >= deadline) { lock(); error("EXPORT_LOCKED") }
        }
        return result
    }
    fun changed(context: Context) {
        context.contentResolver.notifyChange(DocumentsContract.buildRootsUri(context.packageName + ".documents"), null)
        context.contentResolver.notifyChange(DocumentsContract.buildChildDocumentsUri(context.packageName + ".documents", "root"), null)
    }
}
