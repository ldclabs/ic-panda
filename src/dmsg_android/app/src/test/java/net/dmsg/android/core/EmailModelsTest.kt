package net.dmsg.android.core

import kotlinx.serialization.json.Json
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

class EmailModelsTest {
    @Test
    fun parsesEmailSummaryDetailAndSettingsSnapshots() {
        val summaryJson = """
            {
              "email_id": "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef",
              "folder": "screener",
              "from": "Alice <alice@example.com>",
              "to": ["bob@dmsg.net"],
              "cc": [],
              "rcpt_to": "moss-9k4x@dmsg.net",
              "subject": "Quarterly report",
              "snippet": "Attached is the encrypted summary",
              "date_ms": 1760000000000,
              "read": false,
              "starred": true,
              "has_attachments": true,
              "security_tier": "dmsg_e2ee_pq",
              "signature_verified": true,
              "post_quantum_signed": true,
              "dmarc_pass": true,
              "spoof_warnings": [],
              "legacy_body_unrecoverable": false,
              "size_bytes": 2048
            }
        """.trimIndent()
        val summary = parseEmailSummary(Json.parseToJsonElement(summaryJson))
        assertEquals("Alice <alice@example.com>", summary.displaySender("No recipient", "Unknown"))
        assertEquals("Quarterly report", summary.displaySubject("Legacy", "No subject"))
        assertTrue(summary.postQuantumSigned)
        assertFalse(summary.read)
        assertEquals("2 KiB", formatEmailSizeBytes(summary.sizeBytes))

        val settingsJson = """
            {
              "external_policy": "external_screener",
              "outbound_allowed": true,
              "alias_limit": 5,
              "alias_annual_cap": 15,
              "alias_annual_used": 2,
              "domain_limit": 2,
              "excess_aliases": 1,
              "excess_domains": 0,
              "aliases": [{"alias_norm": "moss-9k4x", "status": "active", "outbound_enabled": true}],
              "domains": [{"domain_norm": "example.org", "status": "active_full", "catch_all": true, "senders": ["me"], "outbound_enabled": true}]
            }
        """.trimIndent()
        val settings = parseEmailSettings(Json.parseToJsonElement(settingsJson))
        assertEquals(5, settings.aliasLimit)
        assertEquals(1, settings.excessAliases)
        assertEquals("moss-9k4x", settings.aliases.single().aliasNorm)
        assertEquals("example.org", settings.domains.single().domainNorm)
    }

    @Test
    fun encodesComposeInputAndStripsHtmlSafely() {
        val encoded = encodeEmailComposeInput(
            EmailComposeInput(
                to = listOf("@alice", "bob@example.com"),
                subject = "Hello",
                text = "Post-quantum test",
                confirmSafetyWarnings = true,
            )
        )
        assertTrue(encoded.contains("\"confirm_safety_warnings\":true"))
        assertTrue(encoded.contains("\"@alice\""))
        assertEquals("Hello world & friends", stripBasicEmailHtml("<p>Hello <b>world</b> &amp; friends</p>"))
    }
}
