package garden.vayne.chorus.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatManageTest {
    private val dm = ChatSpace("d", "dm", "dm")
    private fun chat(id: String, members: List<String>, kind: String = "member_dm") = ChatChannel(id, "d", kind, id, null, members)

    @Test fun saysWhoseAPrivateChatIsOnEachSide() {
        assertEquals(ChatManage.Sides(listOf("kai"), listOf("robin")), ChatManage.sides(chat("p", listOf("kai", "robin")), dm, setOf("kai")))
        assertNull(ChatManage.sides(chat("p", listOf("kai")), ChatSpace("h", "internal", "Home"), setOf("kai")))
        assertNull(ChatManage.sides(chat("dm", emptyList(), "text"), dm, setOf("kai")))
    }

    @Test fun findsAnExistingPrivateChatInsteadOfMakingAnother() {
        val own = setOf("kai", "june")
        val list = listOf(chat("dm", emptyList(), "text"), chat("p1", listOf("kai", "robin")), chat("p2", listOf("kai", "june")))
        assertEquals("p1", ChatManage.existingPrivate(list, "d", "kai", own)?.id)
        assertNull(ChatManage.existingPrivate(list, "d", "june", own))
        val payload = ChatManage.privatePayload("d", Member("kai", "Kai", "Kai", null, "#aabbcc", emptyList(), null, false))
        assertEquals("member_dm", payload.getString("kind"))
        assertEquals("[\"kai\"]", payload.getJSONArray("member_ids").toString())
    }

    @Test fun privateSpeakerCannotFallBackToAnotherMember() {
        assertEquals("kai", ChatManage.keptSpeaker(listOf("kai"), "june", listOf("june")))
        assertEquals("june", ChatManage.keptSpeaker(listOf("kai", "june"), null, listOf("june")))
        assertEquals("kai", ChatManage.keptSpeaker(listOf("kai", "june"), "kai", listOf("june")))
        assertEquals("june", ChatManage.keptSpeaker(emptyList(), "june", emptyList()))
    }

    @Test fun knowsWhoMayChangeASpace() {
        val info = SpaceInfo("s", "shared", "o", listOf(SpaceAccount("o", null, null), SpaceAccount("a", null, null), SpaceAccount("m", null, null)))
        val roles = mapOf("s|a" to "admin")
        assertEquals("owner", ChatManage.roleIn(roles, "s", info, "o"))
        assertEquals("admin", ChatManage.roleIn(roles, "s", info, "a"))
        assertEquals("member", ChatManage.roleIn(roles, "s", info, "m"))
        assertNull(ChatManage.roleIn(roles, "s", info, "x"))
        assertTrue(ChatManage.canEditSpace("shared", "admin"))
        assertFalse(ChatManage.canEditSpace("dm", "owner"))
        assertFalse(ChatManage.canInvite("shared", "admin"))
        assertTrue(ChatManage.canInvite("shared", "owner"))
    }

    @Test fun groupEditsWriteOnlyWhatChanged() {
        val group = ChatSpace("s", "shared", "Club", "Books")
        assertEquals(0, ChatManage.spaceChanges(group, " Club ", "Books").length())
        assertEquals(setOf("name"), ChatManage.spaceChanges(group, "Book club", "Books").keys().asSequence().toSet())
        assertTrue(ChatManage.spaceChanges(group, "Club", " ").isNull("description"))
    }

    @Test fun inheritedSidesAndKeptSpeakerResolveCurrentLineageAndEnding() {
        val m = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
        ))
        val dm = ChatSpace("dm", "dm", "Robin")
        val kept = ChatChannel("ch1", "dm", "member_dm", "Private", null, listOf(LineageFixture.wren))
        val ended = ChatChannel("ch2", "dm", "member_dm", "Gone", null, listOf(LineageFixture.ash))
        val model = Model(m.members, m.groups, m.membership, m.current, m.since, m.switches,
            spaces = listOf(dm), channels = listOf(kept, ended), lineage = m.lineage)
        val own = model.knownMemberIds

        val sides = ChatManage.inheritedSides(kept, model, own)!!
        assertEquals(listOf(LineageFixture.ember), sides.mine)
        assertEquals(listOf(LineageFixture.ash), ChatManage.keptMembers(ended, model, own))
        assertEquals(emptyList<String>(), ChatManage.inheritedSides(ended, model, own)?.mine)
        assertEquals(null, ChatManage.keptSpeaker(emptyList(), LineageFixture.ember, listOf(LineageFixture.ember), closedForUs = true))
    }

    @Test fun canSendNowAndShareableChannelsFailClosedOnEndedChatsAndMissingThreads() {
        val m = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
        ))
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("dm", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "dm").put("owner_account_id", LineageFixture.ME))))))
        val dm = ChatSpace("dm", "dm", "Robin")
        val openDm = ChatChannel("ch_open", "dm", "member_dm", "Open", null, listOf(LineageFixture.wren))
        val endedDm = ChatChannel("ch_end", "dm", "member_dm", "Ended", null, listOf(LineageFixture.ash))
        val endedThread = ChatChannel("th_end", "dm", "thread", "Thread", "pm_end")
        val missingThread = ChatChannel("th_missing", "dm", "thread", "Missing", "pm_gone")
        val rootMsg = ChatMessage("pm_end", "ch_end", listOf(LineageFixture.ash), "hi", 10L, null, "all", emptySet(), LineageFixture.ME, null, emptyList())
        val model = Model(
            m.members, m.groups, m.membership,
            listOf(Entry("member", LineageFixture.wren, "front", true)),
            m.since, m.switches,
            spaces = listOf(dm),
            channels = listOf(openDm, endedDm, endedThread, missingThread),
            chatMessages = mapOf("ch_end" to listOf(rootMsg)),
            channelPermissionState = perms,
            lineage = m.lineage,
        )

        assertTrue(ChatManage.canSendNow(model, "ch_open", LineageFixture.ME, listOf(LineageFixture.wren)).ok)
        assertFalse(ChatManage.canSendNow(model, "ch_open", LineageFixture.ME, listOf(LineageFixture.ash)).ok)
        val endCheck = ChatManage.canSendNow(model, "ch_end", LineageFixture.ME, listOf(LineageFixture.ash))
        assertFalse(endCheck.ok)
        assertEquals("You can't write here any more.", endCheck.reason)
        // Closed thread parent & missing thread parent both fail closed (Astra H3/H4)
        assertFalse(ChatManage.canSendNow(model, "th_end", LineageFixture.ME, listOf(LineageFixture.ash)).ok)
        assertFalse(ChatManage.canSendNow(model, "th_missing", LineageFixture.ME, listOf(LineageFixture.wren)).ok)
        // Shareable channels exclude ended/closed and threads
        assertEquals(listOf("ch_open"), ChatManage.shareableChannels(model, LineageFixture.ME).map { it.id })
    }
}
