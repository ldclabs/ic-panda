package net.dmsg.android.platform

import android.app.KeyguardManager
import android.content.Context
import android.hardware.biometrics.BiometricManager
import android.os.SystemClock
import android.security.keystore.*
import net.dmsg.core.HardwareSecret
import net.dmsg.core.MobileException
import net.dmsg.core.Platform
import net.dmsg.core.SigningKey
import org.json.JSONObject
import java.io.File
import java.security.*
import java.security.spec.ECGenParameterSpec
import java.security.spec.MGF1ParameterSpec
import java.security.interfaces.ECPublicKey
import java.util.UUID
import java.util.concurrent.atomic.AtomicLong
import java.util.concurrent.atomic.AtomicBoolean
import javax.crypto.*
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

// Some StrongBox implementations reject a valid per-use screen-lock token.
// Prefer StrongBox for unauthenticated keys and biometry-only keys; fall back to
// TEE for per-use keys that allow device credentials.
internal fun preferStrongBox(available: Boolean, authenticated: Boolean, biometryOnly: Boolean): Boolean =
    available && (!authenticated || biometryOnly)

internal fun hardwareSecurityLabel(level: Int): String? = when (level) {
    KeyProperties.SECURITY_LEVEL_STRONGBOX -> "StrongBox"
    KeyProperties.SECURITY_LEVEL_TRUSTED_ENVIRONMENT -> "TEE"
    KeyProperties.SECURITY_LEVEL_UNKNOWN_SECURE -> "Hardware"
    else -> null
}

internal fun isHardwareSecurityLevel(level: Int): Boolean = hardwareSecurityLabel(level) != null

internal fun authenticationError(status: Int, biometryOnly: Boolean): String? = when (status) {
    BiometricManager.BIOMETRIC_SUCCESS -> null
    BiometricManager.BIOMETRIC_ERROR_NONE_ENROLLED -> if (biometryOnly) "BIOMETRIC_NOT_ENROLLED" else "DEVICE_CREDENTIAL_NOT_SET"
    BiometricManager.BIOMETRIC_ERROR_SECURITY_UPDATE_REQUIRED -> "HARDWARE_SECURITY_UPDATE_REQUIRED"
    else -> "HARDWARE_UNAVAILABLE"
}

/** Wire framing and validation for Android PresenceKey envelopes. */
internal object PresenceCipherCodec {
    const val AES_KIND = "aes-gcm-256-v1"
    const val RSA_KIND = "rsa-oaep-v1"
    const val AES_VERSION: Byte = 2
    const val RSA_VERSION: Byte = 1
    const val AES_IV_BYTES = 12
    const val AES_TAG_BITS = 128
    const val AES_CONTEXT_BYTES = 1 + AES_IV_BYTES + 64 + 16

    fun sha256(bytes: ByteArray): ByteArray = MessageDigest.getInstance("SHA-256").digest(bytes)

    fun buildPayload(handleBytes: ByteArray, secret: ByteArray): ByteArray {
        require(secret.size == 32)
        return sha256(handleBytes) + secret
    }

    fun extractSecret(handleBytes: ByteArray, payload: ByteArray): ByteArray {
        require(payload.size == 64 && MessageDigest.isEqual(payload.copyOfRange(0, 32), sha256(handleBytes)))
        return payload.copyOfRange(32, 64)
    }

    fun packAesContext(iv: ByteArray, ciphertext: ByteArray): ByteArray {
        require(iv.size == AES_IV_BYTES && ciphertext.size == 80)
        return byteArrayOf(AES_VERSION) + iv + ciphertext
    }

    fun unpackAesContext(context: ByteArray): Pair<ByteArray, ByteArray> {
        require(context.size == AES_CONTEXT_BYTES && context[0] == AES_VERSION)
        return context.copyOfRange(1, 1 + AES_IV_BYTES) to context.copyOfRange(1 + AES_IV_BYTES, context.size)
    }

    fun slotTier(handleBytes: ByteArray): String? = runCatching {
        if (handleBytes.size !in 1..1024) return null
        when (JSONObject(handleBytes.toString(Charsets.UTF_8)).optString("kind")) {
            AES_KIND -> AES_KIND
            RSA_KIND -> RSA_KIND
            else -> null
        }
    }.getOrNull()
}

/** Process-wide guard for AndroidKeyStore SPI and Keystore2 binder access across components. */
internal object KeystoreLock {
    private val lock = Any()
    private val store by lazy { KeyStore.getInstance("AndroidKeyStore").apply { load(null) } }
    fun <T> withStore(block: (KeyStore) -> T): T = synchronized(lock) { block(store) }
}

/** Authentication prepares single-use Keystore operations outside Client. */
class AndroidSecurity(
    private val context: Context,
    private val files: PrivateFiles,
    private val prompts: PresencePrompts,
) : Platform {
    private val prefix = "dmsg." + context.packageName + "." + files.installation + "."
    private val storageAlias = prefix + "storage"
    private val confirmHandle = Handle(prefix + "confirm-p256-v1", "confirm-p256-v1", false)
    private val cancellation = AtomicLong()
    private val sequence = AtomicLong()
    private val prepared = mutableMapOf<ULong, PreparedSigning>()
    private val probeLock = Any()
    @Volatile private var hardwareKeystore: Boolean? = null
    @Volatile var securityLevel = "Unavailable"
        private set
    private data class Handle(val alias: String, val kind: String, val only: Boolean)
    private data class SigningOperation(val signature: Signature, val publicKey: PublicKey) {
        fun discard() { runCatching { signature.initVerify(publicKey) } }
    }
    private class PreparedSigning(val epoch: Long, val deadline: Long, val reason: String, val only: Boolean,
        val message: ByteArray, val operation: SigningOperation) {
        val live = AtomicBoolean(true)
        val started = AtomicBoolean(false)
        private val discarded = AtomicBoolean(false)
        fun discard() { if (discarded.compareAndSet(false, true)) { message.fill(0); operation.discard() } }
    }

    private fun hasHardwareKeystore(): Boolean {
        hardwareKeystore?.let { return it }
        synchronized(probeLock) {
            hardwareKeystore?.let { return it }
            val alias = prefix + "probe." + UUID.randomUUID()
            return try {
                val info = KeystoreLock.withStore {
                    val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
                    val spec = KeyGenParameterSpec.Builder(
                        alias,
                        KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
                    )
                        .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                        .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                        .setKeySize(256)
                        .build()
                    generator.init(spec)
                    val key = generator.generateKey()
                    SecretKeyFactory.getInstance(key.algorithm, "AndroidKeyStore")
                        .getKeySpec(key, KeyInfo::class.java) as KeyInfo
                }
                val label = hardwareSecurityLabel(info.securityLevel)
                val supported = label != null
                if (label != null) securityLevel = label
                hardwareKeystore = supported
                supported
            } catch (error: Exception) {
                android.util.Log.w("AndroidSecurity", "hardware probe failed: ${error.javaClass.simpleName}")
                false
            } finally {
                runCatching { KeystoreLock.withStore { it.deleteEntry(alias) } }
            }
        }
    }

    private fun hardwareError(biometryOnly: Boolean = false): String? {
        if (!context.getSystemService(KeyguardManager::class.java).isDeviceSecure) return "DEVICE_CREDENTIAL_NOT_SET"
        val authenticators = if (biometryOnly) BiometricManager.Authenticators.BIOMETRIC_STRONG
            else BiometricManager.Authenticators.BIOMETRIC_STRONG or BiometricManager.Authenticators.DEVICE_CREDENTIAL
        val status = context.getSystemService(BiometricManager::class.java).canAuthenticate(authenticators)
        authenticationError(status, biometryOnly)?.let { return it }
        return if (hasHardwareKeystore()) null else "HARDWARE_UNAVAILABLE"
    }

    override fun presence(): UByte {
        if (hardwareError() != null) return 0u
        return if (supportsBiometryOnly()) 2u else 1u
    }
    override fun hardwareTier(): String? = if (presence() > 0.toUByte()) PresenceCipherCodec.AES_KIND else null
    override fun supportsBiometryOnly(): Boolean =
        context.getSystemService(BiometricManager::class.java).canAuthenticate(BiometricManager.Authenticators.BIOMETRIC_STRONG) == BiometricManager.BIOMETRIC_SUCCESS

    // Android exposes no enrollment digest. The explicit key policy enforces it.
    override fun biometryState(): ByteArray? = null
    private fun digest(bytes: ByteArray) = MessageDigest.getInstance("SHA-256").digest(bytes)
    private fun record(name: String) = File(files.credentials, digest(name.toByteArray()).joinToString("") { "%02x".format(it) })
    private fun aad(scope: String) = ("dmsg/android-envelope/1:" + files.installation + ":" + scope).toByteArray()
    private fun encoded(handle: Handle) = JSONObject().put("v", 1).put("kind", handle.kind)
        .put("alias", handle.alias).put("biometry_only", handle.only).toString().toByteArray()

    private fun decode(bytes: ByteArray, kind: String, only: Boolean? = null): Handle {
        require(bytes.size in 1..1024)
        val obj = JSONObject(bytes.toString(Charsets.UTF_8))
        require(obj.getInt("v") == 1 && obj.getString("kind") == kind)
        val handle = Handle(obj.getString("alias"), kind, obj.getBoolean("biometry_only"))
        require(handle.alias.startsWith(prefix + kind + ".") && handle.alias.length < 240)
        require(only == null || handle.only == only)
        return handle
    }
    private fun decodeSecret(bytes: ByteArray, only: Boolean? = null): Handle {
        require(bytes.size in 1..1024)
        val kind = JSONObject(bytes.toString(Charsets.UTF_8)).getString("kind")
        require(kind == PresenceCipherCodec.AES_KIND || kind == PresenceCipherCodec.RSA_KIND)
        return decode(bytes, kind, only)
    }
    private fun hardware(info: KeyInfo) {
        securityLevel = hardwareSecurityLabel(info.securityLevel)
            ?: throw PresencePrompts.failure("HARDWARE_UNAVAILABLE")
    }
    private fun secretKey(handle: Handle): SecretKey {
        val (key, info) = KeystoreLock.withStore { store ->
            val loaded = store.getKey(handle.alias, null) as? SecretKey
                ?: throw PresencePrompts.failure("INTEGRITY_FAILED")
            loaded to (SecretKeyFactory.getInstance(loaded.algorithm, "AndroidKeyStore").getKeySpec(loaded, KeyInfo::class.java) as KeyInfo)
        }
        hardware(info)
        require(info.keySize == 256 && info.isUserAuthenticationRequired)
        require(info.userAuthenticationValidityDurationSeconds <= 0)
        val types = if (handle.only) KeyProperties.AUTH_BIOMETRIC_STRONG else KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL
        require(info.userAuthenticationType == types)
        return key
    }
    private fun createAesKey(only: Boolean): Pair<Handle, SecretKey> {
        hardwareError(only)?.let { throw PresencePrompts.failure(it) }
        val handle = Handle(prefix + PresenceCipherCodec.AES_KIND + "." + UUID.randomUUID(), PresenceCipherCodec.AES_KIND, only)
        fun generate(strongBox: Boolean): SecretKey {
            val builder = KeyGenParameterSpec.Builder(
                handle.alias,
                KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT,
            )
                .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                .setKeySize(256)
                .setRandomizedEncryptionRequired(true)
                .setIsStrongBoxBacked(strongBox)
                .setUserAuthenticationRequired(true)
                .setUserAuthenticationParameters(
                    0,
                    if (only) KeyProperties.AUTH_BIOMETRIC_STRONG else KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL,
                )
                .setInvalidatedByBiometricEnrollment(only)
            val generator = KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore")
            generator.init(builder.build())
            return generator.generateKey()
        }
        try {
            val useStrongBox = preferStrongBox(context.packageManager.hasSystemFeature("android.hardware.strongbox_keystore"), authenticated = true, biometryOnly = only)
            val key = KeystoreLock.withStore {
                if (useStrongBox) {
                    try { generate(true) }
                    catch (_: StrongBoxUnavailableException) { generate(false) }
                    catch (_: ProviderException) { generate(false) }
                } else generate(false)
            }
            secretKey(handle)
            return handle to key
        } catch (error: Throwable) { KeystoreLock.withStore { it.deleteEntry(handle.alias) }; throw error }
    }
    private fun privateKey(handle: Handle, authenticated: Boolean): PrivateKey {
        val (key, info) = KeystoreLock.withStore { store ->
            val loaded = store.getKey(handle.alias, null) as? PrivateKey
                ?: throw PresencePrompts.failure("INTEGRITY_FAILED")
            loaded to KeyFactory.getInstance(loaded.algorithm, "AndroidKeyStore").getKeySpec(loaded, KeyInfo::class.java)
        }
        hardware(info)
        require(info.isUserAuthenticationRequired == authenticated)
        if (authenticated) {
            require(info.userAuthenticationValidityDurationSeconds <= 0)
            val types = if (handle.only) KeyProperties.AUTH_BIOMETRIC_STRONG else KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL
            require(info.userAuthenticationType == types)
        }
        return key
    }
    private fun pair(kind: String, only: Boolean, authentication: Boolean): Pair<Handle, KeyPair> {
        hardwareError(only)?.let { throw PresencePrompts.failure(it) }
        val handle = Handle(prefix + kind + "." + UUID.randomUUID(), kind, only)
        fun create(strongBox: Boolean): KeyPair {
            val builder = KeyGenParameterSpec.Builder(handle.alias, KeyProperties.PURPOSE_SIGN)
                .setIsStrongBoxBacked(strongBox)
                .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                .setDigests(KeyProperties.DIGEST_SHA256)
            if (authentication) builder.setUserAuthenticationRequired(true)
                .setUserAuthenticationParameters(0, if (only) KeyProperties.AUTH_BIOMETRIC_STRONG else KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL)
                .setInvalidatedByBiometricEnrollment(only)
            val generator = KeyPairGenerator.getInstance("EC", "AndroidKeyStore")
            generator.initialize(builder.build())
            return generator.generateKeyPair()
        }
        try {
            val useStrongBox = preferStrongBox(context.packageManager.hasSystemFeature("android.hardware.strongbox_keystore"), authenticated = authentication, biometryOnly = only)
            val value = KeystoreLock.withStore {
                if (useStrongBox) {
                    try { create(true) }
                    catch (_: StrongBoxUnavailableException) { create(false) }
                    catch (_: ProviderException) { create(false) }
                } else create(false)
            }
            privateKey(handle, authentication)
            return handle to value
        } catch (error: Throwable) { KeystoreLock.withStore { it.deleteEntry(handle.alias) }; throw error }
    }
    private fun storageKey(create: Boolean): SecretKey = KeystoreLock.withStore { store ->
        (store.getKey(storageAlias, null) as? SecretKey)?.let { return@withStore it }
        if (!create || !files.credentials.listFiles().isNullOrEmpty()) throw PresencePrompts.failure("INTEGRITY_FAILED")
        val generator = KeyGenerator.getInstance("AES", "AndroidKeyStore")
        generator.init(KeyGenParameterSpec.Builder(storageAlias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .setKeySize(256).build())
        generator.generateKey()
    }
    override fun get(name: String): ByteArray? = guarded("get") {
        val file = record(name)
        if (!file.exists()) return@guarded null
        require(file.length() in 29..131072)
        val bytes = file.readBytes(); require(bytes[0] == 1.toByte())
        Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.DECRYPT_MODE, storageKey(false), GCMParameterSpec(128, bytes.copyOfRange(1, 13)))
            updateAAD(aad(name)); doFinal(bytes, 13, bytes.size - 13)
        }
    }
    override fun set(name: String, secret: ByteArray) = guarded("set") {
        require(secret.size <= 120 * 1024)
        val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, storageKey(true)); updateAAD(aad(name)) }
        PrivateFiles.atomicWrite(record(name), byteArrayOf(1) + cipher.iv + cipher.doFinal(secret))
    }
    override fun delete(name: String) {
        val file = record(name)
        if (file.exists() && !file.delete()) throw PresencePrompts.failure("PLATFORM_UNAVAILABLE")
    }

    // 256-bit AES-GCM in AndroidKeyStore (StrongBox for biometry-only, TEE for device credential).
    // Both encrypt (create) and decrypt (open) are auth-per-use; cancelling or
    // failing creation deletes the newly generated alias immediately.
    override fun createSecret(biometryOnly: Boolean): HardwareSecret = guarded("createSecret") {
        val epoch = cancellation.get()
        val (handle, key) = createAesKey(biometryOnly)
        val bytes = encoded(handle)
        val secret = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val payload = PresenceCipherCodec.buildPayload(bytes, secret)
        try {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key) }
            val authorized = prompts.cipher(str(net.dmsg.android.R.string.security_unlock), str(net.dmsg.android.R.string.security_workspace), cipher, biometryOnly) { epoch == cancellation.get() }
            authorized.updateAAD(bytes)
            val ciphertext = authorized.doFinal(payload)
            if (epoch != cancellation.get()) throw PresencePrompts.failure("CANCELLED")
            val contextBytes = PresenceCipherCodec.packAesContext(authorized.iv, ciphertext)
            HardwareSecret(bytes, contextBytes, secret.copyOf())
        } catch (error: Throwable) { KeystoreLock.withStore { it.deleteEntry(handle.alias) }; throw error }
        finally { secret.fill(0); payload.fill(0) }
    }
    override fun openSecret(handle: ByteArray, context: ByteArray, biometryOnly: Boolean): ByteArray = guarded("openSecret") {
        val epoch = cancellation.get()
        val parsed = decodeSecret(handle, biometryOnly)
        if (parsed.kind == PresenceCipherCodec.AES_KIND) {
            val (iv, ciphertext) = PresenceCipherCodec.unpackAesContext(context)
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, secretKey(parsed), GCMParameterSpec(PresenceCipherCodec.AES_TAG_BITS, iv))
            val authorized = prompts.cipher(str(net.dmsg.android.R.string.security_unlock), str(net.dmsg.android.R.string.security_workspace), cipher, biometryOnly) { epoch == cancellation.get() }
            authorized.updateAAD(handle)
            val payload = authorized.doFinal(ciphertext)
            return@guarded try {
                if (epoch != cancellation.get()) throw PresencePrompts.failure("CANCELLED")
                PresenceCipherCodec.extractSecret(handle, payload)
            } finally { payload.fill(0) }
        }
        // Legacy rsa-oaep-v1 slots remain read-only decodable.
        require(context.size == 257 && context[0] == PresenceCipherCodec.RSA_VERSION)
        val cipher = Cipher.getInstance("RSA/ECB/OAEPPadding")
        cipher.init(Cipher.DECRYPT_MODE, privateKey(parsed, true), oaep)
        val authorized = prompts.cipher(str(net.dmsg.android.R.string.security_unlock), str(net.dmsg.android.R.string.security_workspace), cipher, biometryOnly) { epoch == cancellation.get() }
        val payload = authorized.doFinal(context, 1, context.size - 1)
        try {
            if (epoch != cancellation.get()) throw PresencePrompts.failure("CANCELLED")
            PresenceCipherCodec.extractSecret(handle, payload)
        } finally { payload.fill(0) }
    }
    private fun publicBytes(key: PublicKey, compressed: Boolean): ByteArray {
        val ec = key as ECPublicKey; val x = P256Signatures.scalar(ec.w.affineX); val y = P256Signatures.scalar(ec.w.affineY)
        return if (compressed) byteArrayOf(if (ec.w.affineY.testBit(0)) 3 else 2) + x else byteArrayOf(4) + x + y
    }
    override fun createSigning(biometryOnly: Boolean): SigningKey = guarded("createSigning") {
        val (handle, pair) = pair("approval-p256-v1", biometryOnly, true)
        SigningKey(publicBytes(pair.public, true), encoded(handle))
    }
    override fun deleteSigning(handle: ByteArray) = guarded("deleteSigning") {
        require(handle.size in 1..1024)
        val kind = JSONObject(handle.toString(Charsets.UTF_8)).getString("kind")
        require(kind in setOf("approval-p256-v1", PresenceCipherCodec.AES_KIND, PresenceCipherCodec.RSA_KIND, "anchor-p256-v1"))
        val key = decode(handle, kind)
        KeystoreLock.withStore { it.deleteEntry(key.alias) }
    }
    override fun createAnchor(): SigningKey = guarded("createAnchor") {
        val (handle, pair) = pair("anchor-p256-v1", false, false)
        SigningKey(publicBytes(pair.public, false), encoded(handle))
    }
    override fun signAnchor(handle: ByteArray, message: ByteArray): ByteArray = guarded("signAnchor") {
        require(message.isNotEmpty() && message.size <= 512)
        val key = privateKey(decode(handle, "anchor-p256-v1", false), false)
        P256Signatures.raw(Signature.getInstance("SHA256withECDSA").run { initSign(key); update(message); sign() })
    }
    override fun authorize(reason: String, biometryOnly: Boolean): ULong = throw PresencePrompts.failure("SIGNATURE_PREPARATION_REQUIRED")
    override fun prepareSignature(reason: String, biometryOnly: Boolean, handle: ByteArray, message: ByteArray): ULong = guarded("prepareSignature") {
        require(message.size == 32)
        val epoch = cancellation.get()
        val decoded = decode(handle, "approval-p256-v1")
        require(!decoded.only || biometryOnly)
        val key = privateKey(decoded, true)
        val public = KeystoreLock.withStore { it.getCertificate(decoded.alias).publicKey }
        val operation = SigningOperation(Signature.getInstance("SHA256withECDSA").apply { initSign(key) }, public)
        val item = PreparedSigning(epoch, SystemClock.elapsedRealtime() + 90_000, reason.take(100), biometryOnly, message.copyOf(), operation)
        synchronized(prepared) {
            if (epoch != cancellation.get()) { item.discard(); throw PresencePrompts.failure("CANCELLED") }
            if (prepared.size >= 64) { item.discard(); throw PresencePrompts.failure("QUOTA_EXCEEDED") }
            sequence.incrementAndGet().toULong().also { prepared[it] = item }
        }
    }
    override fun signPrepared(preparation: ULong): ByteArray = guarded("signPrepared") {
        val item = synchronized(prepared) { prepared[preparation] } ?: throw PresencePrompts.failure("CANCELLED")
        if (!item.started.compareAndSet(false, true)) throw PresencePrompts.failure("FORBIDDEN")
        fun valid() = item.live.get() && item.epoch == cancellation.get() && SystemClock.elapsedRealtime() < item.deadline
        try {
            if (!valid()) throw PresencePrompts.failure("CANCELLED")
            val signature = prompts.signature(str(net.dmsg.android.R.string.security_confirm), approvalTitle(item.reason), item.operation.signature, item.only, item, ::valid)
            if (!valid()) throw PresencePrompts.failure("CANCELLED")
            val signed = P256Signatures.raw(signature.run { update(item.message); sign() })
            if (!valid()) { signed.fill(0); throw PresencePrompts.failure("CANCELLED") }
            signed
        } finally {
            synchronized(prepared) { prepared.remove(preparation) }
            item.live.set(false); item.discard()
        }
    }
    override fun releasePrepared(preparation: ULong) {
        val item = synchronized(prepared) { prepared.remove(preparation) } ?: return
        item.live.set(false)
        prompts.cancel(item)
        if (!item.started.get()) item.discard()
    }
    // Android never authorizes an unspecified future message. These legacy
    // callbacks remain in the shared bridge only for other platform providers.
    override fun authorizeKeys(reason: String, biometryOnly: Boolean, handles: List<ByteArray>): ULong = throw PresencePrompts.failure("SIGNATURE_PREPARATION_REQUIRED")
    override fun signAuthorized(authorization: ULong, handle: ByteArray, message: ByteArray): ByteArray = throw PresencePrompts.failure("SIGNATURE_PREPARATION_REQUIRED")
    override fun releaseAuthorization(authorization: ULong) = Unit
    private fun confirmSignature(): Signature {
        hardwareError(false)?.let { throw PresencePrompts.failure(it) }
        fun generateConfirmKey() {
            val useStrongBox = preferStrongBox(
                context.packageManager.hasSystemFeature("android.hardware.strongbox_keystore"),
                authenticated = true,
                biometryOnly = false,
            )
            fun create(strongBox: Boolean) {
                val spec = KeyGenParameterSpec.Builder(confirmHandle.alias, KeyProperties.PURPOSE_SIGN)
                    .setIsStrongBoxBacked(strongBox)
                    .setAlgorithmParameterSpec(ECGenParameterSpec("secp256r1"))
                    .setDigests(KeyProperties.DIGEST_SHA256)
                    .setUserAuthenticationRequired(true)
                    .setUserAuthenticationParameters(0, KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL)
                    .setInvalidatedByBiometricEnrollment(false)
                    .build()
                KeyPairGenerator.getInstance("EC", "AndroidKeyStore").apply { initialize(spec) }.generateKeyPair()
            }
            KeystoreLock.withStore { store ->
                store.deleteEntry(confirmHandle.alias)
                if (useStrongBox) {
                    try { create(true) }
                    catch (_: StrongBoxUnavailableException) { create(false) }
                    catch (_: ProviderException) { create(false) }
                } else create(false)
            }
        }
        fun openSignature(): Signature =
            Signature.getInstance("SHA256withECDSA").apply { initSign(privateKey(confirmHandle, true)) }
        return try {
            val exists = KeystoreLock.withStore { it.containsAlias(confirmHandle.alias) }
            if (!exists) generateConfirmKey()
            openSignature()
        } catch (_: KeyPermanentlyInvalidatedException) {
            generateConfirmKey()
            openSignature()
        } catch (_: UnrecoverableKeyException) {
            generateConfirmKey()
            openSignature()
        } catch (error: MobileException.Failure) {
            if (error.code != "INTEGRITY_FAILED") throw error
            generateConfirmKey()
            openSignature()
        }
    }

    override fun confirm(requestId: String, digest: String, reason: String) = guarded("confirm") {
        val epoch = cancellation.get()
        require(requestId.isNotEmpty() && requestId.length <= 128 && digest.length == 64)
        val signature = confirmSignature()
        prompts.signature(str(net.dmsg.android.R.string.security_confirm), approvalTitle(reason), signature, false) { epoch == cancellation.get() }
            .run { update("$requestId:$digest".toByteArray()); sign().fill(0) }
    }
    override fun cancelPresence() {
        cancellation.incrementAndGet(); prompts.cancel()
        val preparedIds = synchronized(prepared) { prepared.keys.toList() }
        preparedIds.forEach(::releasePrepared)
    }
    private inline fun <T> guarded(operation: String, block: () -> T): T = try { block() }
    catch (error: MobileException) { throw error }
    catch (_: KeyPermanentlyInvalidatedException) { throw PresencePrompts.failure("INTEGRITY_FAILED") }
    catch (_: UnrecoverableKeyException) { throw PresencePrompts.failure("INTEGRITY_FAILED") }
    catch (_: AEADBadTagException) { throw PresencePrompts.failure("INTEGRITY_FAILED") }
    catch (_: BadPaddingException) { throw PresencePrompts.failure("INTEGRITY_FAILED") }
    catch (_: IllegalArgumentException) { throw PresencePrompts.failure("INTEGRITY_FAILED") }
    catch (error: Exception) {
        android.util.Log.w("AndroidSecurity", "$operation failed: ${error.javaClass.simpleName}")
        throw PresencePrompts.failure("HARDWARE_UNAVAILABLE")
    }
    private companion object {
        val oaep = OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)
    }
}
