package net.dmsg.android.platform

import kotlinx.serialization.json.Json
import net.dmsg.android.core.parseHardware
import org.junit.Assert.*
import org.junit.Test
import java.security.SecureRandom
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.spec.GCMParameterSpec

class AndroidSecurityTest {
    private val aesHandle = """{"v":1,"kind":"aes-gcm-256-v1","alias":"dmsg.net.dmsg.android.inst.aes-gcm-256-v1.abc","biometry_only":false}""".toByteArray()
    private val rsaHandle = """{"v":1,"kind":"rsa-oaep-v1","alias":"dmsg.net.dmsg.android.inst.rsa-oaep-v1.def","biometry_only":true}""".toByteArray()

    @Test fun aesGcmEnvelopeRoundTripsAndRejectsTamperedHandleOrContext() {
        val key = KeyGenerator.getInstance("AES").apply { init(256) }.generateKey()
        val secret = ByteArray(32).also(SecureRandom()::nextBytes)
        val payload = PresenceCipherCodec.buildPayload(aesHandle, secret)
        assertEquals(64, payload.size)

        val enc = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.ENCRYPT_MODE, key)
            updateAAD(aesHandle)
        }
        val ct = enc.doFinal(payload)
        val context = PresenceCipherCodec.packAesContext(enc.iv, ct)
        assertEquals(PresenceCipherCodec.AES_CONTEXT_BYTES, context.size)
        assertEquals(93, context.size)
        assertEquals(2.toByte(), context[0])

        val (iv, body) = PresenceCipherCodec.unpackAesContext(context)
        val dec = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(PresenceCipherCodec.AES_TAG_BITS, iv))
            updateAAD(aesHandle)
        }
        val opened = PresenceCipherCodec.extractSecret(aesHandle, dec.doFinal(body))
        assertArrayEquals(secret, opened)

        // Wrong AAD (substituted handle) must fail GCM authentication.
        val badAad = Cipher.getInstance("AES/GCM/NoPadding").apply {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(PresenceCipherCodec.AES_TAG_BITS, iv))
            updateAAD(rsaHandle)
        }
        assertThrows(AEADBadTagException::class.java) { badAad.doFinal(body) }

        // Tampered version byte or truncated context must be rejected.
        val wrongVersion = context.copyOf().also { it[0] = 1 }
        assertThrows(IllegalArgumentException::class.java) { PresenceCipherCodec.unpackAesContext(wrongVersion) }
        assertThrows(IllegalArgumentException::class.java) { PresenceCipherCodec.unpackAesContext(context.copyOf(92)) }

        // Mismatched handle digest inside payload must be rejected even if decrypted.
        assertThrows(IllegalArgumentException::class.java) { PresenceCipherCodec.extractSecret(rsaHandle, payload) }
    }

    @Test fun slotTierIdentifiesAesAndLegacyRsaHandles() {
        assertEquals("aes-gcm-256-v1", PresenceCipherCodec.slotTier(aesHandle))
        assertEquals("rsa-oaep-v1", PresenceCipherCodec.slotTier(rsaHandle))
        assertNull(PresenceCipherCodec.slotTier("""{"v":1,"kind":"approval-p256-v1"}""".toByteArray()))
        assertNull(PresenceCipherCodec.slotTier(byteArrayOf()))
    }

    @Test fun hardwareSecurityParserReadsOptionalHardwareAndBoundTiers() {
        val element = Json.parseToJsonElement(
            """
            {
              "available": true,
              "can_manage_policy": true,
              "device_bound": true,
              "bound_key_available": true,
              "biometry": true,
              "hardware_tier": "aes-gcm-256-v1",
              "bound_tier": "rsa-oaep-v1",
              "key": null,
              "waiting": [],
              "policy": [],
              "devices": [],
              "bound_biometry_only": false,
              "unprotected": { "background_online": false, "resident_agents": 0 }
            }
            """.trimIndent()
        )
        val parsed = parseHardware(element)
        assertEquals("aes-gcm-256-v1", parsed.hardwareTier)
        assertEquals("rsa-oaep-v1", parsed.boundTier)
    }
}
