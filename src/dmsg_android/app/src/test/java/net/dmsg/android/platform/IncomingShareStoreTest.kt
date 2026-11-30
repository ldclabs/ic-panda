package net.dmsg.android.platform

import kotlinx.serialization.json.*
import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.ByteArrayInputStream
import java.io.File
import java.util.UUID
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec

class IncomingShareStoreTest {
    @get:Rule val temporary = TemporaryFolder()
    private class TestBox(seed: Byte = 7) : IncomingSealer {
        private val key = SecretKeySpec(ByteArray(32) { seed }, "AES")
        override fun seal(scope: String, bytes: ByteArray): ByteArray {
            val cipher = Cipher.getInstance("AES/GCM/NoPadding").apply { init(Cipher.ENCRYPT_MODE, key); updateAAD(scope.toByteArray()) }
            return cipher.iv + cipher.doFinal(bytes)
        }
        override fun open(scope: String, bytes: ByteArray): ByteArray = Cipher.getInstance("AES/GCM/NoPadding").run {
            init(Cipher.DECRYPT_MODE, key, GCMParameterSpec(128, bytes.copyOfRange(0, 12))); updateAAD(scope.toByteArray()); doFinal(bytes, 12, bytes.size - 12)
        }
    }
    private val account = "040g2081040g2081040g"
    private val source = CipherTransferStore.digest("sample provider".toByteArray())

    @Test fun aNewSystemShareKeepsOnlyItsOwnSelectionAndCanResendTheSameSource() {
        val folder = temporary.newFolder()
        val store = IncomingShareStore(folder, TestBox())
        fun stage(name: String, batch: String) = store.stage(name.byteInputStream(), name, "application/octet-stream",
            name.length.toLong(), source, batch) { true }!!
        val firstBatch = UUID.randomUUID().toString()
        val secondBatch = UUID.randomUUID().toString()
        store.beginBatch(firstBatch)
        val first = stage("one.png", firstBatch)
        val second = stage("two.pdf", firstBatch)
        store.finishBatch(firstBatch)
        assertEquals(listOf(first, second), IncomingShareStore(folder, TestBox()).list())
        val claimed = store.claim(first.id, account, "receipts")
        assertEquals(mapOf(claimed.id to listOf(claimed), firstBatch to listOf(second)), store.list().groupBy(IncomingShare::reviewGroup))
        store.removeSent(listOf(first, second))
        assertEquals(listOf(claimed), store.list())
        store.beginBatch(secondBatch)
        val repeated = stage("two.pdf", secondBatch)
        val next = stage("three.png", secondBatch)
        store.finishBatch(secondBatch)
        assertEquals(listOf(repeated, next), store.list().filter { it.batch == secondBatch })
        store.removeSent(listOf(second))
        val empty = UUID.randomUUID().toString()
        store.beginBatch(empty)
        store.finishBatch(empty)
        assertEquals(listOf(claimed), store.list())
    }

    @Test fun repeatedSharesWithDifferentUrisKeepOnePendingCopy() {
        val root = temporary.newFolder()
        val store = IncomingShareStore(root, TestBox())
        val name = "Screenshot.png"
        val data = byteArrayOf(1, 2, 3)
        val otherUri = CipherTransferStore.digest("another picker URI".toByteArray())
        val first = store.stage(data.inputStream(), name, "image/png", 3, source) { true }!!
        val reopened = IncomingShareStore(root, TestBox())
        assertNull(reopened.stage(data.inputStream(), name, "image/png", null, otherUri) { true })
        assertEquals(listOf(first), reopened.list())
        assertEquals(listOf(first.id), root.listFiles()!!.filter(File::isDirectory).map { it.name })
        val edited = reopened.stage(byteArrayOf(1, 2, 4).inputStream(), name, "image/png", 3, otherUri) { true }!!
        assertNull(reopened.stage(data.inputStream(), "Another.png", "image/png", 3, otherUri) { true })
        assertEquals(listOf(first, edited), reopened.list())
        reopened.remove(first.id)
        assertNull(reopened.stage(data.inputStream(), name, "image/png", 3, otherUri) { true })
    }

    @Test fun openingAnOldQueueConsolidatesUnclaimedCopiesAndKeepsClaimedImports() {
        val root = temporary.newFolder()
        val box = TestBox()
        val store = IncomingShareStore(root, box)
        val data = byteArrayOf(1, 2, 3)
        fun stage(name: String, bytes: ByteArray = data) = store.stage(bytes.inputStream(), name, "application/octet-stream", 3, source) { true }!!
        val first = stage("Screenshot.png")
        val duplicate = stage("second.png")
        val camera = byteArrayOf(1, 2, 4)
        val unclaimed = stage("Camera.png", camera)
        val claimed = store.claim(stage("claimed.png", camera).id, account, "chosen-folder")

        // Recreate a 1.1.0 index with two pairs of copies.
        // The sealed parts are scoped to their ID and are already in the legacy format.
        val index = File(root, "pending.sealed")
        val old = Json.parseToJsonElement(box.open("index", index.readBytes()).decodeToString()).jsonObject
        val rows = old.getValue("entries").jsonArray.map { row -> JsonObject(row.jsonObject + ("mime" to JsonPrimitive("image/png"))) }
        val legacy = JsonObject(old + ("entries" to JsonArray(rows)))
        index.writeBytes(box.seal("index", legacy.toString().toByteArray()))

        val reopened = IncomingShareStore(root, box)
        val original = first.copy(mime = "image/png")
        assertEquals(listOf(original, unclaimed.copy(mime = "image/png"), claimed.copy(mime = "image/png")), reopened.list())
        assertFalse(File(root, duplicate.id).exists())
        assertArrayEquals(data, reopened.image(original))
        assertNull(reopened.stage(data.inputStream(), first.name, "image/png", 3, source) { true })
        assertNull(reopened.stage(camera.inputStream(), unclaimed.name, "image/png", 3, source) { true })
        reopened.claim(first.id, account, "root")
        val repeated = reopened.stage(data.inputStream(), duplicate.name, "image/png", 3, source) { true }!!
        assertNull(repeated.account)
        assertArrayEquals(data, reopened.image(repeated))
        assertEquals(reopened.list(), IncomingShareStore(root, box).list())
    }

    @Test fun aRepeatedShareCanBeImportedIntoAnotherAccountWhileTheOriginalIsClaimed() {
        val store = IncomingShareStore(temporary.newFolder(), TestBox())
        val data = byteArrayOf(1, 2, 3)
        fun stage(uri: String) = store.stage(data.inputStream(), "Screenshot.png", "image/png", 3, uri) { true }
        val first = store.claim(stage(source)!!.id, account, "original-folder")
        val second = stage(source)!!
        assertNotEquals(first.id, second.id)
        assertNull(second.account)
        assertNull(stage(CipherTransferStore.digest("other URI".toByteArray())))
        val otherAccount = "081040g2081040g20810"
        val claimed = store.claim(second.id, otherAccount, "other-folder")
        assertEquals(listOf(first, claimed), store.list())
        assertEquals(otherAccount, claimed.account)
        assertEquals("other-folder", claimed.folder)
    }

    @Test fun aGenericDeliveryDoesNotHideAnImagePreviewWithTheSameName() {
        val store = IncomingShareStore(temporary.newFolder(), TestBox())
        val data = byteArrayOf(1, 2, 3)
        val generic = store.stage(data.inputStream(), "Screenshot.png", "application/octet-stream", 3, source) { true }!!
        val image = store.stage(data.inputStream(), generic.name, "image/png", 3, source) { true }!!
        assertArrayEquals(data, store.image(image))
    }

    @Test fun intakeStaysEncryptedAndAClaimedImportRetainsItsAccountFolderAndReceipt() {
        val root = temporary.newFolder()
        val data = "Private sample phrase stored only as ciphertext.".toByteArray()
        val store = IncomingShareStore(root, TestBox())
        val entry = store.stage(ByteArrayInputStream(data), "Sample draft.txt", "text/plain", data.size.toLong(), source) { true }!!
        for (file in root.walkTopDown().filter(File::isFile)) {
            assertFalse(file.name, file.readBytes().toString(Charsets.ISO_8859_1).contains("Private sample phrase"))
            assertFalse(file.name, file.readBytes().toString(Charsets.ISO_8859_1).contains("Sample draft.txt"))
        }
        val reopened = IncomingShareStore(root, TestBox())
        assertEquals(entry, reopened.list().single())
        assertTrue(reopened.pendingReview())
        reopened.acknowledgeReview()
        assertFalse(reopened.pendingReview())
        val claimed = reopened.claim(entry.id, account, "chosen-folder")
        assertEquals(claimed, reopened.claim(entry.id, account, "different-folder"))
        assertTrue(runCatching { reopened.claim(entry.id, "081040g2081040g20810", "root") }.isFailure)
        val target = File(temporary.newFolder(), "import.txt")
        reopened.materialize(claimed, target) { true }
        assertArrayEquals(data, target.readBytes())
        reopened.remove(entry.id)
        assertNull(reopened.stage(ByteArrayInputStream(data), "Sample draft.txt", "text/plain", data.size.toLong(), source) { true })
        assertTrue(reopened.list().isEmpty())
    }

    @Test fun partialOrAlteredSourceCannotBecomeAnImportableFile() {
        val root = temporary.newFolder()
        val store = IncomingShareStore(root, TestBox())
        val data = ByteArray(IncomingShareStore.PART + 3) { (it % 251).toByte() }
        assertTrue(runCatching { store.stage(ByteArrayInputStream(data), "changed.dat", "application/octet-stream", 12, source) { true } }.isFailure)
        assertTrue(store.list().isEmpty())
        val item = store.stage(ByteArrayInputStream(data), "../file.dat", "application/octet-stream", data.size.toLong(), source) { true }!!
        assertFalse(item.name.contains('/'))
        assertEquals(2, item.parts)
        assertArrayEquals(data.copyOfRange(IncomingShareStore.PART, data.size), store.nearbyChunk(item, IncomingShareStore.PART.toULong(), 3u))
        assertNull(store.list().single().account)
        val claimed = store.claim(item.id, account, "root")
        assertTrue(runCatching { store.nearbyChunk(item, 0uL, IncomingShareStore.PART.toUInt()) }.isFailure)
        File(root, item.id + "/1").writeBytes(ByteArray(31))
        val destination = File(temporary.newFolder(), "partial")
        assertTrue(runCatching { store.materialize(claimed, destination) { true } }.isFailure)
        assertFalse(destination.exists())
        assertTrue(runCatching { IncomingShareStore(root, TestBox(8)).list() }.isFailure)
    }

    @Test fun aBlockedProviderDoesNotHoldTheQueueLockOrResurrectADiscardedCopy() {
        val store = IncomingShareStore(temporary.newFolder(), TestBox())
        val entered = java.util.concurrent.CountDownLatch(1)
        val release = java.util.concurrent.CountDownLatch(1)
        val pool = java.util.concurrent.Executors.newFixedThreadPool(2)
        val input = object : java.io.InputStream() {
            private var supplied = false
            override fun read(): Int = -1
            override fun read(buffer: ByteArray, offset: Int, length: Int): Int {
                if (supplied) return -1
                entered.countDown()
                check(release.await(5, java.util.concurrent.TimeUnit.SECONDS))
                buffer[offset] = 'x'.code.toByte(); supplied = true
                return 1
            }
        }
        val writer = pool.submit(java.util.concurrent.Callable { runCatching { store.stage(input, "blocked.txt", "text/plain", 1, source) { true } } })
        try {
            assertTrue(entered.await(2, java.util.concurrent.TimeUnit.SECONDS))
            val reader = pool.submit(java.util.concurrent.Callable {
                val entry = store.list().single()
                assertFalse(entry.complete)
                store.remove(entry.id)
            })
            reader.get(2, java.util.concurrent.TimeUnit.SECONDS)
            release.countDown()
            assertTrue(writer.get(2, java.util.concurrent.TimeUnit.SECONDS).isFailure)
            assertTrue(store.list().isEmpty())
        } finally { release.countDown(); pool.shutdownNow() }
    }

    @Test fun providerAndQueueLimitsAreAppliedBeforeSavingAnotherSource() {
        val store = IncomingShareStore(temporary.newFolder(), TestBox())
        assertTrue(runCatching { store.stage(ByteArrayInputStream(byteArrayOf()), "large", "application/octet-stream", IncomingShareStore.MAX_FILE + 1, source) { true } }.isFailure)
        repeat(10) {
            val data = "sample $it".toByteArray()
            store.stage(ByteArrayInputStream(data), "$it.txt", "text/plain", data.size.toLong(), CipherTransferStore.digest(data)) { true }
        }
        assertEquals(10, store.list().size)
        store.acknowledgeReview()
        val repeat = "sample 0".toByteArray()
        assertNull(store.stage(repeat.inputStream(), "0.txt", "text/plain", null, source) { true })
        assertTrue(store.pendingReview())
        assertTrue(runCatching { store.stage("sample X".byteInputStream(), "0.txt", "text/plain", null, source) { true } }.isFailure)
        assertTrue(runCatching { store.stage(ByteArrayInputStream(byteArrayOf()), "another", "text/plain", 0, source) { true } }.isFailure)
        assertEquals(10, store.list().size)
    }
}
