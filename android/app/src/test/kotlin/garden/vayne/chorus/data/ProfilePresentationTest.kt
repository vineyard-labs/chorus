package garden.vayne.chorus.data

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Test

class ProfilePresentationTest {
    @Test fun birthdaysReadAsDatesWithOrWithoutAYear() {
        val uk = java.util.Locale.UK
        val us = java.util.Locale.US
        assertEquals("5 August 1995", ProfilePresentation.birthday("1995-08-05", uk))
        assertEquals("5 August", ProfilePresentation.birthday("--08-05", uk))
        assertEquals("August 5", ProfilePresentation.birthday("--08-05", us))
        assertEquals("sometime in spring", ProfilePresentation.birthday("sometime in spring", uk))
    }

    private fun member(id: String) = Member(id, id, null, null, "#aaaaaa", emptyList(), null, false)
    private fun post(id: String, kind: String, authors: List<String>, repostOf: String? = null) =
        JournalPost(id, kind, authors, null, "", 0L, null, "private", null, null, emptyList(), repostOf = repostOf)

    @Test fun frontStatusNamesTheInnermostLayerAndWhenThisStretchBegan() {
        val model = Model(listOf(member("fox"), member("kai")), emptyList(), emptyMap(),
            listOf(Entry("member", "fox", "present", false), Entry("member", "fox", "front", true),
                Entry("member", "kai", "cocon", false)), 100L, emptyList(),
            frontIntervals = listOf(
                FrontInterval("old", "member", "fox", "front", true, 10L, 50L),
                FrontInterval("now", "member", "fox", "front", true, 400L, null)))
        assertEquals(ProfilePresentation.FrontStatus("Fronting", 400L), ProfilePresentation.frontStatus(model, "fox"))
        // no open interval of their own: the front's own start stands in
        assertEquals(ProfilePresentation.FrontStatus("Co-conscious", 100L), ProfilePresentation.frontStatus(model, "kai"))
        assertNull(ProfilePresentation.frontStatus(model, "nobody"))
    }

    @Test fun aMemberInsideAFrontingSubsystemIsNotShownAsFronting() {
        val model = Model(listOf(member("garden"), member("kai")), listOf(Group("g", "Garden", "subsystem", null, null)),
            mapOf("g" to setOf("kai")), listOf(Entry("member", "garden", "front", true)), 100L, emptyList(),
            frontIntervals = listOf(FrontInterval("now", "member", "garden", "front", true, 400L, null)),
            accountPrefs = AccountPrefs(memberSubsystems = mapOf("garden" to "g")))
        // D-102: only chat alignment counts a subsystem's members as fronting with it
        assertNull(ProfilePresentation.frontStatus(model, "kai"))
        assertEquals(setOf("garden", "kai"), ChatPresentation.aligned(model, listOf("garden")))
        assertEquals(ProfilePresentation.FrontStatus("Fronting", 400L), ProfilePresentation.frontStatus(model, "garden"))
    }

    @Test fun durationReadsLikeAClock() {
        assertEquals("just now", ProfilePresentation.duration(30_000))
        assertEquals("45m", ProfilePresentation.duration(45 * 60_000L))
        assertEquals("2h 04m", ProfilePresentation.duration((2 * 60 + 4) * 60_000L))
        assertEquals("3d 2h", ProfilePresentation.duration(((3 * 24 + 2) * 60 + 59) * 60_000L))
        assertEquals("just now", ProfilePresentation.duration(-5_000))
    }

    @Test fun audienceLineSaysWhoCanOpenTheProfile() {
        assertEquals("Only our system sees this profile", ProfilePresentation.audienceLine("private", false))
        assertEquals("Only you see this profile", ProfilePresentation.audienceLine("private", true))
        assertEquals("Followers see this profile", ProfilePresentation.audienceLine("followers", false))
        assertEquals("Everyone on the server sees this profile", ProfilePresentation.audienceLine("server", false))
    }

    @Test fun countsSeparatePostsFromEntriesAndSkipReposts() {
        val model = Model(listOf(member("fox")), emptyList(), emptyMap(), emptyList(), null, emptyList(),
            posts = listOf(post("a", "note", listOf("fox")), post("b", "note", listOf("fox", "kai")),
                post("c", "entry", listOf("fox")), post("d", "note", listOf("fox"), repostOf = "x"),
                post("e", "note", listOf("kai"))),
            relationships = listOf(MemberRelationship("r", "fox", "member", "kai", null, "t", null),
                MemberRelationship("s", "kai", "member", "fox", null, "t", null)))
        assertEquals(ProfilePresentation.Counts(2, 1, 1), ProfilePresentation.counts(model, "fox"))
    }

    @Test fun subsystemProfileListsDirectMembersPostsAndRepliesOneLevelDownOnly() {
        fun note(id: String, authors: List<String>, at: Long, replyTo: String? = null, kind: String = "note", repostOf: String? = null) =
            JournalPost(id, kind, authors, null, "", at, null, "private", replyTo, null, emptyList(), repostOf = repostOf)
        val model = Model(
            members = listOf(member("garden"), member("kai"), member("wren"), member("moss"),
                Member("old", "Old", null, null, "#aaaaaa", emptyList(), null, archived = true)),
            groups = listOf(
                Group("g", "Garden", "subsystem", null, null),
                Group("w", "Wren", "subsystem", "g", null),
            ),
            membership = mapOf("g" to setOf("kai", "wren", "old"), "w" to setOf("moss")),
            current = emptyList(), since = null, switches = emptyList(),
            posts = listOf(
                note("p1", listOf("garden"), 10L),
                note("p2", listOf("kai"), 30L),
                note("p3", listOf("wren"), 20L),
                note("p4", listOf("garden", "kai"), 25L),
                note("p5", listOf("moss"), 40L),
                note("p6", listOf("old"), 45L),
                note("p7", listOf("kai"), 50L, repostOf = "p1"),
                note("e1", listOf("kai"), 55L, kind = "entry"),
                note("r1", listOf("garden"), 15L, replyTo = "p1"),
                note("r2", listOf("kai"), 35L, replyTo = "p1"),
                note("r3", listOf("wren"), 22L, replyTo = "p1"),
                note("r4", listOf("moss"), 60L, replyTo = "p1"),
                note("r5", listOf("kai"), 65L, replyTo = "p1", repostOf = "r1"),
            ),
            accountPrefs = AccountPrefs(memberSubsystems = mapOf("garden" to "g", "wren" to "w")),
        )
        assertEquals(setOf("garden", "kai", "wren"), ProfilePresentation.postAuthorIds(model, "garden"))
        assertEquals(setOf("wren", "moss"), ProfilePresentation.postAuthorIds(model, "wren"))
        assertEquals(setOf("kai"), ProfilePresentation.postAuthorIds(model, "kai"))
        // Posts tab: newest first, direct members + nested subsystem itself, no grandchildren/archived/reposts/entries
        assertEquals(listOf("p2", "p4", "p3", "p1"), ProfilePresentation.profilePosts(model, "garden", replies = false).map { it.id })
        // Replies tab: newest first, direct members + nested subsystem itself, no grandchildren/reposts
        assertEquals(listOf("r2", "r3", "r1"), ProfilePresentation.profilePosts(model, "garden", replies = true).map { it.id })
        // Nested subsystem's own profile includes moss (its direct member)
        assertEquals(listOf("p5", "p3"), ProfilePresentation.profilePosts(model, "wren", replies = false).map { it.id })
        assertEquals(listOf("r4", "r3"), ProfilePresentation.profilePosts(model, "wren", replies = true).map { it.id })
        // the header's post count is what the Posts tab lists (it opens that tab); entries stay own-only
        assertEquals(ProfilePresentation.Counts(4, 0, 0), ProfilePresentation.counts(model, "garden"))
        assertEquals(ProfilePresentation.Counts(2, 0, 0), ProfilePresentation.counts(model, "wren"))
        assertEquals(ProfilePresentation.Counts(2, 1, 0), ProfilePresentation.counts(model, "kai"))
    }
}
