package garden.vayne.chorus.ui

import garden.vayne.chorus.data.Member
import org.junit.Assert.assertEquals
import org.junit.Test

class MemberSortTest {
    private fun member(id: String, name: String, displayName: String? = null, sortKey: String? = null) =
        Member(id = id, name = name, displayName = displayName, pronouns = null, color = "#42A397",
            sigils = emptyList(), description = null, archived = false, sortKey = sortKey)

    @Test
    fun sortKeyParsingFallsBackToCustom() {
        assertEquals(MemberSort.Custom, MemberSort.of(null))
        assertEquals(MemberSort.Custom, MemberSort.of("unknown"))
        assertEquals(MemberSort.Name, MemberSort.of("name"))
        assertEquals(MemberSort.Recent, MemberSort.of("recent"))
        assertEquals(MemberSort.Fronting, MemberSort.of("fronting"))
    }

    @Test
    fun sortsByNameIgnoringCaseAndUsingDisplayName() {
        val list = listOf(
            member("1", "zoe"),
            member("2", "alpha", displayName = "Beta"),
            member("3", "adam"),
        )
        assertEquals(listOf("3", "2", "1"), sortMembers(list, MemberSort.Name, emptySet(), emptyMap()).map { it.id })
    }

    @Test
    fun sortsRecentlyFrontedWithActiveFrontFirst() {
        val list = listOf(
            member("1", "Never"),
            member("2", "Older"),
            member("3", "Newer"),
            member("4", "Active"),
        )
        val last = mapOf("2" to 100L, "3" to 500L)
        assertEquals(
            listOf("4", "3", "2", "1"),
            sortMembers(list, MemberSort.Recent, setOf("4"), last).map { it.id }
        )
    }

    @Test
    fun sortsFrontingFirstPreservingSortKey() {
        val list = listOf(
            member("1", "Beta", sortKey = "b"),
            member("2", "Alpha", sortKey = "a"),
            member("3", "Gamma", sortKey = "c"),
            member("4", "Delta", sortKey = "d"),
        )
        assertEquals(
            listOf("3", "4", "2", "1"),
            sortMembers(list, MemberSort.Fronting, setOf("3", "4"), emptyMap()).map { it.id }
        )
    }
}
