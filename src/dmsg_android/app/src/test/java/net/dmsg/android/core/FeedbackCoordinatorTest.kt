package net.dmsg.android.core

import org.junit.Assert.*
import org.junit.Test

class FeedbackCoordinatorTest {
    @Test fun feedbackContextIncludesBuildNumberAndDistributionChannel() {
        assertEquals(
            "dMsg 2.1.0 (19) · gms · Android 17",
            feedbackContext("2.1.0", 19, hasFcm = true, androidRelease = "17"),
        )
        assertEquals(
            "dMsg 2.1.0 (20) · none · Android 16",
            feedbackContext("2.1.0", 20, hasFcm = false, androidRelease = "16"),
        )
        assertEquals(
            "dMsg 2.1.0 · none · Android 16",
            feedbackContext("2.1.0", 0, hasFcm = false, androidRelease = "16"),
        )
    }

    @Test fun feedbackDraftInputRefreshesDraftContextAndPreservesSubmittedReports() {
        val current = "dMsg 2.1.0 (20) · gms · Android 17"
        val empty = feedbackDraftInput(null, current) { "new-id" }
        assertEquals("new-id", empty.id)
        assertEquals(current, empty.context)

        val draft = FeedbackReport(
            id = "draft-1", revision = 2u, recipient = "dbrt466u97gecq800000",
            text = "Saved note", context = "dMsg 2.0.0 (14) · gms · Android 16",
            screenshots = emptyList(), state = "draft", error = null, editable = true,
        )
        assertEquals(current, feedbackDraftInput(draft, current).context)

        for (state in listOf("pending", "sent", "expired")) {
            val submitted = draft.copy(state = state, editable = false)
            assertEquals("dMsg 2.0.0 (14) · gms · Android 16", feedbackDraftInput(submitted, current).context)
        }
    }
}
