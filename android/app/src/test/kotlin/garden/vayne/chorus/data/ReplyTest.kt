package garden.vayne.chorus.data

import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test
import java.util.concurrent.Executors

class ReplyTest {
    private fun m(id: String, archived: Boolean = false) = Member(id, id.uppercase(), null, null, "#C0694E", emptyList(), null, archived)
    private fun model(members: List<Member>, current: List<Entry>) = Model(members, emptyList(), emptyMap(), current, null, emptyList())

    @Test fun explicitlyEmptyConfiguredPoolDoesNotPickTheOnlySystemMember() {
        val body = ResolvedFront("body", "Body", emptyList(), emptyList(), null, "independent", null, false,
            emptyList(), emptyList(), emptyMap())
        val named = NamedFronts("{}", emptyList(), emptyMap(), mapOf("body" to body), "body")
        fun configured(member: Member) = Model(listOf(member), emptyList(), emptyMap(), emptyList(), null, emptyList(), namedFronts = named)
        assertNull(Reply.speaker(configured(m("kai"))))
        assertEquals("me", Reply.speaker(configured(m("me").copy(isSelf = true)))?.id)
        // Legacy accounts retain the old sole-active-member default.
        assertEquals("kai", Reply.speaker(model(listOf(m("kai")), emptyList()))?.id)
    }

    @Test
    fun speaksAsThePrimaryFronterThenTheFirstFronter() {
        val all = listOf(m("kai"), m("june"), m("rin"))
        val cur = listOf(Entry("member", "kai", "front", false), Entry("member", "june", "front", true), Entry("member", "rin", "cocon", false))
        assertEquals("june", Reply.speaker(model(all, cur))?.id)
        assertEquals("kai", Reply.speaker(model(all, cur.map { it.copy(isPrimary = false) }))?.id)
    }

    @Test
    fun aPersonSpeaksAsThemselvesAndAnEmptyFrontHasNoSpeaker() {
        assertEquals("me", Reply.speaker(model(listOf(m("me"), m("gone", archived = true)), emptyList()))?.id)
        assertNull(Reply.speaker(model(listOf(m("kai"), m("june")), listOf(Entry("member", "kai", "cocon", false)))))
    }

    @Test
    fun theMentionedMemberSpeaksWhileActive() {
        val all = listOf(m("kai"), m("june"), m("old", archived = true))
        val cur = listOf(Entry("member", "kai", "front", true))
        assertEquals("june", Reply.speaker(model(all, cur), "june")?.id)
        assertEquals("kai", Reply.speaker(model(all, cur), "old")?.id)
        assertEquals("kai", Reply.speaker(model(all, cur), null)?.id)
    }

    @Test fun staleReplyAsUsesLineageAndEndedFallsBackOrRefuses() {
        val base = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
        ))
        val m = Model(
            base.members, base.groups, base.membership,
            listOf(Entry("member", LineageFixture.kai, "front", true)),
            base.since, base.switches, lineage = base.lineage,
        )
        // Replaced `wren` resolves through lineage to `ember`, even when `kai` fronts
        assertEquals(LineageFixture.ember, Reply.speaker(m, LineageFixture.wren)?.id)
        // Ended `ash` must never be returned as `ash` even if still un-archived in `active`
        assertEquals(LineageFixture.kai, Reply.speaker(m, LineageFixture.ash)?.id)

        // Quick reply prepare() checks latest channel & inherited policy and fails closed (Astra H3, Fox M2)
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("dm", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "dm").put("owner_account_id", LineageFixture.ME))))))
        val dm = ChatSpace("dm", "dm", "Robin")
        val chOpen = ChatChannel("ch_open", "dm", "member_dm", "Open", null, listOf(LineageFixture.wren))
        val chEnd = ChatChannel("ch_end", "dm", "member_dm", "Ended", null, listOf(LineageFixture.ash))
        val thEnd = ChatChannel("th_end", "dm", "thread", "ClosedThread", "m_end")
        val thMissing = ChatChannel("th_missing", "dm", "thread", "MissingThread", "m_missing")
        val mEnd = ChatMessage("m_end", "ch_end", listOf(LineageFixture.ash), "old", 10L, null, "all", emptySet(), LineageFixture.ME, null, emptyList())
        val richModel = Model(
            base.members, base.groups, base.membership,
            listOf(Entry("member", LineageFixture.ember, "front", true)),
            base.since, base.switches,
            spaces = listOf(dm),
            channels = listOf(chOpen, chEnd, thEnd, thMissing),
            chatMessages = mapOf("ch_end" to listOf(mEnd)),
            channelPermissionState = perms,
            lineage = base.lineage,
        )
        // Stale notification on ended D-098 chat refuses and never says "Sent as Ash"
        assertEquals(Reply.Outcome.Refused("Open Chorus to reply"),
            Reply.prepare(richModel, LineageFixture.ME, "ch_end", "m_end", LineageFixture.ash, "hello"))
        // Closed parent thread refuses
        assertEquals(Reply.Outcome.Refused("Open Chorus to reply"),
            Reply.prepare(richModel, LineageFixture.ME, "th_end", "m_end", LineageFixture.ember, "hello"))
        // Missing thread parent ancestry refuses
        assertEquals(Reply.Outcome.Refused("Open Chorus to reply"),
            Reply.prepare(richModel, LineageFixture.ME, "th_missing", "m_missing", LineageFixture.ember, "hello"))
        // Open kept channel with pre-remap reply_as=`wren` resolves once to `ember`
        val ready = Reply.prepare(richModel, LineageFixture.ME, "ch_open", null, LineageFixture.wren, "hi") as Reply.Outcome.Ready
        assertEquals(LineageFixture.ember, ready.speaker.id)
    }

    @Test fun quickReplyRevalidatesInsideAtomicDispatcherBeforeEnqueue() = runBlocking {
        val perms = ChannelPermissions.snapshot(org.json.JSONObject().put("rows", org.json.JSONObject()
            .put("space", org.json.JSONObject().put("dm", org.json.JSONObject().put("exists", true)
                .put("fields", org.json.JSONObject().put("kind", "dm").put("owner_account_id", LineageFixture.ME))))))
        val dm = ChatSpace("dm", "dm", "Robin")
        val ch = ChatChannel("ch_priv", "dm", "member_dm", "Private", null, listOf(LineageFixture.ash))
        fun modelWith(ended: Boolean): Model {
            val base = if (ended) LineageFixture.model(LineageFixture.Remap(LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended")))
            else LineageFixture.model()
            return Model(
                base.members, base.groups, base.membership,
                listOf(Entry("member", LineageFixture.ash, "front", true)),
                base.since, base.switches,
                spaces = listOf(dm), channels = listOf(ch), channelPermissionState = perms, lineage = base.lineage,
            )
        }
        val disp = Executors.newSingleThreadExecutor().asCoroutineDispatcher()
        try {
            val live = modelWith(ended = true)
            val queued = mutableListOf<ChatManage.QueuedOp>()
            val outcome = Reply.sendValidated(
                dispatcher = disp,
                readLatest = { live to LineageFixture.ME },
                channelId = "ch_priv",
                spaceScope = "space:dm",
                messageId = null,
                replyAs = LineageFixture.ash,
                text = "hello",
                newId = { "op1" },
                commit = { queued += it },
            )
            assertEquals(Reply.Outcome.Refused("Open Chorus to reply"), outcome)
            assertTrue(queued.isEmpty())
        } finally {
            disp.close()
        }
    }
}
