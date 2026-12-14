package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class SubsystemsTest {
    private fun member(id: String, archived: Boolean = false) = Member(id, id.replaceFirstChar { it.uppercase() }, null, null,
        "#aaaaaa", emptyList(), null, archived)

    // garden (a member) is subsystem g: kai and wren are inside; wren is herself subsystem w with moss inside
    private fun model(current: List<Entry> = emptyList(), links: Map<String, String> = mapOf("garden" to "g", "wren" to "w")) =
        Model(listOf(member("garden"), member("kai"), member("wren"), member("moss"), member("old", archived = true), member("fox")),
            listOf(Group("g", "Garden", "subsystem", null, null), Group("w", "Wren", "subsystem", "g", null),
                Group("t", "Tag", "group", null, null), Group("s", "Stars", "subsystem", null, null),
                Group("s2", "Inner", "subsystem", "s", null)),
            mapOf("g" to setOf("kai", "wren", "old", "garden"), "w" to setOf("moss"), "t" to setOf("fox"),
                "s" to setOf("fox"), "s2" to setOf("kai")),
            current, null, emptyList(), accountPrefs = AccountPrefs(memberSubsystems = links))

    @Test fun partsAreTheLinkedGroupsActiveMembersButNeverThemselves() {
        val m = model()
        assertEquals(listOf("kai", "wren"), Subsystems.parts(m, "garden").map { it.id })
        assertEquals(listOf("moss"), Subsystems.parts(m, "wren").map { it.id })
        assertEquals(emptyList<String>(), Subsystems.parts(m, "fox").map { it.id })
        assertEquals(listOf("garden"), Subsystems.containers(m, "wren").map { it.id })
        assertEquals(listOf("garden"), Subsystems.holders(m, "g").map { it.id })
        assertEquals(emptyList<String>(), Subsystems.holders(m, "s").map { it.id })
        // a link to a plain group or a missing group isn't a subsystem
        assertNull(Subsystems.groupOf(model(links = mapOf("fox" to "t")), "fox"))
        assertNull(Subsystems.groupOf(model(links = mapOf("fox" to "gone")), "fox"))
        assertEquals(listOf("g" to listOf("garden"), "w" to listOf("wren"), "s" to emptyList(), "s2" to emptyList()),
            Subsystems.subsystemGroups(m).map { (g, holders) -> g.id to holders.map { it.id } })
    }

    // D-521: foxglove and santiago (a dual's halves) both contain subsystem group d, with ivy inside;
    // ash is a subsystem with juniper inside
    private fun shared(alsoInside: Set<String> = emptySet(), current: List<Entry> = emptyList(),
                       links: Map<String, String> = mapOf("san" to "d", "fox" to "d", "old" to "d", "ash" to "a")) = Model(
        listOf(Member("fox", "Foxglove", null, null, "#aaaaaa", emptyList(), null, false),
            Member("san", "San Tiago", null, null, "#aaaaaa", emptyList(), null, false),
            member("ivy"), member("ash"), member("juniper"), member("old", archived = true)),
        listOf(Group("d", "Shared", "subsystem", null, null), Group("a", "Ash", "subsystem", null, null),
            Group("p", "Plain", "group", null, null)),
        mapOf("d" to setOf("ivy") + alsoInside, "a" to setOf("juniper")),
        current, null, emptyList(),
        accountPrefs = AccountPrefs(memberSubsystems = links))

    @Test fun anyNumberOfMembersMayContainOneGroupD521() {
        val m = shared()
        assertEquals(listOf("fox", "san"), Subsystems.holders(m, "d").map { it.id })
        assertEquals(emptyList<String>(), Subsystems.holders(m, "p").map { it.id })
        assertEquals("Foxglove and San Tiago", Subsystems.nameList(Subsystems.holders(m, "d")))
        assertEquals("Foxglove", Subsystems.nameList(Subsystems.holders(m, "d").take(1)))
        assertEquals("", Subsystems.nameList(emptyList()))
        assertEquals("Ash, Ivy and Juniper", Subsystems.nameList(listOf(m.member("ash")!!, m.member("ivy")!!, m.member("juniper")!!)))
        // each container brings the parts; never the other container, never upward
        assertEquals(listOf("ivy"), Subsystems.parts(m, "fox").map { it.id })
        assertEquals(listOf("ivy"), Subsystems.parts(m, "san").map { it.id })
        assertEquals(listOf("fox", "san"), MemberOrdering.ordered(Subsystems.containers(m, "ivy")).map { it.id })
        assertEquals(listOf("san", "ivy"), Subsystems.including(m, listOf("san")))
        assertEquals(listOf("ivy"), Subsystems.including(m, listOf("ivy")))
        // "Existing" lists every subsystem group with who already is it
        assertEquals(listOf("d" to listOf("fox", "san"), "a" to listOf("ash")),
            Subsystems.subsystemGroups(m).map { (g, holders) -> g.id to holders.map { it.id } })
    }

    @Test fun aSharedGroupFrontingAsAUnitLeavesOutEveryHolderD521() {
        val m = shared(alsoInside = setOf("fox", "san"), current = listOf(Entry("group", "d", "front", true)))
        assertEquals(listOf("ivy"), Subsystems.expand(m, m.current).entries.drop(1).map { it.subjectId })
        // and the switcher offers it as a unit only while no live member contains it
        assertEquals(emptyList<String>(), garden.vayne.chorus.ui.switchSubjects(m, "", "acc", emptyList()).filter { it.type == "group" }.map { it.id })
        val unheld = shared(links = mapOf("ash" to "a", "old" to "d"))
        // an archived holder does not hold it
        assertEquals(listOf("d"), garden.vayne.chorus.ui.switchSubjects(unheld, "", "acc", emptyList()).filter { it.type == "group" }.map { it.id })
    }

    @Test fun aChatWithASubsystemIncludesEveryoneInsideButNotUpward() {
        val m = model()
        assertEquals(listOf("garden", "kai", "wren", "moss"), Subsystems.including(m, listOf("garden")))
        assertEquals(listOf("wren", "fox", "moss"), Subsystems.including(m, listOf("wren", "fox")))
        assertEquals(listOf("moss"), Subsystems.including(m, listOf("moss")))
        val home = ChatSpace("h", "internal", "Home")
        val dm = ChatChannel("c", "h", "member_dm", "Garden & Fox", null, memberIds = listOf("garden", "fox"))
        val inside = { ids: List<String> -> Subsystems.including(m, ids) }
        val front = { id: String -> listOf(Entry("member", id, "front", true)) }
        assertTrue(ChatOrganize.privateVisible(dm, home, front("moss"), null, true, inside = inside))
        assertTrue(ChatOrganize.privateVisible(dm, home, emptyList(), "kai", true, inside = inside))
        // a chat with someone inside doesn't reach the subsystem
        val mossDm = dm.copy(memberIds = listOf("moss", "fox"))
        assertFalse(ChatOrganize.privateVisible(mossDm, home, front("garden"), null, true, inside = inside))
    }

    @Test fun aMemberCannotEndUpInsideThemselves() {
        val m = model()
        assertTrue(Subsystems.wouldLoop(m, "garden", "garden"))
        // wren is inside garden, and moss inside wren: neither can hold garden
        assertTrue(Subsystems.wouldLoop(m, "wren", "garden"))
        assertTrue(Subsystems.wouldLoop(m, "moss", "garden"))
        assertFalse(Subsystems.wouldLoop(m, "garden", "fox"))
    }

    @Test fun linkingAGroupCannotPutAMemberInsideThemselves() {
        val m = model()
        // wren is in g and already holds moss
        assertTrue(Subsystems.linkLoops(m, "moss", "g"))
        // being in the group themselves is fine: nobody is their own part
        assertFalse(Subsystems.linkLoops(m, "moss", "w"))
        // garden is in g as well, and holds kai
        assertTrue(Subsystems.linkLoops(m, "kai", "g"))
        assertFalse(Subsystems.linkLoops(m, "fox", "g"))
    }

    @Test fun aFrontingSubsystemMemberBringsEveryoneInsideAtItsLayer() {
        val m = model(listOf(Entry("member", "garden", "front", true), Entry("member", "kai", "cocon", false)))
        val out = Subsystems.expand(m, m.current)
        // kai keeps their own place; wren comes in with garden and brings moss
        assertEquals(listOf(Entry("member", "garden", "front", true), Entry("member", "kai", "cocon", false),
            Entry("member", "wren", "front", false), Entry("member", "moss", "front", false)), out.entries)
        assertEquals(mapOf("wren" to Subsystems.Via("garden", "Garden"), "moss" to Subsystems.Via("wren", "Wren")), out.via)
    }

    @Test fun aSubsystemGroupFrontingAsAUnitBringsItsNestedMembers() {
        val m = model(listOf(Entry("group", "s", "front", true)))
        val out = Subsystems.expand(m, m.current)
        assertEquals(listOf("fox", "kai"), out.entries.drop(1).map { it.subjectId }.sorted())
        assertTrue(out.entries.drop(1).all { it.level == "front" && !it.isPrimary })
    }

    @Test fun nothingIsAddedWithoutAFrontingSubsystem() {
        val m = model(listOf(Entry("member", "fox", "front", true)))
        assertEquals(m.current, Subsystems.expand(m, m.current).entries)
    }

    @Test fun linksComeFromPrefsAndAPendingClearHidesTheStampedLink() {
        val p = JSONObject("""{"rows":{"pref":{
            "acct||member_subsystem:garden":{"exists":true,"fields":{"value":"g"}},
            "acct||member_subsystem:wren":{"exists":true,"fields":{"value":"w"}},
            "||member_subsystem:wren":{"exists":true,"fields":{"value":null}},
            "acct|phone|member_subsystem:fox":{"exists":true,"fields":{"value":"s"}}}}}""")
        assertEquals(mapOf("garden" to "g"), AccountPrefs.fromProjection(p, "acct").memberSubsystems)
        assertEquals("member_subsystem:kai", Subsystems.payload("kai", null).getString("key"))
        assertTrue(Subsystems.payload("kai", null).isNull("value"))
    }

    @Test fun theNewGroupNestsUnderTheOneSubsystemTheMemberIsIn() {
        val m = model()
        val wren = Subsystems.groupPayload(m, m.member("wren")!!)
        assertEquals("g", wren.getString("parent_id"))
        assertEquals("subsystem", wren.getString("kind"))
        assertFalse(wren.getBoolean("can_front"))
        // fox is in one subsystem besides a plain group; kai is in two subsystems, so no single parent
        assertEquals("s", Subsystems.groupPayload(m, m.member("fox")!!).getString("parent_id"))
        assertFalse(Subsystems.groupPayload(m, m.member("kai")!!).has("parent_id"))
    }

    @Test fun includingResolvesCurrentLineageForContainersAndParts() {
        val base = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kai), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.ash), emptyList(), "ended"),
        ))
        val m = Model(
            base.members,
            listOf(Group("g", "Wren", "subsystem", null, null, null, null), Group("g2", "Ash", "subsystem", null, null, null, null)),
            mapOf("g" to setOf(LineageFixture.moss), "g2" to setOf(LineageFixture.moss)),
            base.current, base.since, base.switches,
            accountPrefs = AccountPrefs(memberSubsystems = mapOf(LineageFixture.wren to "g", LineageFixture.ash to "g2")),
            lineage = base.lineage,
        )
        assertEquals(listOf(LineageFixture.ember, LineageFixture.kai), Subsystems.including(m, listOf(LineageFixture.wren)))
        assertEquals(listOf(LineageFixture.kai), Subsystems.including(m, listOf(LineageFixture.moss)))
        assertEquals(emptyList<String>(), Subsystems.including(m, listOf(LineageFixture.ash)))

        // Astra M2: archived ancestor inside subsystem keeps active heir; before effective / on reversal hides archived input
        val archivedMembers = base.members.map { if (it.id == LineageFixture.moss) it.copy(archived = true) else it }
        val archivedM = Model(
            archivedMembers, m.groups, m.membership, m.current, m.since, m.switches,
            accountPrefs = m.accountPrefs,
            lineage = m.lineage,
        )
        assertEquals(listOf(LineageFixture.ember, LineageFixture.kai), Subsystems.including(archivedM, listOf(LineageFixture.wren)))
        val beforeRemap = LineageFixture.model(LineageFixture.Remap(
            LineageFixture.Change(listOf(LineageFixture.wren), listOf(LineageFixture.ember), "replaced"),
            LineageFixture.Change(listOf(LineageFixture.moss), listOf(LineageFixture.kai), "replaced"),
            at = 999L,
        ), now = 100L)
        val reversedArchived = Model(
            archivedMembers, m.groups, m.membership, m.current, m.since, m.switches,
            accountPrefs = m.accountPrefs,
            lineage = beforeRemap.lineage,
        )
        assertEquals(listOf(LineageFixture.wren), Subsystems.including(reversedArchived, listOf(LineageFixture.wren)))
    }
}
