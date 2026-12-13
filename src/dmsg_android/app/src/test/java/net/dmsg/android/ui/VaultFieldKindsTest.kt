package net.dmsg.android.ui

import org.junit.Assert.assertEquals
import org.junit.Test

class VaultFieldKindsTest {
    @Test fun everyFieldKindHasADistinctIcon() {
        val kinds = listOf("text", "concealed", "url", "email", "phone", "date", "month", "otp")
        assertEquals(kinds.size, kinds.map(::fieldKindIcon).toSet().size)
    }
}
