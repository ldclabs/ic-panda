package net.dmsg.android.core

import kotlinx.coroutines.delay
import kotlinx.coroutines.runBlocking
import kotlinx.serialization.json.Json
import org.junit.Assert.*
import org.junit.Test

class PendingWorkTest {
    @Test fun theEarliestDueTimeWinsAndRunsOnce() = runBlocking {
        val timer = DueTimer(this) { 1_000L }
        val runs = mutableListOf<String>()
        timer.wait(null) { runs += "nothing is due" }
        assertFalse(timer.waiting)
        timer.wait(90_000uL) { runs += "replaced by an earlier time" }
        // A time already past waits a moment, so it cannot turn into a busy loop.
        timer.wait(0uL) { runs += "due" }
        timer.wait(80_000uL) { runs += "an earlier time already waits" }
        delay(100)
        assertEquals(emptyList<String>(), runs)
        delay(400)
        assertEquals(listOf("due"), runs)
        assertFalse(timer.waiting)
        timer.wait(0uL) { runs += "canceled" }
        assertTrue(timer.waiting)
        timer.cancel()
        delay(400)
        assertEquals(listOf("due"), runs)
    }

    @Test fun stoppingSyncDropsTheRetryButKeepsTheRelaysCooldown() = runBlocking {
        var clock = 1_000L
        val runs = mutableListOf<String>()
        val retry = ReceiveRetry(this) { clock }
        assertFalse(retry.waits(early = false) { runs += "nothing failed" })

        // A pause after a failure holds background reads; the person or a new connection skips it.
        retry.failed(300uL, cooldown = false) { runs += "retry" }
        assertTrue(retry.waits(early = false) { runs += "second" })
        assertFalse(retry.waits(early = true) { runs += "early" })
        retry.failed(300uL, cooldown = false) { runs += "stopped" }
        retry.stop()
        assertFalse(retry.waits(early = false) { runs += "started" })

        // A cooldown holds both, also once sync was stopped and started again.
        retry.failed(300uL, cooldown = true) { runs += "stopped" }
        retry.stop()
        delay(400)
        assertEquals(emptyList<String>(), runs)
        assertTrue(retry.waits(early = true) { runs += "resumed" })
        assertTrue(retry.waits(early = false) { runs += "second" })
        delay(400)
        assertEquals(listOf("resumed"), runs)
        clock = 1_300L
        assertFalse(retry.waits(early = false) { runs += "over" })

        // Another session starts without it.
        retry.failed(60_000uL, cooldown = true) { runs += "cleared" }
        retry.clear()
        assertFalse(retry.waits(early = false) { runs += "cleared" })
    }

    @Test fun pendingRowsCarryOnlyTheActionsTheEngineOffers() {
        val rows = parsePendingWork(Json.parseToJsonElement("""[
            {"kind":"mail","id":"job","subject":"Notes","state":"outcome_unknown","error":"EXECUTION_UNKNOWN","attention":true,
             "can_settle":true,"can_dismiss":true,"can_cancel":false},
            {"kind":"channel","id":"message","channel":"c1","subject":"Team","state":"unsent","error":"DEVICE_NOT_APPROVED","attention":true}
        ]"""))
        assertTrue(rows[0].inMail && rows[0].canSettle && rows[0].canDismiss)
        assertFalse(rows[0].canCancel || rows[0].canEdit || rows[0].canResume)
        assertEquals("c1", rows[1].channel)
        assertFalse(rows[1].inMail)
    }
}
