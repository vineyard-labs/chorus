package garden.vayne.chorus.widget

import garden.vayne.chorus.data.Entry
import garden.vayne.chorus.data.FrontLayer
import garden.vayne.chorus.data.FrontPresence
import garden.vayne.chorus.data.Group
import garden.vayne.chorus.data.Member
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.NamedFront
import garden.vayne.chorus.data.NamedFronts
import garden.vayne.chorus.data.ResolvedFront
import garden.vayne.chorus.data.SwitchRow
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class WidgetTilesTest {
    private fun m(id: String, archived: Boolean = false) = Member(id, id.uppercase(), null, null, "#C0694E", emptyList(), null, archived)
    private fun sw(n: Long, id: String, retracted: Boolean = false) =
        SwitchRow("s$n", "switch", n, listOf(Entry("member", id, "front", true)), emptyList(), null, retracted)

    private val model = Model(
        members = listOf(m("ash"), m("kai"), m("june"), m("rin"), m("old", archived = true)),
        groups = listOf(Group("stars", "Stars", "subsystem", null, null), Group("inner", "Inner", "subsystem", "stars", null), Group("friends", "Friends", "group", null, null)),
        membership = mapOf("stars" to setOf("kai", "june"), "inner" to setOf("june"),
            "friends" to setOf("ash", "rin")),
        current = emptyList(),
        since = null,
        switches = listOf(sw(1, "rin"), sw(2, "kai"), sw(3, "old"), sw(4, "ash", retracted = true)),
    )

    private fun names(t: List<WidgetTile>) = t.map {
        when (it) {
            is WidgetTile.Subject -> it.id
            is WidgetTile.Folder -> "[${it.id}]"
        }
    }

    @Test
    fun rootShowsRecentsThenTopLevelSubsystemsThenEveryoneElse() {
        // newest first; retracted and archived switches don't count; plain groups aren't folders
        assertEquals(listOf("kai", "rin", "[stars]", "ash", "june"), names(widgetTiles(model, null)))
    }

    @Test
    fun manualPinsComeFirstWithoutDuplicatingRecentsOrArchivedMembers() {
        assertEquals(listOf("june", "rin", "kai", "[stars]", "ash"),
            names(widgetTiles(model, null, pinned = listOf("june", "old", "rin", "june"))))
    }

    @Test
    fun shortcutsUseOnlyTheFirstFourLivePinnedMembers() {
        assertEquals(listOf("june", "rin", "kai", "ash"),
            PinnedShortcuts.members(model, listOf("june", "old", "rin", "kai", "ash", "june"), "acct").map { it.id })
    }

    @Test
    fun foreignMemberCannotBecomeAWidgetTileOrShortcut() {
        val mixed = Model(listOf(m("mine").copy(createdByAccountId = "acct"),
            m("guest").copy(createdByAccountId = "other")), emptyList(), emptyMap(), emptyList(), null, emptyList())
        assertEquals(listOf("mine"), names(widgetTiles(mixed, null, pinned = listOf("guest", "mine"), accountId = "acct")))
        assertEquals(listOf("mine"), PinnedShortcuts.members(mixed, listOf("guest", "mine"), "acct").map { it.id })
    }

    @Test
    fun folderShowsWholeSubsystemThenSubfoldersThenMembersByRecency() {
        assertEquals(listOf("stars", "[inner]", "kai", "june"), names(widgetTiles(model, "stars")))
    }

    @Test
    fun eachWidgetScopeStaysInsideItsOwnGroupOrSubsystem() {
        assertEquals(listOf("rin", "ash"), names(widgetTiles(model, null,
            pinned = listOf("kai", "rin"), scope = WidgetScope("group", "friends"))))
        assertEquals(listOf("stars", "[inner]", "kai", "june"), names(widgetTiles(model, null,
            scope = WidgetScope("subsystem", "stars"))))
        assertEquals("stars", widgetFolder(model, WidgetScope("subsystem", "stars"), "friends"))
        assertEquals(listOf("inner", "june"), names(widgetTiles(model, "inner",
            scope = WidgetScope("subsystem", "stars"))))
        assertEquals(emptyList<WidgetTile>(), widgetTiles(model, null, scope = WidgetScope("group", "gone")))
    }

    @Test
    fun aMissingFolderFallsBackToRoot() {
        assertEquals(names(widgetTiles(model, null)), names(widgetTiles(model, "gone")))
    }

    @Test
    fun personAccountHasNoQuickSwitchTiles() {
        val person = Model(listOf(m("self").copy(isSelf = true)), emptyList(), emptyMap(), emptyList(), null, emptyList())
        assertEquals(emptyList<WidgetTile>(), widgetTiles(person, null))
    }

    @Test
    fun scopedTilePreparationStaysWithinTheWidgetTapBudget() {
        val members = (0 until 1_000).map { m("member-$it") }
        val large = Model(members, listOf(Group("friends", "Friends", "group", null, null)),
            mapOf("friends" to members.take(500).map { it.id }.toSet()), emptyList(), null, emptyList())
        val scope = WidgetScope("group", "friends")
        widgetTiles(large, null, scope = scope) // warm the JVM before measuring the pure filter
        val start = System.nanoTime()
        val tiles = widgetTiles(large, null, scope = scope)
        val elapsedMs = (System.nanoTime() - start) / 1_000_000
        assertEquals(500, tiles.size)
        assertTrue("scoped tiles took ${elapsedMs}ms (150ms widget redraw budget)", elapsedMs < 150)
    }

    @Test
    fun memberTileCarriesAvatarBlobHash() {
        val hash = "a".repeat(64)
        val withAvatar = Model(
            members = listOf(m("ash").copy(avatarBlob = hash)),
            groups = emptyList(),
            membership = emptyMap(),
            current = emptyList(),
            since = null,
            switches = emptyList(),
        )
        val tile = widgetTiles(withAvatar, null).single() as WidgetTile.Subject
        assertEquals(hash, tile.avatarBlob)
    }

    @Test
    fun namedFrontSelectionAndPresenceDistinguishLayers() {
        val bodyId = "00000000-0000-0000-0000-000000000001"
        val deskId = "00000000-0000-0000-0000-000000000002"
        val goneId = "00000000-0000-0000-0000-000000000003"
        val layers = listOf(
            FrontLayer("core", "Driving", 0, false),
            FrontLayer("co", "Co-pilot", 1, false),
        )
        val bodyOwn = listOf(
            FrontPresence("member", "ash", "core", true),
            FrontPresence("member", "kai", "co", false),
        )
        val deskOwn = listOf(
            FrontPresence("member", "rin", "core", true),
            FrontPresence("member", "june", "co", false),
        )
        val fronts = mapOf(
            bodyId to NamedFront(bodyId, "Body", bodyOwn, null, false, false, null, null, emptyMap()),
            deskId to NamedFront(deskId, "Desk", deskOwn, null, false, false, null, null, emptyMap()),
            goneId to NamedFront(goneId, "Old", emptyList(), null, false, true, null, null, emptyMap()),
        )
        val resolved = mapOf(
            bodyId to ResolvedFront(bodyId, "Body", bodyOwn, bodyOwn, null, "ok", null, false, bodyOwn, bodyOwn, emptyMap()),
            deskId to ResolvedFront(deskId, "Desk", deskOwn, deskOwn, null, "ok", null, false, deskOwn, deskOwn, emptyMap()),
            goneId to ResolvedFront(goneId, "Old", emptyList(), emptyList(), null, "unavailable", null, true, emptyList(), emptyList(), emptyMap()),
        )
        val named = NamedFronts("{}", layers, fronts, resolved, bodyId)
        val namedModel = Model(
            members = model.members,
            groups = model.groups,
            membership = model.membership,
            current = bodyOwn.map { it.displayEntry() },
            since = null,
            switches = model.switches,
            namedFronts = named,
        )

        // Default and deleted fronts fall back to Body.
        assertEquals(bodyId, widgetFrontId(namedModel, bodyId, null))
        assertEquals(bodyId, widgetFrontId(namedModel, bodyId, goneId))
        assertEquals("Body", widgetFrontName(namedModel, bodyId, null))
        assertEquals(deskId, widgetFrontId(namedModel, bodyId, deskId))
        assertEquals("Desk", widgetFrontName(namedModel, bodyId, deskId))

        val deskEntries = widgetFrontEntries(namedModel, bodyId, deskId)
        val presence = frontPresenceBySubject(namedModel, deskEntries)
        assertEquals(FrontTilePresence(FrontPresenceKind.FRONT, "Driving"), presence["member" to "rin"])
        assertEquals(FrontTilePresence(FrontPresenceKind.OTHER, "Co-pilot"), presence["member" to "june"])
        assertNull(presence["member" to "ash"])
    }

    @Test
    fun legacyPresenceSeparatesFrontFromCocon() {
        val legacy = Model(
            members = model.members,
            groups = model.groups,
            membership = model.membership,
            current = listOf(
                Entry("member", "ash", "front", true),
                Entry("member", "kai", "cocon", false),
            ),
            since = null,
            switches = model.switches,
        )
        assertNull(widgetFrontId(legacy, "acct", "anything"))
        val presence = frontPresenceBySubject(legacy, widgetFrontEntries(legacy, "acct", null))
        assertEquals(FrontTilePresence(FrontPresenceKind.FRONT, "Fronting"), presence["member" to "ash"])
        assertEquals(FrontTilePresence(FrontPresenceKind.OTHER, "Co-conscious"), presence["member" to "kai"])
        assertNull(presence["member" to "rin"])
    }
}
