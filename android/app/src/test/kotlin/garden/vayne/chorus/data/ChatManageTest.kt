package garden.vayne.chorus.data

import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executors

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

    @Test fun runValidatedSendAbortsWithoutOpsWhenClosureOrSpeakerRevocationLandsBeforeDispatcherCommit() = runBlocking {
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("dm", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "dm").put("owner_account_id", LineageFixture.ME))))))
        val dm = ChatSpace("dm", "dm", "Robin")
        val openDm = ChatChannel("ch_open", "dm", "member_dm", "Open", null, listOf(LineageFixture.wren))
        val parentDm = ChatChannel("ch_parent", "dm", "member_dm", "Parent", null, listOf(LineageFixture.ash))
        val th = ChatChannel("th1", "dm", "thread", "Thread", "pm1")
        val rootMsg = ChatMessage("pm1", "ch_parent", listOf(LineageFixture.ash), "hi", 10L, null, "all", emptySet(), LineageFixture.ME, null, emptyList())
        val front = listOf(Entry("member", LineageFixture.wren, "front", true), Entry("member", LineageFixture.ash, "front", false))

        fun buildModel(endAsh: Boolean, removeWren: Boolean): Model {
            val remaps = buildList {
                if (endAsh) add(LineageFixture.Remap(LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended")))
                if (removeWren) add(LineageFixture.Remap(LineageFixture.Change(listOf(LineageFixture.wren), emptyList(), "ended")))
            }.toTypedArray()
            val m = LineageFixture.model(*remaps)
            return Model(
                m.members, m.groups, m.membership, front, m.since, m.switches,
                spaces = listOf(dm),
                channels = listOf(openDm, parentDm, th),
                chatMessages = mapOf("ch_parent" to listOf(rootMsg)),
                channelPermissionState = perms,
                lineage = m.lineage,
            )
        }

        val disp = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            var storeModel = buildModel(endAsh = false, removeWren = false)
            val committed1 = mutableListOf<ChatManage.QueuedOp>()
            assertTrue(ChatManage.canSendNow(storeModel, "ch_parent", LineageFixture.ME, listOf(LineageFixture.ash)).ok)
            storeModel = buildModel(endAsh = true, removeWren = false)
            val err1 = runCatching {
                ChatManage.runValidatedSend(
                    dispatcher = disp,
                    readLatest = { storeModel to LineageFixture.ME },
                    validateAndBuild = { latest, acct ->
                        val chk = ChatManage.canSendNow(latest, "ch_parent", acct, listOf(LineageFixture.ash))
                        check(chk.ok) { chk.reason ?: "denied" }
                        listOf(
                            ChatManage.QueuedOp("attachment.create", "att1", org.json.JSONObject(), "space:dm"),
                            ChatManage.QueuedOp("message.send", "msg1", org.json.JSONObject(), "space:dm"),
                        ) to Unit
                    },
                    commit = { ops -> committed1 += ops },
                )
            }
            assertTrue(err1.isFailure)
            assertTrue(committed1.isEmpty())

            val committed2 = mutableListOf<ChatManage.QueuedOp>()
            val err2 = runCatching {
                ChatManage.runValidatedSend(
                    dispatcher = disp,
                    readLatest = { storeModel to LineageFixture.ME },
                    validateAndBuild = { latest, acct ->
                        val mainChk = ChatManage.canSendNow(latest, "ch_open", acct, listOf(LineageFixture.wren))
                        check(mainChk.ok) { mainChk.reason ?: "denied" }
                        val alsoChk = ChatManage.canSendNow(latest, "ch_parent", acct, listOf(LineageFixture.ash))
                        check(alsoChk.ok) { alsoChk.reason ?: "denied" }
                        listOf(
                            ChatManage.QueuedOp("message.send", "msg_main", org.json.JSONObject(), "space:dm"),
                            ChatManage.QueuedOp("message.send", "msg_also", org.json.JSONObject(), "space:dm"),
                        ) to Unit
                    },
                    commit = { ops -> committed2 += ops },
                )
            }
            assertTrue(err2.isFailure)
            assertTrue(committed2.isEmpty())

            storeModel = buildModel(endAsh = false, removeWren = true)
            val committed3 = mutableListOf<ChatManage.QueuedOp>()
            val err3 = runCatching {
                ChatManage.runValidatedSend(
                    dispatcher = disp,
                    readLatest = { storeModel to LineageFixture.ME },
                    validateAndBuild = { latest, acct ->
                        val chk = ChatManage.canSendNow(latest, "ch_open", acct, listOf(LineageFixture.wren))
                        check(chk.ok) { chk.reason ?: "denied" }
                        listOf(
                            ChatManage.QueuedOp("attachment.create", "att_copy", org.json.JSONObject(), "space:dm"),
                            ChatManage.QueuedOp("message.forward", "fwd1", org.json.JSONObject(), "space:dm"),
                        ) to Unit
                    },
                    commit = { ops -> committed3 += ops },
                )
            }
            assertTrue(err3.isFailure)
            assertTrue(committed3.isEmpty())
        } finally {
            disp.close()
        }
    }

    @Test fun precheckAuthorsUsesParsedSigilAuthorsWhenAutoproxyOffAndRequiresExplicitSpeakerForBlankSend() {
        val m = LineageFixture.model()
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("h", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "internal").put("owner_account_id", LineageFixture.ME))))))
        val sp = ChatSpace("h", "internal", "Home")
        val ch = ChatChannel("ch", "h", "text", "general", null, emptyList())
        val model = Model(
            m.members, m.groups, m.membership, emptyList(), m.since, m.switches,
            spaces = listOf(sp), channels = listOf(ch), channelPermissionState = perms, lineage = m.lineage,
        )
        // Autoproxy off (`speakerId = null`) with valid sigil producing previewAuthors = [wren]: precheck passes
        val sigilAuthors = ChatManage.precheckAuthors("w: hi", listOf(LineageFixture.wren), null)
        assertTrue(ChatManage.canSendNow(model, "ch", LineageFixture.ME, sigilAuthors).ok)
        // Blank attachment/checklist send without explicit speaker still fails precheck
        val blankAuthors = ChatManage.precheckAuthors("   ", listOf(LineageFixture.wren), null)
        assertFalse(ChatManage.canSendNow(model, "ch", LineageFixture.ME, blankAuthors).ok)
        // Blank attachment send with explicit speaker passes
        val explicitBlank = ChatManage.precheckAuthors("", emptyList<String>(), LineageFixture.wren)
        assertTrue(ChatManage.canSendNow(model, "ch", LineageFixture.ME, explicitBlank).ok)
    }

    private fun msg(id: String, channel: String, author: String = LineageFixture.wren) =
        ChatMessage(id, channel, listOf(author), "hi", 10L, null, "all", emptySet(), LineageFixture.ME, null, emptyList())

    /** A replica projection that knows where these messages were written. */
    private fun projection(vararg rows: Pair<String, String>) = org.json.JSONObject().put("rows", org.json.JSONObject()
        .put("message", org.json.JSONObject().apply {
            for ((id, channel) in rows) put(id, org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("channel_id", channel)))
        }))

    @Test fun switchingFromThreadAToThreadBWhoseParentIsUnknownRefusesTheSend() {
        val m = LineageFixture.model()
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("h", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "internal").put("owner_account_id", LineageFixture.ME))))))
        val chA = ChatChannel("chA", "h", "text", "a", null)
        val chB = ChatChannel("chB", "h", "text", "b", null)
        val thA = ChatChannel("thA", "h", "thread", "A", "pmA")
        val thB = ChatChannel("thB", "h", "thread", "B", "pmB")
        // pmA is loaded; pmB is in no index (and, at first, in no replica row)
        fun build(loadB: Boolean) = Model(m.members, m.groups, m.membership, emptyList(), m.since, m.switches,
            spaces = listOf(ChatSpace("h", "internal", "Home")), channels = listOf(chA, chB, thA, thB),
            chatMessages = mapOf("chA" to listOf(msg("pmA", "chA"))) + (if (loadB) mapOf("chB" to listOf(msg("pmB", "chB"))) else emptyMap()),
            channelPermissionState = perms, lineage = m.lineage)
        val model = build(loadB = false)
        val me = LineageFixture.ME
        val authors = listOf(LineageFixture.wren)

        // the composer's read of thread A is not thread B's, so B has no parent and does not send
        val readA = ChatThreads.ParentRead("thA", "pmA", chA, msg("pmA", "chA"))
        assertEquals(readA, ChatThreads.parentFor(readA, thA))
        assertNull(ChatThreads.parentFor(readA, thB))
        val shownB = ChatThreads.parentFor(readA, thB)?.channel ?: ChatThreads.parentChannel(model, thB)
        assertFalse(ChatManage.threadSendingReady(thB, shownB))

        // inside the store turn: unknown ancestry refuses, whatever parent the composer still holds
        val unknown = ChatManage.SendTurn(model) { projection() }
        assertEquals("This thread is no longer available.", runCatching { unknown.liveThreadParent(thB, chA) }.exceptionOrNull()?.message)
        assertEquals("This thread is no longer available.", runCatching { unknown.liveThreadParent(thB, null) }.exceptionOrNull()?.message)
        // the replica knows pmB is in chB: A's parent is a mismatch, B's own is the answer
        val known = ChatManage.SendTurn(model) { projection("pmB" to "chB") }
        assertEquals("This thread is no longer available.", runCatching { known.liveThreadParent(thB, chA) }.exceptionOrNull()?.message)
        assertEquals(chB, known.liveThreadParent(thB, chB))
        assertNull("not a thread", known.liveThreadParent(chA, null))

        // a same-space hint never wins over ancestry the indexes know
        val loadedB = build(loadB = true)
        assertTrue(ChatManage.canSendNow(loadedB, "thB", me, authors, parentChannelHint = chB).ok)
        assertFalse(ChatManage.canSendNow(loadedB, "thB", me, authors, parentChannelHint = chA).ok)
    }

    @Test fun changingTheParentsKeptSpeakersDuringStagingIsHonoured() {
        val m = LineageFixture.model()
        val ash = LineageFixture.ash
        val wren = LineageFixture.wren
        val me = LineageFixture.ME
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("dm", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "dm").put("owner_account_id", me))))))
        // the composer read the parent while it was kept to Ash and Wren
        val shown = ChatChannel("ch_parent", "dm", "member_dm", "Parent", null, listOf(ash, wren))
        // while files staged, Ash was taken off it; Wren keeps it open
        val live = shown.copy(memberIds = listOf(wren))
        val th = ChatChannel("th", "dm", "thread", "Thread", "pm1")
        val front = listOf(Entry("member", wren, "front", true), Entry("member", ash, "front", false))
        fun model(loaded: Boolean) = Model(m.members, m.groups, m.membership, front, m.since, m.switches,
            spaces = listOf(ChatSpace("dm", "dm", "Robin")), channels = listOf(live, th),
            chatMessages = if (loaded) mapOf("ch_parent" to listOf(msg("pm1", "ch_parent"))) else emptyMap(),
            channelPermissionState = perms, lineage = m.lineage)

        for (loaded in listOf(true, false)) {
            val latest = model(loaded)
            // the old object's kept speakers do not stand in for the live parent's
            assertFalse("loaded=$loaded", ChatManage.canSendNow(latest, "th", me, listOf(ash), parentChannelHint = shown).ok)
            assertTrue("loaded=$loaded", ChatManage.canSendNow(latest, "th", me, listOf(wren), parentChannelHint = shown).ok)
            // the store turn resolves the live parent, with today's kept speakers
            val parent = ChatManage.SendTurn(latest) { projection("pm1" to "ch_parent") }.liveThreadParent(th, shown)
            assertEquals(listOf(wren), parent?.memberIds)
            assertFalse(ChatManage.canSendNow(latest, "th", me, listOf(ash), parentChannelHint = parent).ok)
        }
    }
}
