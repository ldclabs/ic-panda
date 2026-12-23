package net.dmsg.android.core

import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class PasswordRulesTest {
    @Test fun newPasswordsNeedTwelveCharactersAsAPersonCountsThem() {
        assertFalse(longPassword(""))
        assertFalse(longPassword("12345678901"))
        assertTrue(longPassword("123456789012"))
        assertTrue(longPassword(" 1234567890 "))
        // A combining mark is part of its letter.
        assertFalse(longPassword("e\u0301".repeat(11)))
        assertTrue(longPassword("e\u0301".repeat(12)))
    }
}
