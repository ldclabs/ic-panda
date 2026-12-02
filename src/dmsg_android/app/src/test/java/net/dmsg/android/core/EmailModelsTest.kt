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
              "source": "smtp_inbound",
              "from": "Alice <alice@example.com>",
              "to": ["bob@dmsg.net"],
              "rcpt_to": "moss-9k4x@dmsg.net",
              "subject": "Quarterly report",
              "snippet": "Attached is the encrypted summary",
              "date_ms": 1760000000000,
              "stored_at": 1760000000500,
              "read": false,
              "starred": true,
              "has_attachments": true,
              "security_tier": "dmsg_e2ee_pq",
              "pq_effective": true,
              "signature_verified": true,
              "post_quantum_signed": true,
              "dmarc_pass": true,
              "spoof_warnings": [{"kind": "punycode_domain", "domain": "xn--pple-43d.com"}],
              "legacy_body_unrecoverable": false,
              "bytes": 2048
            }
        """.trimIndent()
        val summary = parseEmailSummary(Json.parseToJsonElement(summaryJson))
        assertEquals("Alice <alice@example.com>", summary.displaySender("No recipient", "Unknown"))
        assertEquals("Quarterly report", summary.displaySubject("Legacy", "No subject"))
        assertTrue(summary.postQuantumSigned)
        assertFalse(summary.read)
        assertEquals("2 KiB", formatEmailSizeBytes(summary.sizeBytes))
        assertEquals(listOf("punycode_domain:xn--pple-43d.com"), summary.spoofWarnings)

        val detailJson = """
            {
              "summary": $summaryJson,
              "cc": ["cc@example.com"],
              "bcc": [],
              "text": "Hello body",
              "blocked_remote_images": 1,
              "attachments": [],
              "cloud_attachments": [],
              "email_key_gen": 2
            }
        """.trimIndent()
        val detail = parseEmailDetail(Json.parseToJsonElement(detailJson))
        assertEquals(listOf("cc@example.com"), detail.cc)
        assertEquals(2u, detail.emailKeyGen)

        val screenerJson = """
            {"used_bytes": 1024, "max_bytes": 26214400, "used_count": 1, "max_count": 50, "ttl_ms": 1209600000}
        """.trimIndent()
        val screener = parseScreenerStatus(Json.parseToJsonElement(screenerJson))
        assertEquals(14, screener.ttlDays)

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
                fromAddress = "moss-9k4x@dmsg.net",
                to = listOf("@alice", "bob@example.com"),
                subject = "Hello",
                text = "Post-quantum test",
                confirmSafetyWarnings = true,
            )
        )
        assertTrue(encoded.contains("\"from_address\":\"moss-9k4x@dmsg.net\""))
        assertTrue(encoded.contains("\"confirm_safety_warnings\":true"))
        assertTrue(encoded.contains("\"@alice\""))
        assertEquals("Hello world & friends", stripBasicEmailHtml("<p>Hello <b>world</b> &amp; friends</p>"))
    }

    @Test
    fun namesRecipientsWhoRefusedASentEmail() {
        val sent = Json.parseToJsonElement(
            """{"email_id":"e1","undelivered":[{"recipient":"040g2081040g2081040g","name":"Alice","code":"FORBIDDEN"},{"recipient":"040g2081040g2017040g","code":"REKEY_REQUIRED"}]}""",
        )
        assertEquals(listOf("Alice", "040g2081040g2017040g"), parseUndelivered(sent))
        assertEquals(emptyList<String>(), parseUndelivered(Json.parseToJsonElement("""{"email_id":"e2","undelivered":[]}""")))
        assertEquals(emptyList<String>(), parseUndelivered(Json.parseToJsonElement("""{"email_id":"e3"}""")))
    }
}
