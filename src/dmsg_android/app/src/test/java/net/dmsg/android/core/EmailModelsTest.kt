package net.dmsg.android.core

import kotlinx.serialization.json.Json
import net.dmsg.android.ui.mailActionLabel
import net.dmsg.android.ui.markMailActions
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class EmailModelsTest {
    @Test fun emptyLayoutKeepsPlainAlternativeAndPermittedImagesAreRenderable() {
        val empty = parseEmailDetail(Json.parseToJsonElement(
            """{"summary":{"email_id":"i"},"text":"Plain body","sanitized_html":"<div>&nbsp;<span></span></div>"}"""
        ))
        assertEquals(null, empty.sanitizedHtml)
        assertEquals("Plain body", empty.text)
        assertFalse(empty.contactImagesAllowed)
        val permitted = parseEmailDetail(Json.parseToJsonElement(
            """{"summary":{"email_id":"i"},"contact_images_allowed":true,"sanitized_html":"<img src=\"https://images.example.test/invite\">"}"""
        ))
        assertTrue(permitted.contactImagesAllowed)
        assertTrue(permitted.sanitizedHtml != null)
    }

    @Test fun standaloneLayoutLinksBecomeActionsWithoutAffectingProseOrLinkedImages() {
        val html = """
            <table role="presentation">
              <tr><td><table><tr><td><a href="https://meet.example.test/weekly">Join</a></td></tr></table></td></tr>
              <tr><td>Click <a href="https://docs.example.test">here</a> for details.</td></tr>
              <tr><td><a href="https://studio.example.test"><img src="https://studio.example.test/banner.png"></a></td></tr>
              <tr><td><a href="https://rsvp.example.test/yes">Yes</a></td><td><a href="https://rsvp.example.test/no">No</a></td></tr>
            </table>
        """.trimIndent()
        val marked = markMailActions(html)
        assertTrue("""<a class="dmsg-action" href="https://meet.example.test/weekly">Join</a>""" in marked)
        assertTrue("""<a class="dmsg-action" href="https://rsvp.example.test/yes">Yes</a>""" in marked)
        assertTrue("""<a class="dmsg-action" href="https://rsvp.example.test/no">No</a>""" in marked)
        assertTrue("""Click <a href="https://docs.example.test">here</a> for details.""" in marked)
        assertTrue("""<a href="https://studio.example.test"><img src="https://studio.example.test/banner.png"></a>""" in marked)
        assertEquals("studio.example.test", mailActionLabel("\uFFFC", "studio.example.test"))
        assertEquals("Join meeting · meet.example.test", mailActionLabel("Join\n  meeting", "meet.example.test"))
    }

    @Test fun replyKeepsTheAuthorAndSendingIdentityAcrossFolders() {
        val inbox = EmailSummary("a", source = "smtp_inbound", from = "Leila <leila@example.test>",
            mailFrom = "bounce@service.test", rcptTo = "team-71+review@dmsg.net", to = listOf("me@dmsg.net"))
        assertEquals("Leila", inbox.authorName)
        assertEquals("team-71@dmsg.net", inbox.replyFrom)
        val sent = inbox.copy(source = "sent", folder = "trash", from = "me@studio.test", to = listOf("@leila", "rita@example.test"))
        assertEquals("me@studio.test", sent.replyFrom)
        val detail = parseEmailDetail(Json.parseToJsonElement("""{"summary":{"email_id":"a","bounced":["rita@example.test"]},"reply_to":["desk@example.test"]}"""))
        assertEquals(listOf("desk@example.test"), detail.replyTo)
        assertEquals(listOf("rita@example.test"), detail.summary.bounced)
    }

    @Test fun addressValidationAndAttachmentDeliveryUseTheSameRecipientKindsAsTheCore() {
        assertEquals(listOf("@leila", "studio-71@dmsg.net", "rita@example.test"), mailAddresses("@leila；studio-71@dmsg.net、rita@example.test"))
        assertFalse(externalMailRecipient("@leila", ""))
        assertFalse(externalMailRecipient("studio+tag@dmsg.net", ""))
        assertTrue(externalMailRecipient("studio-71+tag@dmsg.net", ""))
        assertTrue(externalMailRecipient("leila@dmsg.net", "studio-71@dmsg.net"))
        assertFalse(validMailRecipient("not@@example.test"))
        assertFalse(validMailRecipient("alice"))
        assertFalse(validMailRecipient("@_bad"))
        assertFalse(validMailRecipient("bad!@dmsg.net"))
        assertFalse(validMailbox("x@-example.test"))
        assertTrue(validMailRecipient("name+tag@example.test"))
        assertTrue(validMailRecipient("@studio_1"))
        assertTrue(validMailRecipient("040g2081040g2081040g"))
        assertTrue(validMailRecipient("ada+work@dmsg.net"))
        assertTrue(validMailRecipient("studio-71+tag@dmsg.net"))
    }

    @Test fun attachmentsKeepThePositionTheirBytesAreReadByAndWhetherTheyAreHere() {
        fun attachments(available: String) = parseEmailDetail(Json.parseToJsonElement(
            """{"summary":{"email_id":"a"},"attachments":[{"filename":"a.txt","content_type":"text/plain","size":5,"sha256":"00"},
                {"filename":"b.pdf","content_type":"application/pdf","size":7,"sha256":"11"}]$available}"""
        )).attachments
        val files = attachments(""","attachment_available":[true,false]""")
        assertEquals(listOf("a" to 0, "a" to 1), files.map { it.emailId to it.index })
        assertEquals(listOf(true, false), files.map { it.available })
        assertEquals(listOf(false, false), attachments("").map { it.available })
    }

    @Test fun domainInstructionsUseTheReturnedHostsAndStatus() {
        val d = parseClaimedDomain(Json.parseToJsonElement("""{"domain_norm":"studio.test","status":"active_inbound_only","dkim_verified_at":null,
            "dns_records":{"verify_txt":{"host":"_verify.studio.test","value":"token"},"mx":[{"priority":5,"host":"mx.studio.test"}],
            "dkim":[{"host":"s1._domainkey.studio.test","value":"s1.dkim.example.test"}]}}"""))
        assertEquals(listOf(5 to "mx.studio.test"), d.mx)
        assertEquals(listOf(DomainVerifyRecord("s1._domainkey.studio.test", "s1.dkim.example.test")), d.dkim)
        assertEquals("token", d.verifyTxt?.value)
        assertEquals("active_inbound_only", d.status)
        assertEquals(null, d.dkimVerifiedAt)
        val empty = parseClaimedDomain(Json.parseToJsonElement("""{"domain_norm":"empty.test"}"""))
        assertTrue(empty.mx.isEmpty())
        assertTrue(empty.dkim.isEmpty())

        val base = EmailDomainItem("studio.test", "active_inbound_only", true, listOf("me"), false, dkimVerifiedAt = null)
        assertTrue(base.canVerifyDns(outboundAllowed = true))
        assertFalse(base.canVerifyDns(outboundAllowed = false))
        assertFalse(base.copy(dkimVerifiedAt = 123uL).canVerifyDns(outboundAllowed = true))
        assertFalse(base.copy(status = "active_full", outboundEnabled = true, dkimVerifiedAt = 123uL).canVerifyDns(outboundAllowed = true))
        assertTrue(base.copy(status = "pending_verify").canVerifyDns(outboundAllowed = false))
        assertTrue(base.copy(status = "suspended_dns").canVerifyDns(outboundAllowed = false))
    }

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
              "domain_member_limit": 5,
              "domain_prefix_limit": 20,
              "excess_aliases": 1,
              "excess_domains": 0,
              "aliases": [{"alias_norm": "moss-9k4x", "status": "active", "outbound_enabled": true}],
              "domains": [{
                "domain_norm": "example.org",
                "status": "active_full",
                "reputation_suspended": false,
                "catch_all": true,
                "senders": ["me"],
                "members": [
                  {"local_part": "me", "member_account": "ac_owner", "status": "active"},
                  {"local_part": "alice", "member_account": "ac_alice", "status": "pending_accept"}
                ],
                "manifest_version": 2,
                "outbound_enabled": true
              }],
              "domain_bindings": [{
                "domain_norm": "acme.org",
                "owner_account": "ac_owner",
                "domain_status": "active_full",
                "reputation_suspended": false,
                "outbound_enabled": true,
                "prefixes": [{"local_part": "bob", "status": "active"}]
              }]
            }
        """.trimIndent()
        val settings = parseEmailSettings(Json.parseToJsonElement(settingsJson))
        assertEquals(5, settings.aliasLimit)
        assertEquals(1, settings.excessAliases)
        assertEquals(5, settings.domainMemberLimit)
        assertEquals(20, settings.domainPrefixLimit)
        assertEquals("moss-9k4x", settings.aliases.single().aliasNorm)
        assertEquals("example.org", settings.domains.single().domainNorm)
        assertEquals(2, settings.domains.single().members.size)
        assertEquals("acme.org", settings.domainBindings.single().domainNorm)
        assertEquals("bob", settings.domainBindings.single().prefixes.single().localPart)
    }

    @Test
    fun encodesComposeInputAndStripsHtmlSafely() {
        val encoded = encodeEmailComposeInput(
            EmailComposeInput(
                fromAddress = "moss-9k4x@dmsg.net",
                to = listOf("@alice", "bob@example.com"),
                subject = "Hello",
                text = "Post-quantum test",
                libraryAttachments = listOf(
                    EmailLibraryAttachment(file = "f1", version = "v1", name = "deck.bin", size = 26uL * 1024uL * 1024uL)
                ),
                cloudAttachmentExpiresInMs = 7uL * 86_400_000uL,
                confirmSafetyWarnings = true,
            )
        )
        assertTrue(encoded.contains("\"from_address\":\"moss-9k4x@dmsg.net\""))
        assertTrue(encoded.contains("\"library_attachments\":[{\"file\":\"f1\",\"version\":\"v1\"}]"))
        assertTrue(encoded.contains("\"cloud_attachment_expires_in_ms\":604800000"))
        assertTrue(encoded.contains("\"confirm_safety_warnings\":true"))
        assertTrue(encoded.contains("\"@alice\""))

        val mib = 1024uL * 1024uL
        val plan = classifyEmailAttachments(
            items = listOf(
                EmailLibraryAttachment("f0", "v1", "small.pdf", 5uL * mib),
                EmailLibraryAttachment("f1", "v1", "deck.bin", 26uL * mib),
                EmailLibraryAttachment("f2", "v1", "archive.zip", 100uL * mib),
            ),
            basePayloadBytes = 512,
            hasExternal = false,
        )
        assertEquals(
            listOf(EmailAttachmentMode.NATIVE, EmailAttachmentMode.CLOUD, EmailAttachmentMode.CLOUD),
            plan.modes,
        )
        assertEquals(2, plan.cloudCount)
        assertTrue(plan.oversized.isEmpty())

        val encodedAttachment = classifyEmailAttachments(listOf(EmailLibraryAttachment("scan", "v1", "scan.pdf", 96uL * 1024uL)), 512, true)
        assertEquals(listOf(EmailAttachmentMode.CLOUD), encodedAttachment.modes)

        val rejected = classifyEmailAttachments(
            items = listOf(EmailLibraryAttachment("f3", "v1", "huge.iso", 100uL * mib + 1uL)),
            basePayloadBytes = 512,
            hasExternal = false,
        )
        assertEquals(1, rejected.oversized.size)
    }

    @Test
    fun namesRecipientsWhoRefusedASentEmail() {
        val sent = Json.parseToJsonElement(
            """{"email_id":"e1","undelivered":[{"recipient":"040g2081040g2081040g","name":"Alice","code":"FORBIDDEN"},{"recipient":"040g2081040g2017040g","code":"REKEY_REQUIRED"}]}""",
        )
        assertEquals(EmailSendResult(listOf("Alice", "040g2081040g2017040g")), parseEmailSendResult(sent))
        assertEquals(EmailSendResult(), parseEmailSendResult(Json.parseToJsonElement("""{"email_id":"e2","undelivered":[]}""")))
        assertEquals(EmailSendResult(pending = true), parseEmailSendResult(Json.parseToJsonElement("""{"email_id":"e3","pending":true}""")))
    }

    @Test
    fun parsesPqmailTiersSpoofWarningsBccAndAiStructuredParts() {
        val detail = parseEmailDetail(
            Json.parseToJsonElement(
                """
                {
                  "summary": {
                    "email_id": "11112222333344445555666677778888",
                    "folder": "inbox",
                    "source": "smtp_inbound",
                    "from": "alice@example.org",
                    "to": ["bob@dmsg.net"],
                    "subject": "PQMail/1 Invoice",
                    "snippet": "Verified",
                    "date_ms": 1760000200000,
                    "read": false,
                    "security_tier": "pqmail_e2ee_verified",
                    "signature_verified": true,
                    "post_quantum_signed": true,
                    "wire_format": "pqmail/1",
                    "is_bcc_copy": true,
                    "spoof_warnings": [
                      {"kind": "outer_from_mismatch", "outer_from": "spoof@evil.example", "signed_from": "alice@example.org"},
                      {"kind": "resealed_forward_detected", "recipient": "bob@dmsg.net"}
                    ]
                  },
                  "cc": ["carol@dmsg.net"],
                  "text": "Human message body",
                  "ai_attribution": {
                    "subject_kind": "delegated_agent",
                    "delegation_ref_hex": "0123456789abcdef0123456789abcdef"
                  },
                  "structured_parts": [
                    {
                      "schema_uri": "https://schema.example/invoice/v1",
                      "content_type": "application/json",
                      "origin_class": "delegated_agent",
                      "intent_hint": "invoice.summary",
                      "data_b64": "eyJ0b3RhbCI6NDJ9",
                      "size": 12
                    }
                  ],
                  "pqmail_sender_pinned": true
                }
                """.trimIndent(),
            ),
        )
        assertEquals("pqmail_e2ee_verified", detail.summary.securityTier)
        assertEquals("pqmail/1", detail.summary.wireFormat)
        assertTrue(detail.summary.isBccCopy)
        assertTrue(detail.pqmailSenderPinned)
        assertEquals(2, detail.summary.spoofWarningDetails.size)
        assertEquals("outer_from_mismatch", detail.summary.spoofWarningDetails[0].kind)
        assertEquals("spoof@evil.example", detail.summary.spoofWarningDetails[0].outerFrom)
        assertEquals("alice@example.org", detail.summary.spoofWarningDetails[0].signedFrom)
        assertEquals("resealed_forward_detected", detail.summary.spoofWarningDetails[1].kind)
        assertEquals("delegated_agent", detail.aiAttribution?.subjectKind)
        assertEquals(1, detail.structuredParts.size)
        assertEquals("https://schema.example/invoice/v1", detail.structuredParts[0].schemaUri)

        val encoded = encodeEmailComposeInput(
            EmailComposeInput(
                to = listOf("@alice", "ext@example.com"),
                subject = "Mixed",
                text = "Hello",
                confirmPlaintextRecipients = true,
                resetExpiredPqmailPins = true,
                deliveryPlanId = "preview-token",
            ),
        )
        assertTrue(encoded.contains("\"confirm_plaintext_recipients\":true"))
        assertTrue(encoded.contains("\"delivery_plan_id\":\"preview-token\""))
        assertTrue(encoded.contains("\"reset_expired_pqmail_pins\":true"))
    }

    @Test
    fun emailCapabilitiesAndBatchReportHandleLegacyAndMixedResults() {
        val regular = EmailSummary("11".repeat(32), folder = "inbox", read = false)
        val legacyReceived = EmailSummary("legacy:${"ab".repeat(32)}", folder = "inbox", securityTier = "legacy_letter", read = false)
        val legacySent = EmailSummary("legacy-sent:${"cd".repeat(32)}", folder = "sent", securityTier = "legacy_letter", read = true)
        val screener = EmailSummary("22".repeat(32), folder = "screener", read = false)

        assertTrue(regular.canMarkRead && regular.canArchive && regular.canTrash && regular.canStar && regular.selectable)
        assertTrue(legacyReceived.canMarkRead && legacyReceived.canArchive && legacyReceived.selectable)
        assertFalse(legacyReceived.canTrash)
        assertFalse(legacyReceived.canStar)
        assertFalse(legacySent.canMarkRead || legacySent.canArchive || legacySent.canTrash || legacySent.canStar || legacySent.selectable)
        assertFalse(screener.canMarkRead || screener.canArchive || screener.canTrash || screener.canStar)
        assertTrue(screener.selectable)

        val report = parseEmailBatchReport(
            Json.parseToJsonElement(
                """
                {
                  "requested": 3,
                  "succeeded": ["e1"],
                  "skipped": [{"email_id": "legacy:aa", "reason": "unsupported_action"}],
                  "failed": [{"email_id": "e2", "code": "UNAVAILABLE", "message": "temporary"}]
                }
                """.trimIndent(),
            ),
        )
        assertEquals(3, report.requested)
        assertEquals(listOf("e1"), report.succeeded)
        assertEquals(listOf(EmailBatchSkip("legacy:aa", "unsupported_action")), report.skipped)
        assertEquals(listOf(EmailBatchFailure("e2", "UNAVAILABLE", "temporary")), report.failed)
    }

    @Test
    fun markdownFormattingAndComposeBodyFormatEncodeCleanly() {
        val bold = applyMailMarkdown("hello world", 6, 11, MailFormatAction.BOLD)
        assertEquals("hello **world**", bold.value)
        assertEquals(8, bold.selectionStart)
        assertEquals(13, bold.selectionEnd)

        val both = applyMailMarkdown(bold.value, bold.selectionStart, bold.selectionEnd, MailFormatAction.ITALIC)
        assertEquals("hello ***world***", both.value)
        assertEquals("hello **world**", applyMailMarkdown(both.value, both.selectionStart, both.selectionEnd, MailFormatAction.ITALIC).value)
        assertEquals("****word***", applyMailMarkdown("***word**", 3, 7, MailFormatAction.ITALIC).value)
        assertEquals("*****word*****", applyMailMarkdown("****word****", 4, 8, MailFormatAction.ITALIC).value)
        val unbold = applyMailMarkdown(bold.value, bold.selectionStart, bold.selectionEnd, MailFormatAction.BOLD)
        assertEquals("hello world", unbold.value)

        val caret = applyMailMarkdown("one", 1, 1, MailFormatAction.QUOTE)
        assertEquals(FormattedMailText("> one", 3, 3), caret)
        assertEquals("> one\ntwo", applyMailMarkdown("one\ntwo", 0, 4, MailFormatAction.QUOTE).value)

        val list = applyMailMarkdown("one\ntwo", 0, 7, MailFormatAction.NUMBERED_LIST)
        assertEquals("1. one\n2. two", list.value)
        assertEquals("one\ntwo", applyMailMarkdown(list.value, 0, list.value.length, MailFormatAction.NUMBERED_LIST).value)

        val link = applyMailMarkdown("docs", 0, 4, MailFormatAction.LINK)
        assertEquals("[docs](https://)", link.value)
        assertEquals("https://", link.value.substring(link.selectionStart, link.selectionEnd))

        assertEquals("plain", normalizeMailBodyFormat(null))
        assertEquals("plain", normalizeMailBodyFormat("rtf"))
        assertEquals("markdown", normalizeMailBodyFormat("markdown"))

        val encoded = encodeEmailComposeInput(
            EmailComposeInput(
                to = listOf("@alice"),
                subject = "Update",
                text = "**Ready**",
                bodyFormat = "markdown",
            ),
        )
        assertTrue(encoded.contains("\"body_format\":\"markdown\""))
    }

    @Test
    fun parsesMailGuardVerdictAndRespectsNotSpamOverride() {
        val phish = parseEmailSummary(
            Json.parseToJsonElement(
                """
                {
                  "email_id": "2222222222222222222222222222222222222222222222222222222222222222",
                  "folder": "inbox",
                  "source": "smtp_inbound",
                  "from": "CFO <cfo@nordicfreight-billing.io>",
                  "mail_guard": {
                    "v": 1,
                    "engine_rev": 1,
                    "body_evaluated": true,
                    "phishing": {
                      "level": "high",
                      "score": 60,
                      "reasons": [{"code": "lookalike_correspondent_domain", "params": ["nordicfreight-billing.io", "nordicfreight.io"]}]
                    },
                    "spam": {"level": "none", "flagged": false, "probability_bps": 2400}
                  }
                }
                """.trimIndent(),
            ),
        )
        assertTrue(phish.hasPhishingWarning)
        assertTrue(phish.hasSecurityWarning)
        assertFalse(phish.isSuspectedSpam)
        assertTrue(phish.canGuardFeedback)
        assertEquals(60, phish.mailGuard?.phishingScore)
        assertEquals(2400, phish.mailGuard?.spamProbabilityBps)
        assertEquals("lookalike_correspondent_domain", phish.mailGuard?.reasons?.single()?.code)
        assertEquals(listOf("nordicfreight-billing.io", "nordicfreight.io"), phish.mailGuard?.reasons?.single()?.params)

        val overridden = parseEmailSummary(
            Json.parseToJsonElement(
                """
                {
                  "email_id": "3333333333333333333333333333333333333333333333333333333333333333",
                  "folder": "screener",
                  "source": "smtp_inbound",
                  "from": "alerts@partner.org",
                  "mail_guard": {
                    "phishing": {"level": "high", "score": 55, "reasons": [{"code": "link_text_mismatch", "params": ["partner.org", "evil.example"]}]},
                    "spam": {"level": "high", "flagged": true, "probability_bps": 9600},
                    "user_verdict": "not_spam"
                  }
                }
                """.trimIndent(),
            ),
        )
        assertFalse(overridden.hasPhishingWarning)
        assertFalse(overridden.hasSecurityWarning)
        assertFalse(overridden.isSuspectedSpam)

        val counts = parseEmailCounts(
            Json.parseToJsonElement(
                """{"automation":{"send":false,"replay":true,"evict":true,"fold_suspected_spam":false},"inbox":1,"inbox_unread":0,"screener":1,"sent":0,"archive":0,"trash":0}""",
            ),
        )
        assertEquals(false, counts.automation?.foldSuspectedSpam)

        val spam = parseEmailSummary(
            Json.parseToJsonElement(
                """
                {
                  "email_id": "4444444444444444444444444444444444444444444444444444444444444444",
                  "folder": "screener",
                  "source": "smtp_inbound",
                  "from": "promo@spammer.biz",
                  "mail_guard": {
                    "phishing": {"level": "none", "score": 0, "reasons": []},
                    "spam": {"level": "high", "flagged": true, "probability_bps": 9500}
                  }
                }
                """.trimIndent(),
            ),
        )
        assertTrue(spam.isSuspectedSpam)
        val spam2 = spam.copy(emailId = "5".repeat(64))
        fun shown(items: List<EmailSummary>, expanded: Boolean, selected: String? = null, chosen: Set<String> = emptySet()) =
            partitionSuspectedSpam(items, foldActive = true, expanded, selected, chosen).displayed.map { it.emailId }

        // Collapsed, only the open message and the chosen rows stay in view.
        val mixed = listOf(phish, spam, overridden)
        assertEquals(listOf(phish.emailId, overridden.emailId), shown(mixed, expanded = false))
        assertEquals(mixed.map { it.emailId }, shown(mixed, expanded = false, selected = spam.emailId))
        assertEquals(mixed.map { it.emailId }, shown(mixed, expanded = false, chosen = setOf(spam.emailId)))
        // Once open, and in a folder of nothing but suspected spam, no row moves.
        val open = listOf(phish.emailId, overridden.emailId, spam.emailId)
        assertEquals(open, shown(mixed, expanded = true))
        assertEquals(open, shown(mixed, expanded = true, selected = spam.emailId, chosen = setOf(spam.emailId)))
        assertEquals(listOf(spam.emailId, spam2.emailId), shown(listOf(spam, spam2), expanded = false, selected = spam2.emailId))
    }

    @Test fun parsesEmailCategoryFieldsCountsAndConfig() {
        val summary = parseEmailSummary(
            Json.parseToJsonElement(
                """
                {
                  "email_id": "6666666666666666666666666666666666666666666666666666666666666666",
                  "folder": "inbox",
                  "source": "smtp_inbound",
                  "from": "Shop <receipts@shop.example>",
                  "mail_from": "receipts@shop.example",
                  "subject": "Order #4821 shipped",
                  "effective_category": "purchases",
                  "raw_category": "purchases",
                  "category_source": "sender_rule",
                  "mail_guard": {
                    "v": 1,
                    "engine_rev": 9,
                    "body_evaluated": true,
                    "category": {"category": "purchases", "confidence_bps": 9400}
                  }
                }
                """.trimIndent(),
            ),
        )
        assertEquals("purchases", summary.effectiveCategory)
        assertEquals("purchases", summary.rawCategory)
        assertEquals("sender_rule", summary.categorySource)
        assertEquals(EmailCategory.PURCHASES, summary.resolvedCategory)
        assertEquals(9400, summary.mailGuard?.categoryConfidenceBps)
        assertTrue(summary.canCategorize)
        assertEquals("receipts@shop.example", summary.categorySenderKey)

        val counts = parseEmailCounts(
            Json.parseToJsonElement(
                """
                {
                  "inbox": 3,
                  "inbox_unread": 2,
                  "screener": 0,
                  "sent": 0,
                  "archive": 0,
                  "trash": 0,
                  "categories_enabled": true,
                  "enabled_categories": ["primary", "updates", "purchases"],
                  "category_rules_count": 1,
                  "inbox_categories": {
                    "primary": {"total": 2, "unread": 1},
                    "purchases": {"total": 1, "unread": 1}
                  }
                }
                """.trimIndent(),
            ),
        )
        assertTrue(counts.shouldShowCategoryBar)
        assertEquals(listOf(EmailCategory.PRIMARY, EmailCategory.UPDATES, EmailCategory.PURCHASES), counts.activeCategories)
        assertEquals(1, counts.unreadCount(EmailCategory.PURCHASES))
        assertEquals(0, counts.unreadCount(EmailCategory.UPDATES))

        val config = parseEmailCategoryConfig(
            Json.parseToJsonElement(
                """
                {
                  "enabled": true,
                  "enabled_categories": ["primary", "updates", "forums"],
                  "rules": [{"sender": "news@list.example", "category": "forums", "updated_at": 1760000000000}]
                }
                """.trimIndent(),
            ),
        )
        assertTrue(config.enabled)
        assertEquals(listOf(EmailCategory.PRIMARY, EmailCategory.UPDATES, EmailCategory.FORUMS), config.enabledCategories)
        assertEquals("news@list.example", config.rules.first().sender)
        assertEquals(EmailCategory.FORUMS, config.rules.first().category)

        val guardCfg = parseEmailGuardConfig(
            Json.parseToJsonElement(
                """{"fold_suspected_spam": false, "learned_spam": 5, "learned_ham": 9, "learned_features": 42, "reset_epoch": 2}""",
            ),
        )
        assertFalse(guardCfg.foldSuspectedSpam)
        assertEquals(5, guardCfg.learnedSpam)
        assertEquals(9, guardCfg.learnedHam)
        assertEquals(2, guardCfg.resetEpoch)
    }

    @Test fun onlyTheInboxListIsLimitedToACategory() {
        assertEquals("promotions", shownEmailCategory("inbox", "", "promotions"))
        // The Inbox choice is remembered while another list shows, and that list has none.
        assertNull(shownEmailCategory("sent", "", "promotions"))
        assertNull(shownEmailCategory("inbox", "invoice", "promotions"))
        assertNull(shownEmailCategory("inbox", "", null))
    }
}
