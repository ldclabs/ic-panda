package net.dmsg.android.core

import java.util.Base64
import kotlinx.serialization.json.Json
import org.junit.Assert.*
import org.junit.Test

class ChannelModelsTest {
    private fun details() = parseChannelDetails(Json.parseToJsonElement("""{"id":"channel","name":"Channel","left":false,"muted":false,"hidden":false,"muted_until":null,"notification_pending":false,"notification_conflict":false,"readable_epochs":[9007199254740993],"ledger":{"type":"distribution","status":"active","epoch":9007199254740993,"head":"head","members":{"owner":{"account":"owner","role":"owner","can_rotate":true,"joined_epoch":1,"history":[]},"admin":{"account":"admin","role":"admin","can_rotate":true,"joined_epoch":1,"history":[]},"member":{"account":"member","role":"member","can_rotate":false,"joined_epoch":3,"history":[[1,2]]}}}}"""))
    @Test fun rolesNeverGrantAnAdministratorOwnerPrivilegesAndHistoricalMembershipIsReadOnly() {
        val d = details()
        assertTrue(d.canRemove("owner", d.member("admin")!!))
        assertFalse(d.canRemove("admin", d.member("owner")!!))
        assertFalse(d.canRemove("admin", d.member("admin")!!))
        assertTrue(d.canRemove("admin", d.member("member")!!))
        assertFalse(d.canManage("member"))
        assertFalse(d.copy(status = "archived").canManage("owner"))
        assertFalse(d.copy(left = true).canManage("owner"))
        assertEquals(9007199254740993uL, d.epoch)
        assertEquals(listOf(1uL to 2uL), d.member("member")!!.history)
    }
    @Test fun externalInvitationsUseExactRoutesAndUnsignedDeadlines() {
        val id = "ab".repeat(32)
        val raw = """{"format":"dmsg-channel-invitation/1","channel":"$id","genesis":"$id","head":"$id","invitation":"$id","account":"040g2081040g2081040g","name":"Reviewed channel","expires_at":18446744073709551615}"""
        val encoded = Base64.getUrlEncoder().withoutPadding().encodeToString(raw.toByteArray())
        val link = "dmsg://channel/join#$encoded"
        assertEquals(ULong.MAX_VALUE, ChannelInvitation.parse(link)?.expiresAt)
        assertNull(ChannelInvitation.parse("dmsg://channel/join?approve=true#$encoded"))
        assertNull(ChannelInvitation.parse("dmsg://channel.evil/join#$encoded"))
        assertNull(ChannelInvitation.parse("$link="))
        assertNull(ChannelInvitation.parse(raw.replace(id, "invalid")))
    }
    @Test fun missingAuthorityFieldsAreNotTreatedAsEmptyMembers() {
        assertTrue(runCatching { parseChannelDetails(Json.parseToJsonElement("""{"id":"channel","name":"Channel"}""")) }.isFailure)
        assertTrue(runCatching { parseParticipants(Json.parseToJsonElement("""{"040g2081040g2081040g":{"name":"Mina"}}""")) }.isFailure)
        val names = parseParticipants(Json.parseToJsonElement("""{"040g2081040g2081040g":{"name":"Mina","updated_at":9007199254740993,"observed_at_ms":42},"040g2082040g2082040g":{"name":"Mina","updated_at":8,"observed_at_ms":42}}"""))
        assertEquals(2, names.size)
        assertEquals(9007199254740993uL, names.getValue("040g2081040g2081040g").updatedAt)
    }
    @Test fun parsesChannelPqStatus() {
        val status = parseChannelPqStatus(Json.parseToJsonElement("""{"effective":false,"total_recipients":3,"pq_recipients":2}"""))
        assertFalse(status.effective)
        assertEquals(3uL, status.totalRecipients)
        assertEquals(2uL, status.pqRecipients)
    }
    @Test fun unreadConversationsLeaveOutMutedArchivedAndLeftChannels() {
        fun channel(id: String, unread: ULong, muted: Boolean = false, status: String = "active") = net.dmsg.core.ChannelItem(
            id = id, name = id, unread = unread, draft = "", preview = "", lastAt = 1u,
            muted = muted, status = status, canPublish = true, canInvite = false, pendingSends = 0u, readThrough = 0u, news = false,
        )
        assertEquals(2, unreadConversationCount(listOf(
            channel("active", 2u),
            channel("muted", 5u, muted = true),
            channel("archived", 3u, status = "archived"),
            channel("left", 4u, status = "left"),
        )))
    }
    @Test fun timelineRefreshPreservesPreviouslyLoadedOlderMessagesAndCursor() {
        fun message(seq: ULong) = net.dmsg.core.MessageItem(
            id = "m-$seq", sequence = seq, account = "040g2081040g2081040g", text = "msg $seq",
            createdAtMs = seq * 1000uL, attachmentName = null, attachmentMime = null, attachmentSize = null,
            unreadable = false, digest = "d-$seq", replySequence = null, edited = false, retracted = false,
            attachmentDeleted = false, hidden = false,
        )
        val initial = MessageTimeline(
            channel = "ch",
            items = (101uL..200uL).map(::message),
            hasMore = true,
            before = 101uL,
        )
        val withOlder = initial.withPage(
            net.dmsg.core.MessagePage(generation = 1uL, items = (1uL..100uL).map(::message), hasMore = false, nextBefore = null),
            older = true,
        )
        assertEquals(200, withOlder.items.size)
        assertFalse(withOlder.hasMore)
        assertNull(withOlder.before)

        val refreshed = withOlder.withPage(
            net.dmsg.core.MessagePage(generation = 1uL, items = (102uL..201uL).map(::message), hasMore = true, nextBefore = 102uL),
            older = false,
        )
        assertEquals(201, refreshed.items.size)
        assertEquals(1uL, refreshed.items.first().sequence)
        assertEquals(201uL, refreshed.items.last().sequence)
        assertFalse(refreshed.hasMore)
        assertNull(refreshed.before)
    }
}
