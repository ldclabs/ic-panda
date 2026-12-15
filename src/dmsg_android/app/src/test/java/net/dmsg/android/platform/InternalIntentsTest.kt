package net.dmsg.android.platform

import org.junit.Assert.*
import org.junit.Test
import java.io.File
import java.nio.file.Files

class InternalIntentsTest {
    @Test fun tokenPersistsAndRejectsForgedValues() {
        val dir = Files.createTempDirectory("dmsg-internal-intent-test").toFile()
        try {
            val tokenFile = File(dir, "internal-intent.token")
            val token = InternalIntents.token(tokenFile).toString(Charsets.US_ASCII)
            assertEquals(64, token.length)
            assertTrue(token.all { it in '0'..'9' || it in 'a'..'f' })
            assertTrue(InternalIntents.verified(tokenFile, token))
            assertFalse(InternalIntents.verified(tokenFile, null))
            assertFalse(InternalIntents.verified(tokenFile, ""))
            assertFalse(InternalIntents.verified(tokenFile, "0".repeat(64)))
            assertFalse(InternalIntents.verified(tokenFile, token.dropLast(1)))
            assertEquals(token, tokenFile.readText())
        } finally {
            dir.deleteRecursively()
        }
    }

    @Test fun safeWebUrlAllowsOnlyCleanHttpAndHttpsUrls() {
        assertEquals("https://dmsg.net/help", safeWebUrl("https://dmsg.net/help"))
        assertEquals("http://example.com/path?q=1", safeWebUrl("http://example.com/path?q=1"))
        assertNull(safeWebUrl("javascript:alert(1)"))
        assertNull(safeWebUrl("file:///etc/passwd"))
        assertNull(safeWebUrl("intent://scan/#Intent;scheme=zxing;end"))
        assertNull(safeWebUrl("https://user:pass@dmsg.net/"))
        assertNull(safeWebUrl("https:///no-host"))
        assertNull(safeWebUrl("not a url"))
    }
}
