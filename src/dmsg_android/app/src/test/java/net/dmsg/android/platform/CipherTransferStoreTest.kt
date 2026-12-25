package net.dmsg.android.platform

import org.junit.Assert.*
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File

class CipherTransferStoreTest {
    @get:Rule val temporary = TemporaryFolder()
    private val account = "040g2081040g2081040g"
    private val id = "ab".repeat(32)
    private val bytes = "only sample ciphertext".toByteArray()
    private fun plan(parts: Int = 1): CipherPlan {
        val now = System.currentTimeMillis().toULong()
        return CipherPlan(id, account, "cd".repeat(32), "GET", "ef".repeat(32), now + 60_000u, (0 until parts).map {
            CipherPart(it.toString(), bytes.size.toLong(), CipherTransferStore.digest(bytes), "https://relay.example.test/mobile-transfer/v1/$account/$id/$it?token=" + "12".repeat(32))
        })
    }

    @Test fun planRejectsExpandedAuthorityAndUnboundedCiphertext() {
        val value = plan()
        value.valid(System.currentTimeMillis().toULong())
        val part = value.parts.single()
        for (url in listOf(part.url.replace("https:", "http:"), part.url + "&redirect=https://evil.test", part.url + "#x", part.url.replace("/$id/", "/../../"), part.url.replace("relay.example.test", "user@relay.example.test"))) {
            assertTrue(url, runCatching { value.copy(parts = listOf(part.copy(url = url))).valid() }.isFailure)
        }
        assertTrue(runCatching { value.copy(parts = listOf(part.copy(size = CipherPlan.MAX_PART + 1))).valid() }.isFailure)
        assertTrue(runCatching { value.copy(parts = listOf(part, part)).valid() }.isFailure)
        assertTrue(runCatching { value.copy(parts = listOf(part.copy(slot = "../key"))).valid() }.isFailure)
        assertTrue(runCatching { value.copy(expires = ULong.MAX_VALUE).valid(System.currentTimeMillis().toULong()) }.isFailure)
        val store = CipherTransferStore(temporary.newFolder(), "installation")
        store.start(value.copy(parts = emptyList()), System.currentTimeMillis().toULong())
        assertTrue(store.snapshot()!!.ready)
        assertEquals(0, store.snapshot()!!.completed.size)
    }

    @Test fun restartRetainsProgressButLateAttemptCannotCommitAndCompletionNeedsForegroundVerification() {
        val root = temporary.newFolder()
        val store = CipherTransferStore(root, "installation")
        val plan = plan(2)
        val initial = store.start(plan, System.currentTimeMillis().toULong())
        val original = store.retry(initial, System.currentTimeMillis().toULong())
        assertTrue(store.receive(id, original.attempt, "0", bytes))
        assertTrue(store.pause(id, original.attempt))
        assertFalse(store.receive(id, original.attempt, "1", bytes))
        val reopened = CipherTransferStore(root, "installation")
        assertEquals(setOf("0"), reopened.snapshot()!!.completed)
        val next = reopened.retry(reopened.snapshot()!!, System.currentTimeMillis().toULong())
        assertFalse(store.complete(id, original.attempt, "1"))
        assertTrue(reopened.receive(id, next.attempt, "1", bytes))
        assertTrue(store.snapshot()!!.ready)
        assertFalse(store.fail(id, next.attempt, "late failure", true))
        assertTrue(File(root, "transfer.json").exists())
        assertArrayEquals(bytes, reopened.verifiedPart(plan, "0"))
        assertTrue(runCatching { CipherTransferStore(root, "different-installation").snapshot() }.isFailure)
        reopened.discard(plan)
        assertNull(store.snapshot())
    }

    @Test fun aLatePauseCannotStopTheRetriedSystemJob() {
        val now = System.currentTimeMillis().toULong()
        val root = temporary.newFolder()
        val store = CipherTransferStore(root, "installation")
        val first = store.retry(store.start(plan(), now), now)
        assertTrue(store.pause(id, first.attempt))
        val next = store.retry(store.snapshot()!!, now)
        assertFalse(store.pause(id, first.attempt, "TRANSFER_STOPPED") { fail("cancelled the replacement") })
        assertTrue(runCatching { store.retry(first, now) }.isFailure)
        assertEquals(next, CipherTransferStore(root, "installation").snapshot())
        val index = File(root, "transfer.json")
        assertTrue(index.readText().contains("\"phase\":\"transferring\""))
        index.writeText(index.readText().replace("\"transferring\"", "\"unknown\""))
        assertEquals("INTEGRITY_FAILED", runCatching { CipherTransferStore(root, "installation").snapshot() }.exceptionOrNull()?.message)
    }

    @Test fun alteredBytesAndExpiredOrRepeatedFailureCannotBePromotedToSuccess() {
        val root = temporary.newFolder()
        val store = CipherTransferStore(root, "installation")
        val plan = plan()
        val now = System.currentTimeMillis().toULong()
        val initial = store.start(plan, now)
        val attempt = store.retry(initial, now).attempt
        assertTrue(runCatching { store.receive(id, attempt, "0", bytes + 0) }.isFailure)
        assertTrue(store.snapshot()!!.completed.isEmpty())
        assertTrue(store.receive(id, attempt, "0", bytes))
        File(root, "$id/0").writeBytes(ByteArray(bytes.size))
        assertTrue(runCatching { store.verifiedPart(plan, "0") }.isFailure)
        store.discard(plan)
        val restarted = store.start(plan, now)
        val retry = store.retry(restarted, now)
        repeat(3) { assertTrue(store.fail(id, retry.attempt, "offline", true)) }
        assertFalse(store.fail(id, retry.attempt, "offline", true))
        assertEquals(CipherPhase.FAILED, store.snapshot()!!.phase)
        assertTrue(runCatching { store.retry(store.snapshot()!!, plan.expires) }.isFailure)
    }

    @Test fun bearerTokenRoundTripsAndStripsQueryTokenFromWireUrl() {
        val bearer = "12".repeat(32)
        val legacy = plan()
        val (legacyUrl, legacyToken) = legacy.requestTarget(legacy.parts.single())
        assertEquals(legacy.parts.single().url, legacyUrl)
        assertNull(legacyToken)

        val bareUrl = legacyUrl.substringBefore('?')
        assertEquals(bareUrl to bearer, legacy.copy(token = bearer).requestTarget(legacy.parts.single()))
        val barePart = legacy.parts.single().copy(url = bareUrl)
        val clean = legacy.copy(parts = listOf(barePart), token = bearer)
        clean.valid(System.currentTimeMillis().toULong())
        assertEquals(bareUrl to bearer, clean.requestTarget(barePart))
        // Persisted JSON retains top-level token across restarts.
        val root = temporary.newFolder()
        val store = CipherTransferStore(root, "installation")
        store.start(clean, System.currentTimeMillis().toULong())
        assertEquals(bearer, CipherTransferStore(root, "installation").snapshot()!!.plan.token)
        // Bare URL without token or mismatched top-level token is rejected.
        assertTrue(runCatching { clean.copy(token = null).valid() }.isFailure)
        assertTrue(runCatching { legacy.copy(token = "34".repeat(32)).valid() }.isFailure)
    }

    @Test fun schedulerSpecsNeverCombinePersistenceWithExpeditedOrUserInitiatedJobs() {
        for (sdk in 31..36) {
            val specs = cipherJobSpecs(sdk)
            assertEquals("sdk=$sdk should have immediate + persisted fallback", 2, specs.size)
            for (spec in specs) {
                assertFalse("sdk=$sdk cannot persist immediate job: $spec", spec.persisted && (spec.userInitiated || spec.expedited))
            }
            if (sdk >= 34) {
                assertTrue(specs[0].userInitiated && !specs[0].expedited && !specs[0].persisted)
            } else {
                assertTrue(specs[0].expedited && !specs[0].userInitiated && !specs[0].persisted)
            }
            assertTrue(specs[1].persisted && !specs[1].userInitiated && !specs[1].expedited)
        }
    }
}
