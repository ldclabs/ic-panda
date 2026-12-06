package net.dmsg.android.core

import kotlinx.serialization.json.Json
import org.junit.Assert.*
import org.junit.Test

class ContactsModelsTest {
    @Test fun editingPreservesPgpTrustAndPickerRespectsIndividualBlocks() {
        val json = Json.parseToJsonElement("""{"id":"a","revision":"r","state":"local","record":{"format":"v1","contact_id":"a",
            "nickname":"L","updated_at":1,"dmsg":{"account_id":"example"},"external_emails":[
            {"address":"home@example.test","pgp":{"primary_fpr":"abc","trust":"pinned","cert_cached":[7,8]}},
            {"address":"work@studio.test"}]}}""")
        val record = parseContactEntry(json).record
        val edited = record.externalEmails.map { it.copy(trustScreener = true) }
        val encoded = encodeContactInput(ContactInput(nickname = "Leila", externalEmails = edited))
        assertTrue(encoded.contains("\"pgp\":{\"primary_fpr\":\"abc\",\"trust\":\"pinned\",\"cert_cached\":[7,8]}"))
        val rules = ContactProjection(effectiveBlockedAccounts = listOf("example"), blockedExternal = listOf("example.test"))
        assertEquals(listOf("work@studio.test"), record.mailRecipients(rules))
        assertTrue(record.copy(blocked = true).mailRecipients(null).isEmpty())
    }

    @Test fun parsesContactHitsProjectionAndSafetyWarnings() {
        val hitJson = """
            [
              {
                "entry": {
                  "id": "0123456789abcdef0123456789abcdef",
                  "revision": "rev1",
                  "state": "synced",
                  "conflict": false,
                  "deleted": false,
                  "record": {
                    "format": "dmsg-contact/1",
                    "contact_id": "0123456789abcdef0123456789abcdef",
                    "nickname": "Alice Work",
                    "display_name": "Alice",
                    "groups": ["Team"],
                    "notes": "Key verified in person",
                    "dmsg": {
                      "account_id": "040g2081040g2001040g",
                      "pinned_handle": "alice",
                      "known_reset_generation": 2,
                      "inbox_allow": true,
                      "verified_at": 1700000000000
                    },
                    "external_emails": [
                      {"address": "alice@example.com", "trust_screener": true, "auto_load_images": false}
                    ],
                    "fields": [],
                    "blocked": false,
                    "updated_at": 1700000001000
                  }
                },
                "match_field": "handle",
                "match_value": "alice",
                "score": 95
              }
            ]
        """.trimIndent()
        val hits = parseContactHits(Json.parseToJsonElement(hitJson))
        assertEquals(1, hits.size)
        val rec = hits[0].entry.record
        assertEquals("Alice Work", rec.effectiveName)
        assertEquals("@alice · alice@example.com", rec.subtitle)
        assertEquals("@alice", rec.dmsg?.mailRecipient)
        val target = rec.mailTargets(null).first()
        assertEquals(MailComposition(to = target.accountId!!).key, target.composition().key)
        assertEquals("@alice", target.composition().to)
        assertEquals(listOf("@alice", "alice@example.com"), rec.mailRecipients(null))
        assertEquals(
            listOf("alice@example.com"),
            rec.mailRecipients(ContactProjection(effectiveBlockedAccounts = listOf("040g2081040g2001040g"))),
        )
        assertEquals("040g2081040g2001040g", ContactDmsgLink("040g2081040g2001040g", " @ ").mailRecipient)
        assertEquals("@ICPandaDAO", ContactDmsgLink("dbckt3mu97gecq800000", "icpandadao", "ICPandaDAO").mailRecipient)
        assertEquals("@icpandadao", ContactDmsgLink("dbckt3mu97gecq800000", "icpandadao", "OtherDAO").mailRecipient)
        val encodedMixed = encodeContactInput(
            ContactInput(dmsg = ContactDmsgLink("dbckt3mu97gecq800000", "icpandadao", "ICPandaDAO")),
        )
        assertTrue(encodedMixed.contains("\"display_handle\":\"ICPandaDAO\""))
        val handleMap = mapOf("dbckt3mu97gecq800000" to "@ICPandaDAO", "040g2081040g2001040g" to "@Alice")
        assertEquals("@ICPandaDAO, bob@example.com", preferredMailRecipients("DBCKT3MU97GECQ800000, bob@example.com", handleMap))
        assertEquals(
            listOf("@Alice", "bob@example.com"),
            replyAllCcRecipients(
                candidates = listOf("@icpandadao", "dbckt3mu97gecq800000", "040g2081040g2001040g", "@alice", "bob@example.com"),
                selfAddr = "me@dmsg.net",
                primaryRaw = "dbckt3mu97gecq800000",
                handles = handleMap,
            ),
        )
        assertEquals("@alice, bob@example.com", appendMailRecipient("040g2081040g2001040g, bob@example.com", "@alice", "040g2081040g2001040g"))
        assertEquals("@alice", appendMailRecipient("@ALICE, 040g2081040g2001040g", "@alice", "040g2081040g2001040g"))
        assertEquals("040g2081040g2001040g", appendMailRecipient("040g2081040g2001040g", "040g2081040g2001040g", "040g2081040g2001040g"))
        assertTrue(rec.externalEmails[0].trustScreener)
        assertFalse(rec.externalEmails[0].autoLoadImages)
        assertEquals("040g 2081 040g 2001 040g", formatAccountChunks(rec.dmsg!!.accountId))

        val projJson = """
            {
              "projection": {
                "applied_contact_updated_at": 1700000001000,
                "allow_accounts": ["040g2081040g2001040g"],
                "blocked_accounts": {
                  "040g2081040g2002040g": {"legacy_policy": false, "unified_contact": true, "mobile_safety": true}
                },
                "effective_blocked_accounts": ["040g2081040g2002040g"],
                "blocked_external": ["@spam.example"],
                "allowed_external": ["alice@example.com"],
                "standalone_blocked_external": ["@spam.example"],
                "standalone_blocked_accounts": []
              },
              "pending_jobs": 1
            }
        """.trimIndent()
        val env = parseContactProjectionEnvelope(Json.parseToJsonElement(projJson))
        assertEquals(1, env.pendingJobs)
        assertTrue(env.projection.blockedAccounts["040g2081040g2002040g"]!!.unifiedContact)
        assertEquals(listOf("@spam.example"), env.projection.blockedExternal)

        val safetyJson = """
            {
              "contact_id": "0123456789abcdef0123456789abcdef",
              "blocked": false,
              "warnings": [
                {
                  "kind": "handle_transferred",
                  "pinned_handle": "alice",
                  "expected_account_id": "040g2081040g2001040g",
                  "observed_account_id": "040g2081040g2099040g"
                }
              ]
            }
        """.trimIndent()
        val safety = parseContactSafetyReport(Json.parseToJsonElement(safetyJson))
        assertEquals(1, safety.warnings.size)
        assertEquals("handle_transferred", safety.warnings[0].kind)
        assertEquals("040g2081040g2099040g", safety.warnings[0].observedAccountId)
    }

    @Test fun contactsOpenInAccountAndRestoreTheirDetail() {
        val nav = WorkspaceNavigation()
        nav.activate("a")
        nav.open("contacts")
        nav.select("contact-1")
        assertEquals(Workspace.ACCOUNT, nav.state.value.workspace)
        assertEquals("contact-1", nav.state.value.current.id)
        val restored = WorkspaceNavigation()
        restored.restore(nav.save())
        restored.activate("a")
        assertEquals(Workspace.ACCOUNT, restored.state.value.workspace)
        assertEquals("contact-1", restored.state.value.current.id)
    }

    @Test fun storedContactsTabAndLetterDetailsMoveToTheirNewDestinations() {
        val saved = """{"v":2,"accounts":{"a":{"workspace":"contacts","positions":{},"stacks":{
            "contacts":[{"page":"contacts","folder":"root"},{"page":"contacts","folder":"root","id":"ada"}],
            "messages":[{"page":"messages","folder":"root"},{"page":"inbox","folder":"root"},
                {"page":"inbox","folder":"root","id":"old","field":"sent"}]}}}}"""
        val nav = WorkspaceNavigation()
        nav.restore(saved)
        nav.activate("a")
        assertEquals(listOf(Route("account"), Route("contacts"), Route("contacts", id = "ada")), nav.state.value.stack)
        nav.open("messages")
        assertEquals(Route("email", id = "legacy-sent:old", field = "sent"), nav.state.value.current)
        nav.back()
        assertEquals(Route("email", field = "inbox"), nav.state.value.current)
    }

    @Test fun parsesVcardImportSummary() {
        val raw = """{"total_cards": 4, "imported": 2, "updated": 1, "skipped": 1}"""
        val summary = parseVcardImportResult(Json.parseToJsonElement(raw))
        assertEquals(4, summary.totalCards)
        assertEquals(2, summary.imported)
        assertEquals(1, summary.updated)
        assertEquals(1, summary.skipped)
    }
}
