package net.dmsg.android.platform

import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import net.dmsg.android.core.*
import org.junit.Assert.*
import org.junit.Test
import org.json.JSONObject
import java.io.File
import java.io.IOException
import java.nio.file.Files

class PushDeliveryStoreTest {
    private val account = "040g2081040g2081040g"
    private val installation = "a".repeat(64)
    private val registration = "b".repeat(64)
    private val tokenHash = "c".repeat(64)
    private val systemId = "d".repeat(64)

    private fun notice(eventId: String, now: Long, expires: Long = now + 60_000L): RemoteNotice =
        checkNotNull(
            RemoteNotice.parse(
                mapOf(
                    "version" to "1",
                    "route" to installation + "1".repeat(64),
                    "registration" to registration,
                    "event_id" to eventId,
                    "system_id" to systemId,
                    "category" to "message",
                    "generic" to "message",
                    "sound" to "true",
                    "expires" to expires.toString(),
                ),
                now,
            ),
        )

    private fun eventHex(index: Int): String = "%064x".format(index)

    @Test fun anOldInactiveRegistrationCannotSuspendNewConsent() {
        val dir = Files.createTempDirectory("dmsg-push-consent-test").toFile()
        try {
            val store = PushDeliveryStore(File(dir, "push-delivery-v1.json"))
            val old = store.sequence()
            store.consent(account)
            assertFalse(store.forget(account, old))
            assertTrue(store.canRegister(account))
            assertTrue(store.forget(account, store.sequence()))
            assertFalse(store.canRegister(account))
        } finally { dir.deleteRecursively() }
    }

    @Test fun evictsOldestEventWhenSeenCacheReachesLimitInsteadOfSilencingNewEvents() {
        val dir = Files.createTempDirectory("dmsg-push-store-test").toFile()
        try {
            val store = PushDeliveryStore(File(dir, "push-delivery-v1.json"))
            val now = System.currentTimeMillis()
            for (i in 1..1024) {
                assertFalse("event $i should be fresh", store.seen(notice(eventHex(i), now, now + 60_000L + i), now))
            }
            // Existing entry is still detected as repeated.
            assertTrue(store.seen(notice(eventHex(1024), now, now + 60_000L + 1024), now))
            // 1025th distinct event evicts the earliest-expiring entry (index 1) and is treated as fresh.
            assertFalse("1025th distinct event must not be falsely silenced", store.seen(notice(eventHex(1025), now, now + 120_000L), now))
            assertTrue("1025th event should now be marked repeated", store.seen(notice(eventHex(1025), now, now + 120_000L), now))
            assertFalse("oldest evicted event (1) is no longer cached", store.seen(notice(eventHex(1), now, now + 130_000L), now))
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun deliverChecksLeaseAndTracksDeduplicationInSinglePass() {
        val dir = Files.createTempDirectory("dmsg-push-deliver-test").toFile()
        try {
            val store = PushDeliveryStore(File(dir, "push-delivery-v1.json"))
            store.consent(account)
            val global = NoticeGlobal(1u, true, null, null, true, "all")
            val accountPrefs = NoticeAccount(1u, true, noticeCategories.associateWith { NoticeCategory(true, it == "message") }, emptyMap(), 1u)
            val prefsJson = """{"account_id":"$account","global":${global.json()},"account":${accountPrefs.json()},"remote_supported":true,"global_pending_sync":false,"global_conflict":false,"account_conflict":false,"registration_required":false}"""
            val prefs = parseNoticePreferences(Json.parseToJsonElement(prefsJson))
            val now = System.currentTimeMillis()
            val lease = PushDeliveryStore.Lease(account, installation, registration, 1uL, now + 3_600_000L, tokenHash, prefs)
            assertTrue(store.put(lease, prefsJson, store.sequence()))

            val event = notice(eventHex(42), now)
            var delivered: Pair<Boolean, Boolean>? = null
            assertTrue(store.deliver(event, now) { sound, repeated -> delivered = sound to repeated })
            assertEquals(true to false, delivered)

            delivered = null
            assertTrue(store.deliver(event, now) { sound, repeated -> delivered = sound to repeated })
            assertEquals(true to true, delivered)
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun anUnsyncedEditAppliesHereAtOnceAndKeepsOtherCategoriesArriving() {
        val dir = Files.createTempDirectory("dmsg-push-edit-test").toFile()
        try {
            val store = PushDeliveryStore(File(dir, "push-delivery-v1.json"))
            store.consent(account)
            val global = NoticeGlobal(1u, true, null, null, true, "all")
            val saved = NoticeAccount(1u, true, noticeCategories.associateWith { NoticeCategory(true, false) }, emptyMap(), 1u)
            val prefsJson = """{"account_id":"$account","global":${global.json()},"account":${saved.json()},"remote_supported":true,"global_pending_sync":false,"global_conflict":false,"account_conflict":false,"registration_required":false}"""
            val prefs = parseNoticePreferences(Json.parseToJsonElement(prefsJson))
            val now = System.currentTimeMillis()
            assertTrue(store.put(PushDeliveryStore.Lease(account, installation, registration, 1uL, now + 3_600_000L, tokenHash, prefs), prefsJson, store.sequence()))

            // An upgrade may find a lease predating the last offline edit.
            val file = File(dir, "push-delivery-v1.json")
            file.writeText(JSONObject(file.readText()).put("pending", JSONObject().put(account, true)).toString())
            assertTrue(store.blocked(account))
            assertFalse(store.permitted(notice(eventHex(6), now), now))

            // The service has not seen this revision; the conversation still arrives, now with sound.
            store.edit(prefs.copy(account = saved.copy(revision = 2u, categories = saved.categories + ("message" to NoticeCategory(true, true)) + ("action" to NoticeCategory(false, false)))))
            assertFalse(store.blocked(account))
            var sound: Boolean? = null
            assertTrue(store.deliver(notice(eventHex(7), now), now) { audible, _ -> sound = audible })
            assertEquals(true, sound)

            store.edit(prefs.copy(account = saved.copy(revision = 3u, categories = saved.categories + ("message" to NoticeCategory(false, false)))))
            assertFalse(store.permitted(notice(eventHex(8), now), now))
            store.edit(prefs.copy(account = saved.copy(revision = 4u, enabled = false)))
            assertNull(store.lease(account))
        } finally { dir.deleteRecursively() }
    }

    @Test fun registrationPolicyReadsSequenceConsentAndSuspensionAtomically() {
        val dir = Files.createTempDirectory("dmsg-push-policy-test").toFile()
        try {
            val store = PushDeliveryStore(File(dir, "push-delivery-v1.json"))
            val initial = store.registrationPolicy(account)
            assertEquals(0L, initial.sequence)
            assertFalse(initial.consented)
            assertTrue(initial.canRegister)

            store.consent(account)
            val consented = store.registrationPolicy(account)
            assertEquals(initial.sequence + 1L, consented.sequence)
            assertTrue(consented.consented)
            assertTrue(consented.canRegister)

            assertTrue(store.forget(account, consented.sequence))
            val suspended = store.registrationPolicy(account)
            assertEquals(consented.sequence + 1L, suspended.sequence)
            assertTrue(suspended.consented)
            assertFalse(suspended.canRegister)
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun pushCleanupFailureDoesNotAbortLogoutOrRemovalWhileCancellationPropagates() = runBlocking {
        val failed = CompletableDeferred<Unit>().apply { completeExceptionally(IOException("disk full")) }
        awaitPushCleanup(failed)

        val cancelled = CompletableDeferred<Unit>().apply { cancel(CancellationException("stop")) }
        assertThrows(CancellationException::class.java) {
            runBlocking { awaitPushCleanup(cancelled) }
        }
        Unit
    }
}
