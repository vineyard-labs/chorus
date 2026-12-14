package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatChannel
import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.ChatMessage
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.ChatSpeaker
import garden.vayne.chorus.data.ChatThreads
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.Entry
import garden.vayne.chorus.data.LineageFixture
import garden.vayne.chorus.data.Model
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** Closed-for-us notice, Chat info state, quiet composer copy, and reversal reopening (Android). */
class ClosedChatTest {
    private val dmSpace = ChatSpace("dm1", "dm", "Robin")

    private fun closedModel(memberIds: List<String>, reversed: Boolean = false): Pair<Model, ChatChannel> {
        val base = LineageFixture.model(LineageFixture.Remap(
            *memberIds.map { LineageFixture.Change(listOf(it), emptyList(), "ended") }.toTypedArray(),
            reversed = reversed,
        ))
        val ch = ChatChannel("ch1", "dm1", "member_dm", "Private", null, memberIds)
        val model = Model(
            base.members, base.groups, base.membership,
            listOf(Entry("member", memberIds.first(), "front", true)),
            base.since, base.switches,
            spaces = listOf(dmSpace),
            channels = listOf(ch),
            lineage = base.lineage,
        )
        return model to ch
    }

    @Test fun singleEndedMemberDerivesNoticeInfoLineRemapIdAndQuietComposer() {
        val (model, ch) = closedModel(listOf(LineageFixture.ash))
        val closed = ChatManage.closedUi(ch, model, model.knownMemberIds)!!
        assertEquals("Ash is no longer present", closed.text)
        assertEquals("You can't write here any more.", closed.composerLine)
        assertEquals(LineageFixture.remapId(0), closed.remapId)
        assertFalse(ChatOrganize.shown(model)(ch.id))
        assertNull(ChatManage.keptSpeaker(
            ChatManage.inheritedSides(ch, model, model.knownMemberIds)?.mine,
            ChatSpeaker.pick(model, ch.id),
            emptyList(),
            closedForUs = true,
        ))
    }

    @Test fun pluralEndedMembersUseAndNames() {
        val (model, ch) = closedModel(listOf(LineageFixture.ash, LineageFixture.kit))
        val closed = ChatManage.closedUi(ch, model, model.knownMemberIds)!!
        assertEquals("Ash and Kit are no longer present", closed.text)
        assertEquals("You can't write here any more.", closed.composerLine)
    }

    @Test fun reversedEndingRemapReopensChatAndClearsNotice() {
        val (model, ch) = closedModel(listOf(LineageFixture.ash), reversed = true)
        assertNull(ChatManage.closedUi(ch, model, model.knownMemberIds))
        assertTrue(ChatOrganize.shown(model)(ch.id))
    }

    @Test fun internalClosedChatShowsInfoLineWithoutDmNoticeOrComposer() {
        val base = LineageFixture.model(LineageFixture.Remap(LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended")))
        val ch = ChatChannel("ch_int", "sp_int", "member_dm", "Private", null, listOf(LineageFixture.ash))
        val model = Model(
            base.members, base.groups, base.membership,
            listOf(Entry("member", LineageFixture.ash, "front", true)),
            base.since, base.switches,
            spaces = listOf(ChatSpace("sp_int", "internal", "Home")),
            channels = listOf(ch),
            lineage = base.lineage,
        )
        val closed = ChatManage.closedUi(ch, model, model.knownMemberIds)!!
        assertFalse(closed.isDm)
        assertNull(closed.composerLine)
        assertEquals("Ash is no longer present", closed.text)
        assertFalse(ChatOrganize.shown(model)(ch.id))
        assertFalse(ChatManage.canSendNow(model, ch.id, LineageFixture.ME, listOf(LineageFixture.ash)).ok)
    }

    @Test fun closedThreadDerivesNoticeFromThreadParentHintEvenBeforeWindowMessagesLoad() {
        val (baseModel, parentCh) = closedModel(listOf(LineageFixture.ash))
        val parentMsg = ChatMessage(
            id = "m_parent",
            channelId = parentCh.id,
            authors = listOf(LineageFixture.ash),
            text = "root",
            occurredAt = 10L,
            cw = null,
            visibilityMode = "all",
            visibleMemberIds = emptySet(),
            accountId = LineageFixture.ME,
            replyTo = null,
            attachments = emptyList(),
        )
        val thread = ChatChannel("th1", "dm1", "thread", "Thread", parentMsg.id, emptyList())
        val model = Model(
            baseModel.members, baseModel.groups, baseModel.membership,
            baseModel.current, baseModel.since, baseModel.switches,
            spaces = baseModel.spaces,
            channels = listOf(parentCh, thread),
            lineage = baseModel.lineage,
        )
        assertNull(ChatManage.closedUi(thread, model, model.knownMemberIds))
        assertFalse(ChatManage.threadSendingReady(thread, null))
        val replicaMeta = org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("message", org.json.JSONObject().put(parentMsg.id, org.json.JSONObject()
                .put("exists", true)
                .put("fields", org.json.JSONObject()
                    .put("channel_id", parentCh.id)
                    .put("deleted_at", 99L)))))
        val resolvedParent = ChatThreads.parentChannelFromProjection(replicaMeta, model, thread)!!
        assertEquals(parentCh.id, resolvedParent.id)
        assertTrue(ChatManage.threadSendingReady(thread, resolvedParent))
        val closedFromMeta = ChatManage.closedUi(thread, model, model.knownMemberIds, parentChannelHint = resolvedParent)!!
        assertTrue(closedFromMeta.isDm)
        assertEquals("Ash is no longer present", closedFromMeta.text)
        val closed = ChatManage.closedUi(thread, model, model.knownMemberIds, parentHint = parentMsg)!!
        assertTrue(closed.isDm)
        assertEquals("Ash is no longer present", closed.text)
    }

    @Test fun closedAnnouncementTrackerFiresOnlyOnOpenToClosedTransition() {
        val init = ChatManage.nextClosedAnnouncement(ChatManage.ClosedAnnouncementState(), "ch1", "r1", "Ash is no longer present")
        assertNull(init.second)
        val rename = ChatManage.nextClosedAnnouncement(init.first, "ch1", "r1", "Ashley is no longer present")
        assertNull(rename.second)
        val open = ChatManage.nextClosedAnnouncement(ChatManage.ClosedAnnouncementState(), "ch2", null, "")
        val closed = ChatManage.nextClosedAnnouncement(open.first, "ch2", "r2", "Ash is no longer present")
        assertEquals("Ash is no longer present", closed.second)
        val duplicate = ChatManage.nextClosedAnnouncement(closed.first, "ch2", "r2", "Ash is no longer present")
        assertNull(duplicate.second)
        val reopened = ChatManage.nextClosedAnnouncement(duplicate.first, "ch2", null, "")
        val reclosed = ChatManage.nextClosedAnnouncement(reopened.first, "ch2", "r2", "Ash is no longer present")
        assertEquals("Ash is no longer present", reclosed.second)
    }

    @Test fun boundedRemapExpiryTriggersSingleRefreshAndReopensAfterUntilAt() = runBlocking {
        val baseAt = LineageFixture.DEC1
        val endAt = baseAt + 1_000L
        val mid = baseAt + 500L
        val base = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
            at = baseAt,
            until = endAt,
        ), now = mid)
        val ch = ChatChannel("ch1", "dm1", "member_dm", "Private", null, listOf(LineageFixture.ash))
        val front = listOf(Entry("member", LineageFixture.ash, "front", true))
        val before = Model(base.members, base.groups, base.membership, front, base.since, base.switches, spaces = listOf(dmSpace), channels = listOf(ch), lineage = base.lineage)
        assertEquals(endAt, before.lineage?.until)
        assertEquals("Ash is no longer present", ChatManage.closedUi(ch, before, before.knownMemberIds)?.text)
        assertFalse(ChatOrganize.shown(before)(ch.id))
        var now = mid
        var woken = 0
        val waits = mutableListOf<Long>()
        Chorus.awaitWakeUntil(before.lineage!!.until!!, nowMs = { now }, wait = { ms -> waits += ms; now += ms }, onWake = { woken += 1 })
        assertEquals(listOf(500L), waits)
        assertEquals(1, woken)
        val after = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
            at = baseAt,
            until = endAt,
        ), now = endAt)
        val reopened = Model(after.members, after.groups, after.membership, front, after.since, after.switches, spaces = listOf(dmSpace), channels = listOf(ch), lineage = after.lineage)
        assertNull(ChatManage.closedUi(ch, reopened, reopened.knownMemberIds))
        assertTrue(ChatOrganize.shown(reopened)(ch.id))
    }
}
