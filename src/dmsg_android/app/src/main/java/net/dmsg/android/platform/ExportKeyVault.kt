package net.dmsg.android.platform

import net.dmsg.android.R
import android.app.KeyguardManager
import android.content.Context
import android.security.keystore.*
import java.security.*
import java.security.spec.MGF1ParameterSpec
import java.security.spec.X509EncodedKeySpec
import javax.crypto.Cipher
import javax.crypto.spec.OAEPParameterSpec
import javax.crypto.spec.PSource

internal fun unwrapExportKeyPayload(header: ExportHeader, plain: ByteArray, valid: Boolean): ByteArray {
    check(valid) { "CANCELLED" }
    check(plain.size == 64 && MessageDigest.isEqual(plain.copyOfRange(0, 32), MessageDigest.getInstance("SHA-256").digest(header.binding()))) { "INTEGRITY_FAILED" }
    return plain.copyOfRange(32, 64)
}

/** This alias namespace never contains account roots, device keys or intake keys. */
class ExportKeyVault(private val context: Context, private val prompts: PresencePrompts?) : ExportKeys {
    private fun alias(header: ExportHeader) = context.packageName + ".export." + header.purpose + "." + header.installation + "." + header.id
    private val oaep = OAEPParameterSpec("SHA-256", "MGF1", MGF1ParameterSpec.SHA1, PSource.PSpecified.DEFAULT)
    override fun create(header: ExportHeader): ExportWrappedKey {
        check(context.getSystemService(KeyguardManager::class.java).isDeviceSecure) { "DEVICE_CREDENTIAL_NOT_SET" }
        val alias = alias(header)
        fun generate(strong: Boolean): KeyPair {
            val spec = KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_DECRYPT)
                .setKeySize(2048).setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_RSA_OAEP).setDigests(KeyProperties.DIGEST_SHA256)
                .setUserAuthenticationRequired(true).setUserAuthenticationParameters(0, authenticators(header))
                .setInvalidatedByBiometricEnrollment(header.biometryOnly).setIsStrongBoxBacked(strong).build()
            return KeyPairGenerator.getInstance("RSA", "AndroidKeyStore").apply { initialize(spec) }.generateKeyPair()
        }
        try {
            val strongBox = preferStrongBox(context.packageManager.hasSystemFeature("android.hardware.strongbox_keystore"), authenticated = true, biometryOnly = header.biometryOnly)
            val pair = KeystoreLock.withStore {
                if (strongBox) {
                    try { generate(true) }
                    catch (_: StrongBoxUnavailableException) { generate(false) }
                    catch (_: ProviderException) { generate(false) }
                } else generate(false)
            }
            checkedKey(header)
            val key = ByteArray(32).also(SecureRandom()::nextBytes)
            val payload = MessageDigest.getInstance("SHA-256").digest(header.binding()) + key
            try {
                val public = KeyFactory.getInstance("RSA").generatePublic(X509EncodedKeySpec(pair.public.encoded))
                val wrapped = Cipher.getInstance("RSA/ECB/OAEPPadding").run { init(Cipher.ENCRYPT_MODE, public, oaep); doFinal(payload) }
                return ExportWrappedKey(key.copyOf(), wrapped)
            } finally { key.fill(0); payload.fill(0) }
        } catch (error: Throwable) { KeystoreLock.withStore { it.deleteEntry(alias) }; throw error }
    }
    private fun authenticators(header: ExportHeader) = if (header.biometryOnly) KeyProperties.AUTH_BIOMETRIC_STRONG else KeyProperties.AUTH_BIOMETRIC_STRONG or KeyProperties.AUTH_DEVICE_CREDENTIAL
    private fun checkedKey(header: ExportHeader): Pair<PrivateKey, KeyInfo> {
        val (key, info) = KeystoreLock.withStore { store ->
            val loaded = store.getKey(alias(header), null) as? PrivateKey ?: error("EXPORT_KEY_UNAVAILABLE")
            loaded to KeyFactory.getInstance("RSA", "AndroidKeyStore").getKeySpec(loaded, KeyInfo::class.java)
        }
        check(isHardwareSecurityLevel(info.securityLevel)) { "HARDWARE_UNAVAILABLE" }
        check(info.isUserAuthenticationRequired && info.userAuthenticationValidityDurationSeconds <= 0 && info.userAuthenticationType == authenticators(header)) { "INTEGRITY_FAILED" }
        return key to info
    }

    override fun reusable(header: ExportHeader): Boolean = runCatching {
        val (_, info) = checkedKey(header)
        header.biometryOnly || info.securityLevel != KeyProperties.SECURITY_LEVEL_STRONGBOX
    }.getOrDefault(false)

    override fun open(header: ExportHeader, valid: () -> Boolean): ByteArray {
        check(!context.getSystemService(KeyguardManager::class.java).isDeviceLocked) { "DEVICE_LOCKED" }
        val (key, info) = checkedKey(header)
        val cipher = Cipher.getInstance("RSA/ECB/OAEPPadding").apply { init(Cipher.DECRYPT_MODE, key, oaep) }
        val authorized = checkNotNull(prompts).cipher(if (header.purpose == ExportPurpose.credentials) str(R.string.text_password_autofill_872af78) else str(R.string.text_open_dmsg_copies_206a0b9),
            if (header.purpose == ExportPurpose.credentials) str(R.string.text_authorize_this_password_selection_48c60bf) else str(R.string.text_allow_file_access_for_five_minutes_1287878), cipher, header.biometryOnly, valid)
        val plain = try { authorized.doFinal(header.wrapped) } catch (failure: GeneralSecurityException) {
            if (!header.biometryOnly && info.securityLevel == KeyProperties.SECURITY_LEVEL_STRONGBOX) throw IllegalStateException("EXPORT_KEY_UNAVAILABLE", failure)
            throw failure
        }
        try {
            return unwrapExportKeyPayload(header, plain, valid())
        } finally { plain.fill(0) }
    }
    override fun remove(header: ExportHeader) { KeystoreLock.withStore { it.deleteEntry(alias(header)) } }
}

fun systemExports(context: Context, purpose: ExportPurpose, prompts: PresencePrompts? = null) =
    SystemExportStore(java.io.File(context.noBackupFilesDir, "system/exports/" + purpose.name), purpose, ExportKeyVault(context, prompts))
