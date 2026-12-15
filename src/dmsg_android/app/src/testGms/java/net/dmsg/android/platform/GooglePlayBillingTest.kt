package net.dmsg.android.platform

import com.android.billingclient.api.Purchase
import net.dmsg.android.core.*
import org.junit.Assert.*
import org.junit.Test
import java.io.IOException
import java.nio.file.Files
import javax.crypto.AEADBadTagException
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

class GooglePlayBillingTest {
    private val pkg = "net.dmsg.android"
    private val owner = PlayAccount("wqqa6-3aaaa-aaaaj-qsjvq-cai", "dbckt3mu97gecq800000", playDigest("dmsg/google-play/account/1\nwqqa6-3aaaa-aaaaj-qsjvq-cai\ndbckt3mu97gecq800000"))
    private val contract = "11".repeat(32)
    private val cipher = object : PurchaseSealer {
        private val key = SecretKeySpec(ByteArray(32) { 9 }, "AES")
        override fun seal(bytes: ByteArray): ByteArray = Cipher.getInstance("AES/GCM/NoPadding").run { init(Cipher.ENCRYPT_MODE, key); iv + doFinal(bytes) }
        override fun open(bytes: ByteArray): ByteArray = Cipher.getInstance("AES/GCM/NoPadding").run { init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes.copyOfRange(0, 12))); doFinal(bytes, 12, bytes.size - 12) }
    }

    @Test fun subscriptionPurchaseWithoutProfileIdNormalizesEmptyBillingIdentifierAndPersists() {
        val raw = """{
            "orderId":"GPA.3382-9214-8910-12345",
            "packageName":"$pkg",
            "productId":"net.dmsg.android.plus.annual",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.AO-J1Oz_test_subscription_token",
            "quantity":1,
            "autoRenewing":true,
            "obfuscatedAccountId":"${owner.binding}",
            "acknowledged":false
        }"""
        val sdkPurchase = Purchase(raw, "sig")
        // Verify the underlying Billing Library behavior that triggered the regression.
        assertEquals("", sdkPurchase.accountIdentifiers?.obfuscatedProfileId)
        assertTrue(matchesPlayLaunch(sdkPurchase, "net.dmsg.android.plus.annual", owner.binding))
        assertFalse(matchesPlayLaunch(sdkPurchase, "net.dmsg.android.pro.annual", owner.binding))
        assertFalse(matchesPlayLaunch(sdkPurchase, "net.dmsg.android.plus.annual", "0".repeat(64)))

        val converted = convertPlayPurchase(pkg, sdkPurchase, PlayKind.SUBSCRIPTION)
        assertEquals(1, converted.size)
        val item = converted.single()
        assertEquals("net.dmsg.android.plus.annual", item.product)
        assertEquals(owner.binding, item.binding)
        assertNull(item.profile)
        assertFalse(item.pending)
        assertEquals("GPA.3382-9214-8910-12345", item.order)

        val root = Files.createTempDirectory("dmsg-play-billing-test").toFile()
        try {
            val store = PlayPurchaseStore(root, cipher)
            store.bind(owner)
            store.enqueue(item, owner)
            val persisted = PlayPurchaseStore(root, cipher).pending(owner).single()
            assertEquals(item.token, persisted.purchase.token)
            assertEquals(owner, persisted.owner)
            assertNull(persisted.purchase.profile)
        } finally { root.deleteRecursively() }
    }

    @Test fun outOfAppSubscriptionWithoutAccountIdentifiersNormalizesBothToNull() {
        val raw = """{
            "packageName":"$pkg",
            "productIds":["net.dmsg.android.plus.annual"],
            "purchaseTime":1796992920000,
            "purchaseState":4,
            "purchaseToken":"opaque.pending_token"
        }"""
        val sdkPurchase = Purchase(raw, "sig")
        assertEquals("", sdkPurchase.accountIdentifiers?.obfuscatedAccountId)
        assertTrue(matchesPlayLaunch(sdkPurchase, "net.dmsg.android.plus.annual", owner.binding))
        assertEquals("", sdkPurchase.accountIdentifiers?.obfuscatedProfileId)

        val item = convertPlayPurchase(pkg, sdkPurchase, PlayKind.SUBSCRIPTION).single()
        assertNull(item.binding)
        assertNull(item.profile)
        assertTrue(item.pending)
        assertNull(item.order)
    }

    @Test fun storagePurchasePreservesBothAccountAndProfileBindings() {
        val raw = """{
            "orderId":"GPA.3382-9214-8910-99999",
            "packageName":"$pkg",
            "productId":"net.dmsg.android.storage.100g",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.storage_token",
            "quantity":1,
            "obfuscatedAccountId":"${owner.binding}",
            "obfuscatedProfileId":"$contract"
        }"""
        val item = convertPlayPurchase(pkg, Purchase(raw, "sig"), PlayKind.STORAGE).single()
        assertEquals(owner.binding, item.binding)
        assertEquals(contract, item.profile)
        assertFalse(item.pending)
    }

    @Test fun subscriptionWithPendingUpdateConvertsBothEntries() {
        val raw = """{
            "orderId":"GPA.3382-9214-8910-12345..0",
            "packageName":"$pkg",
            "productId":"net.dmsg.android.plus.annual",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.current_token",
            "obfuscatedAccountId":"${owner.binding}",
            "pendingPurchaseUpdate":{
                "productIds":["net.dmsg.android.pro.annual"],
                "purchaseToken":"opaque.next_token"
            }
        }"""
        val sdkPurchase = Purchase(raw, "sig")
        assertTrue(matchesPlayLaunch(sdkPurchase, "net.dmsg.android.pro.annual", owner.binding))
        val items = convertPlayPurchase(pkg, sdkPurchase, PlayKind.SUBSCRIPTION)
        assertEquals(2, items.size)
        assertEquals("net.dmsg.android.plus.annual", items[0].product)
        assertFalse(items[0].pending)
        assertEquals("net.dmsg.android.pro.annual", items[1].product)
        assertTrue(items[1].pending)
        assertEquals(owner.binding, items[1].binding)
        assertNull(items[1].profile)
    }

    @Test fun invalidNonEmptyIdentifiersAndUnsupportedPurchasesAreStillRejected() {
        val badProfile = Purchase("""{
            "packageName":"$pkg",
            "productId":"net.dmsg.android.plus.annual",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.bad_profile",
            "obfuscatedAccountId":"${owner.binding}",
            "obfuscatedProfileId":"not-a-sha256"
        }""", "sig")
        assertEquals("INTEGRITY_FAILED", assertThrows(IllegalStateException::class.java) {
            convertPlayPurchase(pkg, badProfile, PlayKind.SUBSCRIPTION)
        }.message)

        val badAccount = Purchase("""{
            "packageName":"$pkg",
            "productId":"net.dmsg.android.plus.annual",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.bad_account",
            "obfuscatedAccountId":"not-a-sha256"
        }""", "sig")
        assertEquals("INTEGRITY_FAILED", assertThrows(IllegalStateException::class.java) {
            convertPlayPurchase(pkg, badAccount, PlayKind.SUBSCRIPTION)
        }.message)

        val multiProduct = Purchase("""{
            "packageName":"$pkg",
            "productIds":["net.dmsg.android.plus.annual","net.dmsg.android.pro.annual"],
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.multi"
        }""", "sig")
        assertEquals("PLAY_UNSUPPORTED_PURCHASE", assertThrows(IllegalStateException::class.java) {
            convertPlayPurchase(pkg, multiProduct, PlayKind.SUBSCRIPTION)
        }.message)

        val wrongPackage = Purchase("""{
            "packageName":"com.example.other",
            "productId":"net.dmsg.android.plus.annual",
            "purchaseTime":1796992920000,
            "purchaseState":0,
            "purchaseToken":"opaque.wrong_pkg"
        }""", "sig")
        assertEquals("PLAY_UNSUPPORTED_PURCHASE", assertThrows(IllegalStateException::class.java) {
            convertPlayPurchase(pkg, wrongPackage, PlayKind.SUBSCRIPTION)
        }.message)
    }

    @Test fun listenerErrorPreservesKnownCodesAndDefaultsStorageFailures() {
        assertEquals("INTEGRITY_FAILED", playListenerError(IllegalStateException("INTEGRITY_FAILED")))
        assertEquals("PLAY_UNSUPPORTED_PURCHASE", playListenerError(IllegalStateException("PLAY_UNSUPPORTED_PURCHASE")))
        assertEquals("ACCOUNT_MISMATCH", playListenerError(IllegalStateException("ACCOUNT_MISMATCH")))
        assertEquals("PLAY_SERVICE_UNAVAILABLE", playListenerError(IllegalStateException("PLAY_SERVICE_UNAVAILABLE")))
        assertEquals("PAYMENT_STORAGE_UNAVAILABLE", playListenerError(IllegalStateException("PAYMENT_STORAGE_UNAVAILABLE")))
        assertEquals("PAYMENT_STORAGE_UNAVAILABLE", playListenerError(AEADBadTagException("bad tag")))
        assertEquals("PAYMENT_STORAGE_UNAVAILABLE", playListenerError(IOException("disk full")))
        assertEquals("PAYMENT_STORAGE_UNAVAILABLE", playListenerError(IllegalStateException("unexpected")))
    }
}
