package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChatVisibilityTest {
    private fun msg(id: String, mode: String, ids: Set<String>) = ChatMessage(
        id, "open", listOf(LineageFixture.moss), "secret", 200L, null,
        mode, ids, LineageFixture.ME, null, emptyList(),
    )

    @Test fun memberVisibleSearchAndActionsResolveAudienceThroughLineage() {
        val base = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
            LineageFixture.Change(listOf(LineageFixture.kit), listOf(LineageFixture.moss), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kit), "replaced"),
        ))
        val endedMsg = msg("m_end", "members", setOf(LineageFixture.ash))
        val wrenMsg = msg("m_wren", "members", setOf(LineageFixture.wren))
        val kitMsg = msg("m_kit", "members", setOf(LineageFixture.kit))
        val home = ChatSpace("h", "internal", "Home")
        val openChannel = ChatChannel("open", "h", "text", "general", null)
        val frontEmber = listOf(Entry("member", LineageFixture.ember, "front", true))
        val frontOther = listOf(Entry("member", LineageFixture.kai, "front", true))
        val own = base.knownMemberIds

        // Ended audience: nobody sees it, not even Read as `ash`
        assertFalse(memberVisible(endedMsg, "internal", frontEmber, LineageFixture.ash, base.lineage, own))
        assertFalse(memberVisible(endedMsg, "internal", frontEmber, null, base.lineage, own))

        // Replaced: `ember` fronts or Read as `ember` sees `[wren]`; Read as `wren` does not
        assertTrue(memberVisible(wrenMsg, "internal", frontEmber, null, base.lineage, own))
        assertTrue(memberVisible(wrenMsg, "internal", frontOther, LineageFixture.ember, base.lineage, own))
        assertFalse(memberVisible(wrenMsg, "internal", frontOther, LineageFixture.wren, base.lineage, own))

        // Swapped (`kit <-> moss`): Read as `moss` sees `[kit]`, Read as `kit` does not
        assertTrue(memberVisible(kitMsg, "internal", frontOther, LineageFixture.moss, base.lineage, own))
        assertFalse(memberVisible(kitMsg, "internal", frontOther, LineageFixture.kit, base.lineage, own))

        // SearchVisibility & ChatOrganize.actionMessage share the same lineage-resolved rule
        val perms = ChannelPermissions.snapshot(JSONObject().put("rows", JSONObject()
            .put("space", JSONObject().put("h", JSONObject().put("exists", true)
                .put("fields", JSONObject().put("kind", "internal").put("owner_account_id", LineageFixture.ME))))))
        val m = Model(
            base.members, base.groups, base.membership, frontEmber, base.since, base.switches,
            spaces = listOf(home), channels = listOf(openChannel),
            chatMessages = mapOf("open" to listOf(endedMsg, wrenMsg)),
            channelPermissionState = perms,
            lineage = base.lineage,
        )
        val search = SearchVisibility(m, LineageFixture.ME)
        assertFalse(search.message(endedMsg))
        assertTrue(search.message(wrenMsg))
        assertNull(ChatOrganize.actionMessage(m, "m_end", LineageFixture.ash, LineageFixture.ME))
        assertNotNull(ChatOrganize.actionMessage(m, "m_wren", null, LineageFixture.ME))
    }

    @Test fun memberVisibleFastPathWithoutLineageMatchesDirectMembershipAndLayers() {
        val m = msg("m1", "members", setOf(LineageFixture.wren, "foreign"))
        val own = setOf(LineageFixture.wren, LineageFixture.ember)
        assertFalse(memberVisible(m, "internal", listOf(Entry("member", LineageFixture.wren, "present", false)), null, null, own))
        assertTrue(memberVisible(m, "internal", listOf(Entry("member", LineageFixture.wren, "cocon", false)), null, null, own))
        assertFalse(memberVisible(m, "internal", listOf(Entry("member", "foreign", "front", false)), null, null, own))
        assertFalse(memberVisible(m, "internal", emptyList(), "foreign", null, own))
        assertTrue(memberVisible(m, "internal", emptyList(), LineageFixture.wren, null, own))
        assertFalse(memberVisible(msg("empty", "members", emptySet()), "internal", listOf(Entry("member", LineageFixture.wren, "front", false)), null, null, own))
    }
}
