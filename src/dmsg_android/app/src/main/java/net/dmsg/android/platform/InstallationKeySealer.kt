package net.dmsg.android.platform

import android.app.KeyguardManager
import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.security.KeyStore
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** Installation-bound AES-256-GCM sealer backed by AndroidKeyStore for non-workspace sidecar stores. */
internal class InstallationKeySealer(
    private val context: Context,
    private val root: File,
    aliasNamespace: String,
    private val aadPrefix: String,
    private val sentinelFile: String,
    private val initError: String,
    private val missingKeyError: String,
    private val openError: String,
    private val requireUnlocked: Boolean = false,
    private val maxPlaintextBytes: Int = Int.MAX_VALUE,
) {
    private val store = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
    private val installation: String
    private val alias: String

    init {
        synchronized(lock) {
            check(root.mkdirs() || root.isDirectory)
            val marker = File(root, "installation")
            if (!marker.exists()) {
                check(root.listFiles().isNullOrEmpty()) { initError }
                PrivateFiles.atomicWrite(marker, UUID.randomUUID().toString().toByteArray())
            }
            check(marker.length() in 1..128) { initError }
            installation = marker.readText().also { check(UUID.fromString(it).toString() == it) }
            alias = "${context.packageName}.$aliasNamespace.$installation"
        }
    }

    private fun key(create: Boolean): SecretKey = synchronized(lock) {
        if (requireUnlocked) check(!context.getSystemService(KeyguardManager::class.java).isDeviceLocked) { "DEVICE_LOCKED" }
        (store.getKey(alias, null) as? SecretKey)?.let { return it }
        check(create && !File(root, sentinelFile).exists()) { missingKeyError }
        val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setKeySize(256)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setRandomizedEncryptionRequired(true)
        // Android 12–14 have unlocked-device key deletion/re-authorization bugs.
        if (requireUnlocked && Build.VERSION.SDK_INT >= 35) spec.setUnlockedDeviceRequired(true)
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").apply { init(spec.build()) }.generateKey()
    }

    private fun aad(scope: String?) = (if (scope == null) "$aadPrefix:$installation" else "$aadPrefix:$installation:$scope").toByteArray()

    fun seal(bytes: ByteArray, scope: String? = null): ByteArray {
        check(bytes.size <= maxPlaintextBytes)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.ENCRYPT_MODE, key(true))
            updateAAD(aad(scope))
        }
        return cipher.iv + cipher.doFinal(bytes)
    }

    fun open(bytes: ByteArray, scope: String? = null): ByteArray {
        val maxCiphertext = if (maxPlaintextBytes == Int.MAX_VALUE) Int.MAX_VALUE else maxPlaintextBytes + 28
        check(bytes.size in 28..maxCiphertext) { openError }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.DECRYPT_MODE, key(false), GCMParameterSpec(128, bytes.copyOfRange(0, 12)))
            updateAAD(aad(scope))
        }
        return cipher.doFinal(bytes, 12, bytes.size - 12)
    }

    companion object {
        private val lock = Any()
    }
}
