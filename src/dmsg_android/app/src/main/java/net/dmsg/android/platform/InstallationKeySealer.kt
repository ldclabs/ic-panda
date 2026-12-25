package net.dmsg.android.platform

import android.app.KeyguardManager
import android.content.Context
import android.os.Build
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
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
    private val installation: String
    private val alias: String

    init {
        val (loadedInstallation, loadedAlias) = KeystoreLock.withStore {
            val id = SidecarCrypto.ensureInstallationMarker(root, mismatchError = initError)
            id to "${context.packageName}.$aliasNamespace.$id"
        }
        installation = loadedInstallation
        alias = loadedAlias
    }

    private fun key(create: Boolean): SecretKey = KeystoreLock.withStore { store ->
        if (requireUnlocked) check(!context.getSystemService(KeyguardManager::class.java).isDeviceLocked) { "DEVICE_LOCKED" }
        (store.getKey(alias, null) as? SecretKey)?.let { return@withStore it }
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
        return SidecarCrypto.sealAesGcm(key(true), aad(scope), bytes)
    }

    fun open(bytes: ByteArray, scope: String? = null): ByteArray =
        SidecarCrypto.openAesGcm(key(false), aad(scope), bytes, maxPlaintextBytes, openError)
}
