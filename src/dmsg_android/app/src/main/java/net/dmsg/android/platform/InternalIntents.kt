package net.dmsg.android.platform

import android.content.Context
import android.content.Intent
import java.io.File
import java.net.URI
import java.security.MessageDigest
import java.security.SecureRandom

/** Installation-scoped token authenticating internal notification/transfer PendingIntents. */
internal object InternalIntents {
    private const val EXTRA = "net.dmsg.android.INTERNAL_TOKEN"
    private const val FILE_NAME = "internal-intent.token"
    private val lock = Any()
    @Volatile private var cached: Pair<String, ByteArray>? = null

    fun tag(context: Context, intent: Intent): Intent =
        intent.putExtra(EXTRA, token(context).toString(Charsets.US_ASCII))

    fun verified(context: Context, intent: Intent): Boolean {
        val supplied = intent.getStringExtra(EXTRA)?.takeIf { it.length == 64 } ?: return false
        return MessageDigest.isEqual(supplied.toByteArray(Charsets.US_ASCII), token(context))
    }

    internal fun verified(file: File, supplied: String?): Boolean {
        if (supplied == null || supplied.length != 64) return false
        return MessageDigest.isEqual(supplied.toByteArray(Charsets.US_ASCII), token(file))
    }

    internal fun token(file: File): ByteArray {
        val key = file.canonicalPath
        cached?.takeIf { it.first == key }?.let { return it.second }
        return synchronized(lock) {
            cached?.takeIf { it.first == key }?.let { return@synchronized it.second }
            val existing = runCatching {
                file.takeIf { it.isFile && it.length() == 64L }?.readBytes()
                    ?.takeIf { bytes -> bytes.all { it in '0'.code.toByte()..'9'.code.toByte() || it in 'a'.code.toByte()..'f'.code.toByte() } }
            }.getOrNull()
            val value = existing ?: run {
                val random = ByteArray(32).also(SecureRandom()::nextBytes)
                val hex = random.joinToString("") { "%02x".format(it) }.toByteArray(Charsets.US_ASCII)
                random.fill(0)
                file.parentFile?.mkdirs()
                runCatching { PrivateFiles.atomicWrite(file, hex) }
                hex
            }
            cached = key to value
            value
        }
    }

    private fun token(context: Context): ByteArray = token(File(context.noBackupFilesDir, FILE_NAME))
}

internal fun safeWebUrl(raw: String): String? = runCatching { URI(raw) }.getOrNull()
    ?.takeIf { it.scheme?.lowercase() in setOf("http", "https") && !it.host.isNullOrBlank() && it.userInfo == null }
    ?.toASCIIString()
