package net.dmsg.android.core

import kotlinx.coroutines.Job
import org.junit.Assert.*
import org.junit.Test

class ReadStoreTest {
    @Test fun staleRefreshKeepsSavedValuesButNotAuthorization() {
        val store = ReadStore<String>()
        val old = store.begin()
        assertTrue(store.refreshing(old, "cached"))
        assertEquals("cached", store.value())
        assertTrue(store.state.value is ReadState.Loading)
        val current = store.begin()
        assertFalse(store.refreshing(old, "wrong"))
        store.fail(current, "NETWORK_UNAVAILABLE")
        assertEquals("cached", store.value())
        assertTrue(store.state.value is ReadState.Stale)
        store.reset()
        assertFalse(store.accept(current, "stale session"))
    }

    @Test fun trustedAbsenceClearsSavedDataAndColdHardwareIsNotStale() {
        val store = ReadStore<String>()
        val old = store.begin()
        store.accept(old, "old")
        val current = store.begin()
        assertTrue(store.absent(current))
        assertNull(store.value())
        assertTrue(store.state.value is ReadState.Empty)
        assertFalse(store.accept(old, "late"))
        val hardware = store.begin()
        store.refreshing(hardware, "local", observed = false)
        store.fail(hardware, "NETWORK_UNAVAILABLE")
        assertTrue(store.state.value is ReadState.Failed)
        assertEquals("local", store.value())
    }

    @Test fun coalescedMailRetryHonorsTheFailureClass() {
        for (code in listOf("NETWORK_UNAVAILABLE", "UNAVAILABLE", "TIMEOUT", "EXECUTION_UNKNOWN", "RESULT_EXPIRED", "POLICY_STALE")) {
            assertEquals(5_000L, mailRetryDelay(code, 0))
            assertEquals(60_000L, mailRetryDelay(code, 4))
        }
        assertEquals(60_000L, mailRetryDelay("SYNC_BUSY", 0))
        assertNull(mailRetryDelay("FORBIDDEN", 0))
        assertTrue(advanceMailRetry("NETWORK_UNAVAILABLE", true))
        assertTrue(advanceMailRetry("TIMEOUT", true))
        assertFalse(advanceMailRetry("NETWORK_UNAVAILABLE", false))
        assertFalse(advanceMailRetry("SYNC_BUSY", true))
    }

    @Test fun pendingMailUsesOnlyDirectRecipientsWithoutCloudPromotion() {
        val input = EmailComposeInput(to = listOf("dbejn3uu97gecq800000"))
        assertTrue(canQueueEmail(input))
        assertFalse(canQueueEmail(input.copy(confirmPlaintextRecipients = true)))
        assertFalse(canQueueEmail(input.copy(confirmSafetyWarnings = true)))
        assertFalse(canQueueEmail(input.copy(libraryAttachments = listOf(EmailLibraryAttachment("f", "", "missing", 1uL)))))
        assertFalse(canQueueEmail(input.copy(to = listOf("@unverified"))))
        assertFalse(canQueueEmail(input.copy(to = listOf("outside@example.org"))))
        assertFalse(canQueueEmail(input.copy(bcc = input.to)))
        assertFalse(canQueueEmail(input.copy(cloudAttachmentExpiresInMs = 1000uL)))
        assertFalse(canQueueEmail(input.copy(fromAddress = "d@example.org")))
    }

    @Test fun displayUsageNeverOffersProtectedMailForRemoval() {
        val data = kotlinx.serialization.json.Json.parseToJsonElement(
            """{"domains":[{"kind":"email-bodies","sealed_bytes":140,"clearable_bytes":40},{"sealed_bytes":3}]}""")
        assertEquals(DisplayCacheUsage(143uL, 2, 140uL, 43uL), parseDisplayUsage(data))
    }

    @Test fun loadingFailureIsNotAnEmptyListAndAnOldReplyCannotReplaceANewRead() {
        val store = ReadStore<List<String>> { it.isEmpty() }
        val first = store.begin()
        store.fail(first, "UNAVAILABLE")
        assertTrue(store.state.value is ReadState.Failed)
        val old = store.begin()
        val newer = store.begin()
        store.accept(newer, listOf("new"))
        store.accept(old, listOf("stale"))
        assertEquals(listOf("new"), store.value())
        val failed = store.begin()
        store.fail(failed, "OFFLINE")
        assertTrue(store.state.value is ReadState.Stale)
        store.reset()
        store.accept(failed, listOf("other account"))
        assertNull(store.value())
    }

    @Test fun replacedOperationCannotRemoveItsSuccessorOrJoinAnotherResource() {
        val owners = OperationOwners()
        val old = Job(); val next = Job(); val file = Job()
        assertTrue(owners.claim("vault:list", old, false))
        assertFalse(owners.claim("vault:list", Job(), false))
        assertTrue(owners.claim("file:upload", file, false))
        assertTrue(owners.claim("vault:list", next, true))
        assertTrue(old.isCancelled)
        owners.release("vault:list", old)
        assertTrue(owners.owns("vault:list", next))
        assertTrue(file.isActive)
        owners.cancelAll()
        assertTrue(next.isCancelled); assertTrue(file.isCancelled)
        assertTrue(owners.keys().isEmpty())
    }
}
