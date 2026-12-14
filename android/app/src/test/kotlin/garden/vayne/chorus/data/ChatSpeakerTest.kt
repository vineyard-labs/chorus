package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class ChatSpeakerTest {
    @Test fun pendingChannelPreferenceWinsAndCoreReceivesFullContext() {
        val account = "account"
        val channel = ChatChannel("c", "s", "text", "general", null)
        fun row(mode: String, member: String? = null) = JSONObject().put("exists", true)
            .put("fields", JSONObject().put("value", JSONObject().put("mode", mode).apply {
                if (member != null) put("member", member)
            }))
        val projection = JSONObject().put("rows", JSONObject().put("pref", JSONObject()
            .put("$account||autoproxy:c", row("front"))
            .put("||autoproxy:c", row("latch"))))
        val choices = ChatSpeaker.preferences(projection, account, listOf(channel))
        assertEquals(SpeakerDefault("latch"), choices["c"])
        val members = listOf("kai", "moss").map {
            Member(it, it, null, null, "#fff", emptyList(), null, false)
        }
        val model = Model(members, emptyList(), emptyMap(), listOf(Entry("member", "kai", "front", true)),
            null, emptyList(), speakerDefaults = choices, lastAuthorsByChannel = mapOf("c" to listOf("moss")))
        val picked = ChatSpeaker.pick(model, "c", withLineage = { input, _, _, _, _, _, _ ->
            val context = JSONObject(input)
            assertEquals("latch", context.getString("mode"))
            assertEquals("moss", context.getJSONArray("last_authors").getString(0))
            assertEquals("kai", context.getJSONArray("fronting").getJSONObject(0).getString("member_id"))
            assertEquals(2, context.getJSONArray("members").length())
            JSONArray().put("moss").toString()
        })
        assertEquals("moss", picked)
        assertEquals("autoproxy:c", ChatSpeaker.payload("c", "member", "kai").getString("key"))
    }

    @Test fun channelFrontSelectsAuthorshipAndReadingPoolsSeparatelyFromAutoproxy() {
        val account = "account"
        val channel = ChatChannel("c", "s", "text", "general", null)
        fun pref(value: Any) = JSONObject().put("exists", true).put("fields", JSONObject().put("value", value))
        val projection = JSONObject().put("rows", JSONObject().put("pref", JSONObject()
            .put("||autoproxy:c", pref(JSONObject().put("mode", "latch")))
            .put("$account||authorship_front:c", pref("head"))))
        val choices = ChatSpeaker.preferences(projection, account, listOf(channel))
        assertEquals(SpeakerDefault("latch", null, "head"), choices["c"])
        val rin = FrontPresence("member", "rin", "quiet", false)
        fun resolved(id: String, reading: List<FrontPresence>) = ResolvedFront(id, id, emptyList(), emptyList(), null,
            "independent", null, false, emptyList(), emptyList(), mapOf("reading" to reading))
        val named = NamedFronts("{\"fronts\":{}}", emptyList(), emptyMap(),
            mapOf(account to resolved(account, emptyList()), "head" to resolved("head", listOf(rin))), account)
        val members = listOf("rin", "kai").map { Member(it, it, null, null, "#fff", emptyList(), null, false) }
        val model = Model(members, emptyList(), emptyMap(), emptyList(), null, emptyList(),
            speakerDefaults = choices, namedFronts = named)
        assertEquals("head", ChatSpeaker.frontOf(model, "c"))
        assertEquals(account, ChatSpeaker.frontOf(model, "other"))
        val picked = ChatSpeaker.pick(model, "c") { context, system, body, front, _, _, _ ->
            assertEquals("latch", JSONObject(context).getString("mode"))
            assertEquals(named.systemJson, system)
            assertEquals(account, body)
            assertEquals("head", front)
            JSONArray().put("rin").toString()
        }
        assertEquals("rin", picked)
        val readers = ReadTracking.readersFor(model, "c", true, { _, _ -> error("legacy readers") }) { per, pool, own ->
            assertEquals(true, per)
            assertEquals("rin", JSONArray(pool).getJSONObject(0).getString("subject_id"))
            assertEquals(2, JSONArray(own).length())
            JSONArray().put("").put("rin").toString()
        }
        assertEquals(listOf("", "rin"), readers)
        val payload = ChatSpeaker.frontPayload("c", "head")
        assertEquals("authorship_front:c", payload.getString("key"))
        assertEquals("head", payload.getString("value"))
    }

    @Test fun pickResolvesCurrentLineageForLegacyAndConfiguredFrontsSplitsSwapsAndEndings() {
        val system = JSONObject()
            .put("layers", JSONObject().put("front", JSONObject().put("id", "front").put("name", "Front").put("level", 0).put("deleted", false)))
            .put("fronts", JSONObject().put(LineageFixture.ME, JSONObject()
                .put("id", LineageFixture.ME).put("name", "Body")
                .put("own", JSONArray().put(JSONObject()
                    .put("subject_type", "member").put("subject_id", LineageFixture.wren)
                    .put("layer_id", "front").put("is_primary", true)))))
        val named = NamedFronts(
            system.toString(),
            listOf(FrontLayer("front", "Front", 0, false)),
            mapOf(LineageFixture.ME to NamedFront(LineageFixture.ME, "Body", emptyList(), null, false, false, null, null, emptyMap())),
            mapOf(LineageFixture.ME to ResolvedFront(LineageFixture.ME, "Body", emptyList(), emptyList(), null, "ok", null, false,
                listOf(FrontPresence("member", LineageFixture.wren, "front", true)), emptyList(), emptyMap())),
            LineageFixture.ME,
        )
        val base = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kai, LineageFixture.kit), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
        ))
        fun withPref(setting: SpeakerDefault) = Model(
            base.members, base.groups, base.membership, base.current, base.since, base.switches,
            speakerDefaults = mapOf("c" to setting),
            namedFronts = named,
            lineage = base.lineage,
        )

        // Configured front's authorship pool has pre-remap wren -> must resolve to ember
        assertEquals(LineageFixture.ember, ChatSpeaker.pick(withPref(SpeakerDefault("front")), "c"))
        // Split sticky / members picks ONLY the first heir (`kai`), never `[kai, kit]`
        assertEquals(LineageFixture.kai, ChatSpeaker.pick(withPref(SpeakerDefault("member", memberId = LineageFixture.moss)), "c"))
        assertEquals(LineageFixture.kai, ChatSpeaker.pick(withPref(SpeakerDefault("members", members = listOf(LineageFixture.ash, LineageFixture.moss))), "c"))
        // Ended sticky member falls back to front (`ember`)
        assertEquals(LineageFixture.ember, ChatSpeaker.pick(withPref(SpeakerDefault("member", memberId = LineageFixture.ash)), "c"))

        // Legacy swap resolves once
        val swapBase = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.kit), listOf(LineageFixture.moss), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kit), "replaced"),
        ))
        val swapModel = Model(
            swapBase.members, swapBase.groups, swapBase.membership,
            listOf(Entry("member", LineageFixture.kit, "front", true)),
            swapBase.since, swapBase.switches,
            speakerDefaults = mapOf("c" to SpeakerDefault("front")),
            lineage = swapBase.lineage,
        )
        assertEquals(LineageFixture.moss, ChatSpeaker.pick(swapModel, "c"))

        // Missing channel front on configured account still picks members choices and sticky member (Fox M1)
        val missingFront = Model(
            base.members, base.groups, base.membership, base.current, base.since, base.switches,
            speakerDefaults = mapOf(
                "missing_members" to SpeakerDefault("members", frontId = "unknown_front", members = listOf(LineageFixture.moss)),
                "missing_sticky" to SpeakerDefault("member", memberId = LineageFixture.wren, frontId = "unknown_front"),
            ),
            namedFronts = named,
            lineage = base.lineage,
        )
        assertEquals(LineageFixture.kai, ChatSpeaker.pick(missingFront, "missing_members"))
        assertEquals(LineageFixture.ember, ChatSpeaker.pick(missingFront, "missing_sticky"))
    }

    @Test fun selectedSpeakerHonorsCurrentlyWritableSwappedPickAndSharedPath() {
        val swapModel = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.kit), listOf(LineageFixture.moss), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kit), "replaced"),
        ))
        val writable = setOf(LineageFixture.kit, LineageFixture.moss)
        // Tapping `kit` in an unrestricted room when `kit <-> moss` are swapped must keep `kit`
        assertEquals(LineageFixture.kit, ChatSpeaker.selectedSpeaker(
            LineageFixture.kit, writable, keptMine = null, defaultAuthorId = LineageFixture.moss,
            here = listOf(LineageFixture.moss), closedForUs = false, lineage = swapModel.lineage,
        ))
        // When the old member (`wren`) is no longer writable (`replaced -> ember`), stale pick resolves to heir
        val repModel = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
        ))
        assertEquals(LineageFixture.ember, ChatSpeaker.selectedSpeaker(
            LineageFixture.wren, setOf(LineageFixture.ember), keptMine = null, defaultAuthorId = LineageFixture.ember,
            here = listOf(LineageFixture.ember), closedForUs = false, lineage = repModel.lineage,
        ))
    }
}
