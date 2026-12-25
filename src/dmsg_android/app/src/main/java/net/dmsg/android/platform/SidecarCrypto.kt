package net.dmsg.android.platform

import java.io.File
import java.security.MessageDigest
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Shared installation marker, canonical path containment, hex digest, and 12-byte IV AES-GCM helpers for sidecar stores. */
internal object SidecarCrypto {
    private val HEX = "0123456789abcdef".toCharArray()

    fun ByteArray.toHex(): String {
        val out = CharArray(size * 2)
        for (i in indices) {
            val v = this[i].toInt() and 0xFF
            out[i * 2] = HEX[v ushr 4]
            out[i * 2 + 1] = HEX[v and 0x0F]
        }
        return String(out)
    }

    fun sha256Hex(bytes: ByteArray): String = MessageDigest.getInstance("SHA-256").digest(bytes).toHex()

    fun checkCanonicalUuid(value: String, errorCode: String = "INTEGRITY_FAILED") {
        check(runCatching { UUID.fromString(value).toString() == value }.getOrDefault(false)) { errorCode }
    }

    fun ensureInstallationMarker(
        root: File,
        guardedDir: File = root,
        mismatchError: String = "INSTALLATION_MISMATCH",
    ): String {
        check(root.mkdirs() || root.isDirectory)
        val marker = File(root, "installation")
        if (!marker.exists()) {
            check(guardedDir.listFiles().isNullOrEmpty()) { mismatchError }
            PrivateFiles.atomicWrite(marker, UUID.randomUUID().toString().toByteArray())
        }
        check(marker.length() in 1..128) { mismatchError }
        return marker.readText().also { checkCanonicalUuid(it) }
    }

    fun safeChildDirectory(root: File, child: String, errorCode: String = "FORBIDDEN"): File =
        File(root, child).also {
            check(it.canonicalFile == File(root.canonicalFile, child)) { errorCode }
        }

    fun sealAesGcm(key: SecretKey, aad: ByteArray, plain: ByteArray, length: Int = plain.size): ByteArray {
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.ENCRYPT_MODE, key)
            updateAAD(aad)
        }
        return cipher.iv + cipher.doFinal(plain, 0, length)
    }

    fun openAesGcm(
        key: SecretKey,
        aad: ByteArray,
        sealed: ByteArray,
        maxPlaintextBytes: Int = Int.MAX_VALUE,
        errorCode: String = "INTEGRITY_FAILED",
    ): ByteArray {
        val maxCiphertext = if (maxPlaintextBytes > Int.MAX_VALUE - 28) Int.MAX_VALUE else maxPlaintextBytes + 28
        check(sealed.size in 28..maxCiphertext) { errorCode }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, sealed.copyOfRange(0, 12)))
            updateAAD(aad)
        }
        return cipher.doFinal(sealed, 12, sealed.size - 12)
    }
}
