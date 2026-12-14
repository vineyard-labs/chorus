package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatChannel
import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatSpace
import garden.vayne.chorus.data.ChatSpeaker
import garden.vayne.chorus.data.Entry
import garden.vayne.chorus.data.LineageFixture
import garden.vayne.chorus.data.Model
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
        assertEquals("Nobody can speak here — Ash is no longer present.", closed.composerLine)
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
        assertEquals("Nobody can speak here — Ash and Kit are no longer present.", closed.composerLine)
    }

    @Test fun reversedEndingRemapReopensChatAndClearsNotice() {
        val (model, ch) = closedModel(listOf(LineageFixture.ash), reversed = true)
        assertNull(ChatManage.closedUi(ch, model, model.knownMemberIds))
        assertTrue(ChatOrganize.shown(model)(ch.id))
    }
}
