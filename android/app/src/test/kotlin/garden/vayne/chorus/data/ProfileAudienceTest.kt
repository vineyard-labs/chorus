package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.json.JSONTokener
import org.junit.Assert.*
import org.junit.Test

class ProfileAudienceTest {
    private val fixture = JSONObject(java.io.File(System.getProperty("chorus.fixtures"), "ui_profile_audience.json").readText())

    @Test fun matchesTheSharedFixtureLikeWeb() {
        val b = fixture.getJSONObject("buckets")
        val names = b.keys().asSequence().associateWith { b.getString(it) }
        val cases = fixture.getJSONArray("cases")
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val profile = c.opt("profile").takeIf { it != JSONObject.NULL }
            val parts = c.opt("parts").takeIf { it != JSONObject.NULL }
            val a = ProfileAudience.effective(profile, parts, c.getString("key"), c.has("default"), c.opt("default").takeIf { it != JSONObject.NULL })
            assertTrue(c.getString("name"), a.same(ProfileAudience.of(c.getJSONObject("audience"))))
            assertEquals(c.getString("name"), c.getString("label"), a.label(names))
            assertEquals(c.getString("name"), c.getString("label") == "Only us", a.isPrivate(names.keys))
        }
    }

    @Test fun aNewPostsDefaultAudienceFailsClosedLikeWeb() {
        val live = fixture.getJSONObject("buckets").keys().asSequence().toSet()
        val cases = fixture.getJSONArray("post_default")
        for (i in 0 until cases.length()) {
            val c = cases.getJSONObject(i)
            val a = ProfileAudience.of(c.opt("value")).live(live)
            assertEquals(c.getString("name"), c.getJSONObject("audience").toString(), a.toJson().toString())
        }
    }

    @Test fun aDraftFollowsTheDefaultOnlyUntilItHoldsSomething() {
        val friends = Audience("followers")
        val empty = JournalDraft("id")
        assertEquals("followers", empty.following(friends).audience)
        assertFalse(empty.following(friends).occupied)
        assertSame(empty, empty.following(Audience.PRIVATE))
        // words being written never widen because the default changed
        val writing = empty.copy(body = "words")
        assertEquals("private", writing.following(friends).audience)
        // a chosen audience stays, and counts as something to keep
        val chosen = empty.copy(audience = "server", audienceChosen = true)
        assertEquals("server", chosen.following(friends).audience)
        assertTrue(chosen.occupied)
    }

    @Test fun aDraftFromBeforeTheDefaultKeepsItsChoice() {
        val old = JSONObject(JournalDraft("0e0f6f0e-6f3c-4b6e-9c55-3a1e5f8c2d11", audience = "followers").encode()).apply { remove("audienceChosen") }
        assertTrue(JournalDraft.decode(old.toString()) { "new" }.audienceChosen)
        assertFalse(JournalDraft.decode(JournalDraft("0e0f6f0e-6f3c-4b6e-9c55-3a1e5f8c2d11").encode().let { JSONObject(it).apply { remove("audienceChosen") }.toString() }) { "new" }.audienceChosen)
    }

    @Test fun editsOnePartWithoutTouchingOthers() {
        val parts = JSONObject("""{"pronouns":{"mode":"private"},"banner":{"mode":"followers"}}""")
        val set = ProfileAudience.with(parts, "birthday", Audience("server"))
        assertEquals(setOf("pronouns", "banner", "birthday"), set.keys().asSequence().toSet())
        assertEquals("server", set.getJSONObject("birthday").getString("mode"))
        assertEquals(setOf("banner"), ProfileAudience.with(parts, "pronouns", null).keys().asSequence().toSet())
        assertEquals(0, ProfileAudience.with(JSONArray("[1]"), "pronouns", null).length())
        assertEquals("private", ProfileAudience.with(JSONObject("""{"x":{"mode":"everyone"}}"""), "y", null).getJSONObject("x").getString("mode"))
        assertEquals("""{"mode":"buckets","bucket_ids":["a"]}""", Audience("buckets", listOf("a")).toJson().toString())
    }

    @Test fun readsStoredTextStrictly() {
        assertNull(ProfileAudience.parse(null))
        assertNull(ProfileAudience.parse("not json"))
        assertEquals("followers", ProfileAudience.of(ProfileAudience.parse("""{"mode":"followers"}""")).mode)
        assertEquals("private", ProfileAudience.of(JSONTokener("\"followers\"").nextValue()).mode)
        assertNull(ProfileAudience.own(JSONObject(), "pronouns"))
    }

    @Test fun replyStartingAudienceMatchesSharedTableWithWeb() {
        val live = setOf("close", "family")
        data class Case(val name: String, val own: Boolean, val parent: Any?, val expected: Audience)
        val cases = listOf(
            Case("own private -> private", true, JSONObject("""{"mode":"private"}"""), Audience("private")),
            Case("own friends -> friends", true, JSONObject("""{"mode":"friends"}"""), Audience("friends")),
            Case("own followers -> followers", true, JSONObject("""{"mode":"followers"}"""), Audience("followers")),
            Case("own following -> following", true, JSONObject("""{"mode":"following"}"""), Audience("following")),
            Case("own server -> server", true, JSONObject("""{"mode":"server"}"""), Audience("server")),
            Case("own live buckets kept", true, JSONObject("""{"mode":"buckets","bucket_ids":["close","family"]}"""), Audience("buckets", listOf("close", "family"))),
            Case("own buckets drop deleted ids", true, JSONObject("""{"mode":"buckets","bucket_ids":["close","deleted"]}"""), Audience("buckets", listOf("close"))),
            Case("own buckets all deleted -> private", true, JSONObject("""{"mode":"buckets","bucket_ids":["deleted"]}"""), Audience("private")),
            Case("own empty buckets -> private", true, JSONObject("""{"mode":"buckets","bucket_ids":[]}"""), Audience("private")),
            Case("own null -> private", true, null, Audience("private")),
            Case("own unknown mode -> private", true, JSONObject("""{"mode":"public"}"""), Audience("private")),
            Case("own malformed -> private", true, "server", Audience("private")),
            Case("other private -> private", false, JSONObject("""{"mode":"private"}"""), Audience("private")),
            Case("other friends -> friends", false, JSONObject("""{"mode":"friends"}"""), Audience("friends")),
            Case("other followers -> followers", false, JSONObject("""{"mode":"followers"}"""), Audience("followers")),
            Case("other following -> following", false, JSONObject("""{"mode":"following"}"""), Audience("following")),
            Case("other server -> server", false, JSONObject("""{"mode":"server"}"""), Audience("server")),
            Case("other buckets -> friends", false, JSONObject("""{"mode":"buckets","bucket_ids":["their-bucket"]}"""), Audience("friends")),
            Case("other empty buckets -> friends", false, JSONObject("""{"mode":"buckets","bucket_ids":[]}"""), Audience("friends")),
            Case("other null -> server", false, null, Audience("server")),
            Case("other unknown mode -> server", false, JSONObject("""{"mode":"public"}"""), Audience("server")),
            Case("other missing mode -> server", false, JSONObject("{}"), Audience("server")),
            Case("other malformed string -> server", false, "followers", Audience("server")),
            Case("other malformed array -> server", false, JSONArray("[]"), Audience("server")),
        )
        for (c in cases) {
            assertEquals(c.name, c.expected, ProfileAudience.replyAudience(c.own, c.parent, live))
        }
    }

    @Test fun replyVisibilityWarningUsesKnownFollowsAndBuckets() {
        val live = setOf("close", "family")
        val assignments = mapOf("close" to setOf("friend-acct"), "family" to setOf("other-acct"))
        fun warn(
            audience: Audience, targetAccountId: String? = "friend-acct", targetHandle: String? = "stars",
            followsKnown: Boolean = true, weFollowTarget: Boolean = true, targetFollowsUs: Boolean = true,
        ) = ProfileAudience.replyVisibilityWarning(
            audience, ownAccountId = "me", targetAccountId = targetAccountId, targetHandle = targetHandle,
            followsKnown = followsKnown, weFollowTarget = weFollowTarget, targetFollowsUs = targetFollowsUs,
            bucketAssignments = assignments, liveBuckets = live,
        )
        assertNull(warn(Audience("private"), targetAccountId = "me"))
        assertNull(warn(Audience("private"), targetAccountId = null))
        assertNull(warn(Audience("server"), weFollowTarget = false, targetFollowsUs = false))
        assertEquals("@stars won't see this reply", warn(Audience("private"), targetHandle = "@stars", followsKnown = false))
        assertNull(warn(Audience("friends")))
        assertEquals("@stars won't see this reply", warn(Audience("friends"), targetFollowsUs = false))
        assertEquals("@stars won't see this reply", warn(Audience("friends"), weFollowTarget = false))
        assertNull(warn(Audience("friends"), followsKnown = false, weFollowTarget = false, targetFollowsUs = false))
        assertNull(warn(Audience("followers"), weFollowTarget = false))
        assertEquals("@stars won't see this reply", warn(Audience("followers"), targetFollowsUs = false))
        assertNull(warn(Audience("following"), targetFollowsUs = false))
        assertEquals("@stars won't see this reply", warn(Audience("following"), weFollowTarget = false))
        assertNull(warn(Audience("buckets", listOf("close"))))
        assertEquals("@stars won't see this reply", warn(Audience("buckets", listOf("family")), followsKnown = false))
        assertEquals("@stars won't see this reply", warn(Audience("buckets", listOf("deleted")), followsKnown = false))
        assertEquals("@stars won't see this reply", warn(Audience("buckets", listOf("close")), targetFollowsUs = false))
    }

    @Test fun replyWarningNamesTheAccountFromTheKnownFollowsOnly() {
        fun follow(handle: String?, status: String = "active") =
            FollowInfo("f", SpaceAccount("friend-acct", handle, null), status)
        fun warn(audience: Audience, follows: FollowList?) = ProfileAudience.replyVisibilityWarning(
            audience, ownAccountId = "me", targetAccountId = "friend-acct", follows = follows,
            bucketAssignments = emptyMap(), liveBuckets = emptySet())
        val following = FollowList(listOf(follow("starfield")), emptyList())
        assertEquals("@starfield won't see this reply", warn(Audience("friends"), following))
        assertNull(warn(Audience("following"), following))
        // not in the follows: an author card's handle is a member's (D-126), so the line names nobody
        assertEquals("They won't see this reply", warn(Audience("private"), null))
        assertNull(warn(Audience("friends"), null))
        assertEquals("They won't see this reply", warn(Audience("friends"), FollowList(emptyList(), emptyList())))
        assertEquals("@starfield won't see this reply",
            warn(Audience("followers"), FollowList(listOf(follow("starfield")), listOf(follow("starfield", "requested")))))
    }

    /** The composer's line refreshes when follows arrive after it opened. */
    @Test fun knownFollowsAreObservablePerAccount() {
        val list = FollowList(emptyList(), emptyList())
        PeopleApi.remember("acct-a", list)
        assertEquals(list, PeopleApi.cachedFollows("acct-a"))
        assertNull(PeopleApi.cachedFollows("acct-b"))
        assertEquals("acct-a" to list, PeopleApi.knownFollows.value)
    }
}
