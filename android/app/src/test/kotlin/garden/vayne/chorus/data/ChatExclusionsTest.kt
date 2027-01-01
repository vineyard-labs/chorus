package garden.vayne.chorus.data

import java.io.File
import java.time.Instant
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** R2c chat exclusions (IDENTITY §5.7, D-189, D-264): helpers, projection parsing, real core. */
class ChatExclusionsTest {
    private val ACCOUNT = "acct"
    private val NOW = Instant.parse("2026-12-12T12:00:00Z").toEpochMilli()

    private fun fields(vararg pairs: Pair<String, Any?>): JSONObject {
        val out = JSONObject()
        for ((key, value) in pairs) out.put(key, value ?: JSONObject.NULL)
        return out
    }

    private fun row(value: JSONObject): JSONObject = JSONObject().put("exists", true).put("fields", value)

    private fun array(vararg values: String): JSONArray = JSONArray(values.toList())

    private fun strings(value: JSONArray?): List<String> =
        if (value == null) emptyList() else (0 until value.length()).map { value.getString(it) }

    private fun prefRow(value: Any?): JSONObject {
        val stored: Any = when (value) {
            null -> JSONObject.NULL
            is List<*> -> JSONArray(value as Collection<*>)
            else -> value
        }
        return row(fields("value" to stored))
    }

    private fun memberRow(name: String, createdBy: String? = ACCOUNT, archived: Boolean = false, deleted: Boolean = false): JSONObject =
        row(fields(
            "name" to name, "display_name" to name, "created_by_account_id" to createdBy,
            "archived_at" to if (archived) 5 else null, "deleted_at" to if (deleted) 5 else null,
        ))

    private fun projection(
        prefs: Map<String, Any?> = mapOf("quiet" to listOf("b")),
        fronts: List<String> = listOf("a"),
        withInseparable: Boolean = false,
    ): JSONObject {
        val rows = JSONObject()
        rows.put("system", JSONObject().put(ACCOUNT, row(fields("name" to "Sys", "timezone" to "UTC"))))
        val members = JSONObject()
        members.put("a", memberRow("Ash"))
        members.put("b", memberRow("Kai"))
        members.put("c", memberRow("Lune"))
        members.put("arch", memberRow("Arch", archived = true))
        members.put("gone", memberRow("OldName", deleted = true))
        members.put("foreign", memberRow("Foreign", createdBy = "other"))
        rows.put("member", members)
        val spaces = JSONObject()
        spaces.put("home", row(fields("kind" to "internal", "name" to "Home", "created_by_account_id" to ACCOUNT, "deleted_at" to null)))
        spaces.put("direct", row(fields("kind" to "dm", "name" to "Direct", "created_by_account_id" to ACCOUNT, "deleted_at" to null)))
        spaces.put("club", row(fields("kind" to "shared", "name" to "Club", "created_by_account_id" to ACCOUNT, "deleted_at" to null)))
        rows.put("space", spaces)
        val channels = JSONObject()
        fun channel(id: String, space: String, kind: String, name: String, parent: String? = null, listed: Any? = null) {
            channels.put(id, row(fields(
                "space_id" to space, "kind" to kind, "name" to name, "parent_message_id" to parent,
                "member_ids" to listed, "archived_at" to null, "deleted_at" to null,
            )))
        }
        channel("general", "home", "text", "general")
        channel("quiet", "home", "text", "quiet")
        channel("shared", "club", "text", "shared")
        channel("dmchat", "direct", "text", "Direct chat")
        channel("root", "home", "text", "root")
        channel("thread", "home", "thread", "thread", parent = "mroot")
        channel("child", "home", "thread", "child", parent = "mthread")
        channel("bad", "home", "text", "bad", listed = "not-an-array")
        rows.put("channel", channels)
        val messages = JSONObject()
        fun message(id: String, channel: String, text: String, at: Long) {
            messages.put(id, row(fields(
                "channel_id" to channel, "text" to text, "occurred_at" to at,
                "authors" to array("a"), "account_id" to ACCOUNT,
            )))
        }
        message("mroot", "root", "root message", 1)
        message("mthread", "thread", "thread message", 2)
        message("mchild", "child", "child message", 3)
        message("mgeneral", "general", "general message", 1)
        message("mquiet", "quiet", "quiet message", 1)
        message("mshared", "shared", "shared message", 1)
        message("mdm", "dmchat", "dm message", 1)
        message("mbad", "bad", "bad message", 1)
        rows.put("message", messages)
        val prefRows = JSONObject()
        for ((channelId, value) in prefs) prefRows.put("$ACCOUNT||${ChatExclusions.KEY}$channelId", prefRow(value))
        rows.put("pref", prefRows)
        if (withInseparable) {
            rows.put("relationship_type", JSONObject().put("pair", row(fields(
                "name" to "Equivalent", "is_symmetric" to true, "directional" to false, "inseparable" to true,
            ))))
            rows.put("relationship", JSONObject().put("r1", row(fields(
                "from_member_id" to "a", "to_kind" to "member", "to_id" to "c", "type_id" to "pair",
            ))))
        }
        val snapshot = JSONObject()
            .put("rows", rows)
            .put("sets", JSONObject().put("group_membership", JSONObject()))
        val current = JSONArray()
        for (id in fronts) current.put(JSONObject().put("subject_type", "member").put("subject_id", id)
            .put("level", "front").put("is_primary", false))
        snapshot.put("fronts", JSONObject().put(ACCOUNT, JSONObject().put("current", current)))
        return snapshot
    }

    @Test fun layerOnlyAccessControlsSearchAndPrivateChats() {
        for (configured in listOf(false, true)) for (layer in listOf("present", "cocon")) {
            val p = projection(emptyMap())
            val rows = p.getJSONObject("rows")
            rows.getJSONObject("pref").put("$ACCOUNT||identity.fronting_layers", prefRow(array(layer)))
            rows.getJSONObject("channel").getJSONObject("general").getJSONObject("fields").put("member_ids", array("a"))
            p.getJSONObject("fronts").getJSONObject(ACCOUNT).getJSONArray("current").getJSONObject(0).put("level", "present")
            if (configured) {
                val system = devicePresence(p, ACCOUNT)
                val body = system.getJSONObject("fronts").getJSONObject(ACCOUNT)
                body.put("authorship_layers", array("present"))
                val resolved = fields("name" to "Body", "state" to "own", "effective" to body.getJSONArray("own"))
                val front = fields("system" to system, "resolved" to fields(ACCOUNT to resolved))
                p.put("front_systems", fields(ACCOUNT to front))
            }
            val model = Model.parse(p, ACCOUNT)
            val visible = layer == "present"
            assertEquals(visible, SearchVisibility(model, ACCOUNT).message(message(model, "mgeneral")))
            assertEquals(visible, ChatOrganize.shown(model)("general"))
            if (configured) assertEquals(listOf("a"), ChatSpeaker.speakers(model, "general", setOf("a")))
            assertEquals(if (visible) setOf("a") else emptySet<String>(), MemberDirectory.frontingIds(model))
            assertEquals(visible, memberVisible(message(model, "mgeneral").copy(visibilityMode = "members",
                visibleMemberIds = setOf("a")), "internal", model.current, null, model = model))
        }
    }

    private fun editPayload(messageId: String, vararg segments: List<String>): JSONObject {
        val out = JSONArray()
        var offset = 0
        for (authors in segments) {
            out.put(JSONObject().put("offset", offset).put("length", 1).put("authors", JSONArray(authors)))
            offset += 2
        }
        val text = "x".repeat(maxOf(1, segments.size * 2 - 1))
        return JSONObject().put("message_id", messageId).put("text", text)
            .put("entities", JSONArray()).put("segments", out)
    }

    private fun message(model: Model, id: String): ChatMessage =
        model.chatMessages.values.asSequence().flatten().first { it.id == id }

    private fun sourceFiles(): Map<String, String> {
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile)
            .resolve("kotlin/garden/vayne/chorus")
        return src.walkTopDown().filter { it.extension == "kt" }.associate {
            it.relativeTo(src).invariantSeparatorsPath to it.readText()
        }
    }

    /** The chat pane's source, whole: a scan of it must not lose code that moved to a file beside Chat.kt. */
    private fun chatPane(): String = sourceFiles().let { files ->
        listOf("Chat", "ChatMessageCard", "ChatAttachments", "ChatLabels").joinToString("\n") { files.getValue("ui/$it.kt") }
    }

    @Test fun copyIsExactAndStatedCapsIncludeIdent4() {
        assertEquals("Advanced", ChatExclusions.ADVANCED)
        assertEquals("Exclude members", ChatExclusions.HEADING)
        assertEquals("Hides this chat from your lists while any excluded member is here.", ChatExclusions.exclusionCopy("internal"))
        val dmShared = "Excluded members can't speak here. While any of them is here, this chat is hidden and won't notify you. Other people in this chat never see this list."
        assertEquals(dmShared, ChatExclusions.exclusionCopy("dm"))
        assertEquals(dmShared, ChatExclusions.exclusionCopy("shared"))
        assertEquals(dmShared, ChatExclusions.exclusionCopy("other"))
        assertEquals(dmShared, ChatExclusions.exclusionCopy(null))
        assertEquals(listOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), CapabilityAck.STATED_CAPS)
    }

    @Test fun prefParserMatchesWebPendingPrecedenceAndMalformedValues() {
        val pref = JSONObject()
        fun put(key: String, value: Any?, exists: Boolean = true) {
            pref.put(key, JSONObject().put("exists", exists).put("fields", fields("value" to value)))
        }
        put("$ACCOUNT||${ChatExclusions.KEY}a", array("x"))
        put("||${ChatExclusions.KEY}a", array("y"))
        put("$ACCOUNT||${ChatExclusions.KEY}b", array("x"))
        put("||${ChatExclusions.KEY}b", JSONObject.NULL)
        put("other||${ChatExclusions.KEY}c", array("x"))
        put("$ACCOUNT|phone|${ChatExclusions.KEY}d", array("x"))
        put("$ACCOUNT||${ChatExclusions.KEY}e", array("x"), exists = false)
        put("$ACCOUNT||${ChatExclusions.KEY}", array("x"))
        put("$ACCOUNT||${ChatExclusions.KEY}f", "not-array")
        put("$ACCOUNT||${ChatExclusions.KEY}g", JSONArray().put("x").put(42))
        put("$ACCOUNT||${ChatExclusions.KEY}h", array("", "x", "x", "y"))
        put("$ACCOUNT||${ChatExclusions.KEY}i", JSONArray())
        val prefs = AccountPrefs.fromProjection(JSONObject().put("rows", JSONObject().put("pref", pref)), ACCOUNT)
        assertEquals(listOf("y"), prefs.chatExclusions["a"])
        assertTrue(prefs.chatExclusions.containsKey("b"))
        assertNull(prefs.chatExclusions["b"])
        assertFalse(prefs.chatExclusions.containsKey("c"))
        assertFalse(prefs.chatExclusions.containsKey("d"))
        assertFalse(prefs.chatExclusions.containsKey("e"))
        assertFalse(prefs.chatExclusions.containsKey(""))
        assertNull(prefs.chatExclusions["f"])
        assertNull(prefs.chatExclusions["g"])
        assertEquals(listOf("x", "y"), prefs.chatExclusions["h"])
        assertEquals(emptyList<String>(), prefs.chatExclusions["i"])
        assertEquals(listOf("y"), ChatExclusions.exclusionSelection(prefs, "a"))
        assertTrue(ChatExclusions.exclusionSelection(prefs, "b").isEmpty())
        assertTrue(ChatExclusions.exclusionSelection(prefs, "missing").isEmpty())
    }

    @Test fun payloadNullsAnEmptySelectionAndDedupes() {
        val payload = ChatExclusions.exclusionPayload("quiet", listOf("b", "", "b", "c"))
        assertEquals("", payload.getString("device"))
        assertEquals("${ChatExclusions.KEY}quiet", payload.getString("key"))
        assertEquals(listOf("b", "c"), strings(payload.getJSONArray("value")))
        val reset = ChatExclusions.exclusionPayload("quiet", emptyList())
        assertTrue(reset.has("value"))
        assertTrue(reset.isNull("value"))
        assertNull(ChatExclusions.exclusionValue(listOf("")))
        assertNull(ChatExclusions.exclusionValue(emptyList()))
        assertEquals(listOf("a"), ChatExclusions.exclusionValue(listOf("", "a", "a")))
    }

    @Test fun choicesKeepArchivedAndDeletedIdsRemovableWithoutNames() {
        val selected = listOf("a", "arch", "gone", "foreign", "missing")
        val model = Model.parse(projection(prefs = mapOf("quiet" to selected)), ACCOUNT, now = NOW)
        val choices = ChatExclusions.exclusionChoices(model, "quiet")
        assertEquals(setOf("a", "b", "c"), choices.take(3).map { it.id }.toSet())
        assertEquals(listOf("arch", "gone", "foreign", "missing"), choices.drop(3).map { it.id })
        val byId = choices.associateBy { it.id }
        assertEquals("Ash", byId.getValue("a").name)
        assertTrue(byId.getValue("a").selected)
        assertFalse(byId.getValue("b").selected)
        assertEquals("Arch", byId.getValue("arch").name)
        assertTrue(byId.getValue("arch").archived)
        assertFalse(byId.getValue("arch").deleted)
        for (id in listOf("gone", "foreign", "missing")) {
            val choice = byId.getValue(id)
            assertEquals("Removed member", choice.name)
            assertFalse(choice.archived)
            assertTrue(choice.deleted)
            assertTrue(choice.selected)
        }
        assertFalse(choices.any { it.name == "OldName" })
        val nameOf = ChatExclusions.exclusionNameOf(model)
        assertEquals("Ash", nameOf("a"))
        assertEquals("Arch", nameOf("arch"))
        assertEquals("Removed member", nameOf("gone"))
        assertEquals("Removed member", nameOf("foreign"))
        assertEquals("Removed member", nameOf("missing"))
    }

    @Test fun inheritedNotesResolveParentChainAndKeepDeletedNamesHidden() {
        val model = Model.parse(projection(prefs = mapOf("root" to listOf("a"), "thread" to listOf("c", "gone", "foreign"))), ACCOUNT, now = NOW)
        val inherited = ChatExclusions.inheritedExclusions(model, "child")
        assertEquals("thread", inherited?.parentName)
        assertEquals(listOf("Ash", "Lune", "Removed member"), inherited?.names)
        val nameOf = ChatExclusions.exclusionNameOf(model)
        assertEquals(listOf("Also inherits exclusions from #thread: Ash, Lune and Removed member."),
            ChatExclusions.exclusionNotes(emptyList(), nameOf, inherited = inherited))
        assertNull(ChatExclusions.inheritedExclusions(model, "root"))
    }

    @Test fun inseparableNotesComeFromRealCoreCountedAnswer() {
        val model = Model.parse(projection(prefs = mapOf("quiet" to listOf("a")), withInseparable = true), ACCOUNT, now = NOW)
        assertNotNull(model.identityProjection)
        assertEquals(1, model.relationshipTypes.size)
        assertEquals(1, model.relationships.size)
        val inseparable = ChatExclusions.deviceInseparable(model, ACCOUNT, NOW)
        assertTrue(inseparable["a"].orEmpty().contains("c"))
        assertTrue(inseparable["c"].orEmpty().contains("a"))
        val nameOf = ChatExclusions.exclusionNameOf(model)
        assertEquals(listOf("Also excludes Lune (excluded together with Ash)."),
            ChatExclusions.exclusionNotes(listOf("a"), nameOf, inseparable))
        assertTrue(ChatExclusions.exclusionNotes(listOf("a", "c"), nameOf, inseparable).isEmpty())
    }

    @Test fun inseparableNoteShowsBeforeTheFirstSavedExclusion() {
        val p = projection(prefs = emptyMap(), withInseparable = true)
        val clean = Model.parse(p, ACCOUNT, now = NOW)
        assertNotNull(clean.identityProjection)
        val model = clean.forExclusionEditor(p, ACCOUNT)
        assertTrue(model.accountPrefs.chatExclusions.isEmpty())
        assertNotNull(model.identityProjection)
        val inseparable = ChatExclusions.deviceInseparable(model, ACCOUNT, NOW)
        assertTrue(inseparable["a"].orEmpty().contains("c"))
        assertTrue(inseparable["c"].orEmpty().contains("a"))
        val nameOf = ChatExclusions.exclusionNameOf(model)
        assertEquals(listOf("Also excludes Lune (excluded together with Ash)."),
            ChatExclusions.exclusionNotes(listOf("a"), nameOf, inseparable))
    }

    @Test fun guardsHideSoftAndHardChatsThroughRealCore() {
        val prefs = mapOf("quiet" to listOf("b"), "shared" to listOf("b"), "dmchat" to listOf("b"))
        val away = Model.parse(projection(prefs = prefs, fronts = listOf("a")), ACCOUNT, now = NOW)
        val shownAway = ChatOrganize.shown(away)
        assertTrue(shownAway("quiet"))
        assertTrue(shownAway("shared"))
        assertTrue(shownAway("dmchat"))
        assertTrue(shownAway("general"))
        val guardAway = deviceChatGuard(away, ACCOUNT, now = NOW)
        val quietAway = away.channels.first { it.id == "quiet" }
        assertTrue(guardAway.visible(quietAway))
        assertTrue(guardAway.maySpeak(quietAway, "a"))
        assertFalse(guardAway.maySpeak(quietAway, "b"))
        assertTrue(ChatManage.canSendNow(away, "quiet", ACCOUNT, listOf("a"), now = NOW).ok)
        assertFalse(ChatManage.canSendNow(away, "quiet", ACCOUNT, listOf("b"), now = NOW).ok)
        assertTrue(guardAway.visible(away.channels.first { it.id == "shared" }))
        assertTrue(guardAway.maySpeak(away.channels.first { it.id == "shared" }, "a"))
        assertFalse(guardAway.maySpeak(away.channels.first { it.id == "shared" }, "b"))
        assertTrue(guardAway.maySpeak(away.channels.first { it.id == "dmchat" }, "a"))
        assertFalse(guardAway.maySpeak(away.channels.first { it.id == "dmchat" }, "b"))
        assertTrue(ChatManage.canSendNow(away, "shared", ACCOUNT, listOf("a"), now = NOW).ok)
        assertFalse(ChatManage.canSendNow(away, "shared", ACCOUNT, listOf("b"), now = NOW).ok)
        assertTrue(ChatManage.canSendNow(away, "dmchat", ACCOUNT, listOf("a"), now = NOW).ok)
        assertFalse(ChatManage.canSendNow(away, "dmchat", ACCOUNT, listOf("b"), now = NOW).ok)

        val here = Model.parse(projection(prefs = prefs, fronts = listOf("b")), ACCOUNT, now = NOW)
        val shownHere = ChatOrganize.shown(here)
        assertFalse(shownHere("quiet"))
        assertFalse(shownHere("shared"))
        assertFalse(shownHere("dmchat"))
        assertFalse(ChatOrganize.shown(here, viewingAs = "a")("quiet"))
        assertTrue(shownHere("general"))
        val guardHere = deviceChatGuard(here, ACCOUNT, now = NOW)
        val quietHere = here.channels.first { it.id == "quiet" }
        assertFalse(guardHere.visible(quietHere))
        assertFalse(guardHere.maySpeak(quietHere, "a"))
        assertFalse(ChatManage.canSendNow(here, "quiet", ACCOUNT, listOf("a"), now = NOW).ok)
        assertFalse(ChatManage.canSendNow(here, "shared", ACCOUNT, listOf("a"), now = NOW).ok)
        assertFalse(ChatManage.canSendNow(here, "dmchat", ACCOUNT, listOf("a"), now = NOW).ok)
    }

    @Test fun threadsInheritAffectedAncestorsAndOwnExclusionIsIndependent() {
        val inheritedPrefs = mapOf("root" to listOf("b"), "thread" to listOf("c"))
        val bHere = Model.parse(projection(prefs = inheritedPrefs, fronts = listOf("b")), ACCOUNT, now = NOW)
        val shownB = ChatOrganize.shown(bHere)
        assertFalse(shownB("root"))
        assertFalse(shownB("thread"))
        assertFalse(shownB("child"))
        val cHere = Model.parse(projection(prefs = inheritedPrefs, fronts = listOf("c")), ACCOUNT, now = NOW)
        val shownC = ChatOrganize.shown(cHere)
        assertTrue(shownC("root"))
        assertFalse(shownC("thread"))
        assertFalse(shownC("child"))
        val own = Model.parse(projection(prefs = mapOf("child" to listOf("c")), fronts = listOf("c")), ACCOUNT, now = NOW)
        val shownOwn = ChatOrganize.shown(own)
        assertTrue(shownOwn("root"))
        assertTrue(shownOwn("thread"))
        assertFalse(shownOwn("child"))
        assertFalse(ChatManage.canSendNow(own, "child", ACCOUNT, listOf("a"), now = NOW).ok)
    }

    @Test fun invalidMissingAndForeignMembersFailClosedEvenOnFastPaths() {
        val model = Model.parse(projection(), ACCOUNT, now = NOW)
        val bad = model.channels.first { it.id == "bad" }
        val quiet = model.channels.first { it.id == "quiet" }
        val guard = deviceChatGuard(model, ACCOUNT, now = NOW)
        assertFalse(guard.visible(null))
        assertFalse(guard.maySpeak(null, "a"))
        assertFalse(guard.visible(bad))
        assertFalse(guard.maySpeak(bad, "a"))
        assertFalse(guard.maySpeak(quiet, null))
        assertFalse(guard.maySpeak(quiet, ""))
        assertFalse(guard.maySpeak(quiet, "ghost"))
        assertFalse(guard.maySpeak(quiet, "foreign"))
        assertFalse(guard.maySpeak(quiet, "gone"))
        assertFalse(guard.visible(ChatChannel("ghost", "home", "text", "ghost", null)))
        assertFalse(guard.maySpeak(ChatChannel("ghost", "home", "text", "ghost", null), "a"))

        val clean = Model.parse(projection(prefs = emptyMap(), fronts = listOf("b")), ACCOUNT, now = NOW)
        assertNull(clean.identityProjection)
        val never = deviceChatGuard(clean, ACCOUNT, resolver = { _, _ -> error("core was asked") })
        val cleanQuiet = clean.channels.first { it.id == "quiet" }
        val cleanBad = clean.channels.first { it.id == "bad" }
        assertFalse(never.visible(cleanBad))
        assertFalse(never.maySpeak(cleanBad, "a"))
        assertTrue(never.visible(cleanQuiet))
        assertTrue(never.maySpeak(cleanQuiet, "b"))
        assertFalse(never.maySpeak(cleanQuiet, "ghost"))
        assertFalse(never.maySpeak(cleanQuiet, "foreign"))
        assertFalse(never.maySpeak(cleanQuiet, "gone"))
        assertTrue(ChatOrganize.shown(clean)("quiet"))
        assertTrue(ChatManage.canSendNow(clean, "quiet", ACCOUNT, listOf("b"), now = NOW).ok)
        assertFalse(ChatExclusions.canSpeakNow(clean, "quiet", ACCOUNT, listOf("ghost"), now = NOW))
        assertFalse(ChatExclusions.canSpeakNow(clean, "quiet", ACCOUNT, listOf("foreign"), now = NOW))
        assertFalse(ChatExclusions.canSpeakNow(clean, "bad", ACCOUNT, listOf("a"), now = NOW))
        assertTrue(ChatExclusions.canSpeakNow(clean, "quiet", ACCOUNT, listOf("b"), now = NOW))

        val cleared = Model.parse(projection(prefs = mapOf("quiet" to null, "shared" to emptyList<String>()), fronts = listOf("b")), ACCOUNT, now = NOW)
        assertNull(cleared.identityProjection)
        assertNull(cleared.accountPrefs.chatExclusions["quiet"])
        assertEquals(emptyList<String>(), cleared.accountPrefs.chatExclusions["shared"])
        val clearedGuard = deviceChatGuard(cleared, ACCOUNT, resolver = { _, _ -> error("core was asked") })
        assertTrue(clearedGuard.visible(cleared.channels.first { it.id == "quiet" }))
        assertTrue(clearedGuard.visible(cleared.channels.first { it.id == "shared" }))
        assertTrue(ChatOrganize.shown(cleared)("quiet"))
        assertTrue(ChatOrganize.shown(cleared)("shared"))
    }

    @Test fun searchVisibilityHidesExcludedHitAndThreadUsesAncestors() {
        val p = projection(prefs = mapOf("quiet" to listOf("b"), "thread" to listOf("b")), fronts = listOf("b"))
        val messages = p.getJSONObject("rows").getJSONObject("message")
        messages.remove("mthread")
        messages.put("mthread", row(fields("channel_id" to "thread", "text" to "thread message", "occurred_at" to 2,
            "authors" to array("a"), "account_id" to ACCOUNT)))
        p.getJSONObject("rows").getJSONObject("channel").getJSONObject("thread").getJSONObject("fields")
            .put("parent_message_id", "mremote")
        val model = Model.parse(p, ACCOUNT, now = NOW)
        val ancestors = mapOf("mremote" to ChatMessage("mremote", "root", listOf("a"), "root message", 1, null,
            "all", emptySet(), ACCOUNT, null, emptyList()))
        val view = SearchVisibility(model, ACCOUNT, ancestors = ancestors)
        assertFalse(view.document(model.searchMessages.first { it.id == "mquiet" }))
        assertTrue(view.document(model.searchMessages.first { it.id == "mgeneral" }))
        // Root is unaffected and its ancestor is supplied; the thread's own exclusion still denies it.
        assertTrue(view.document(model.searchMessages.first { it.id == "mroot" }))
        assertFalse(view.document(model.searchMessages.first { it.id == "mthread" }))

        val onlyQuiet = projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b"))
        onlyQuiet.getJSONObject("rows").getJSONObject("message").remove("mthread")
        onlyQuiet.getJSONObject("rows").getJSONObject("message").put("mthread", row(fields(
            "channel_id" to "thread", "text" to "thread message", "occurred_at" to 2,
            "authors" to array("a"), "account_id" to ACCOUNT)))
        onlyQuiet.getJSONObject("rows").getJSONObject("channel").getJSONObject("thread").getJSONObject("fields")
            .put("parent_message_id", "mremote")
        val unaffected = Model.parse(onlyQuiet, ACCOUNT, now = NOW)
        val view2 = SearchVisibility(unaffected, ACCOUNT, ancestors = ancestors)
        assertTrue(view2.document(unaffected.searchMessages.first { it.id == "mthread" }))
        assertFalse(view2.document(unaffected.searchMessages.first { it.id == "mquiet" }))

        val rootPref = projection(prefs = mapOf("root" to listOf("b")), fronts = listOf("b"))
        rootPref.getJSONObject("rows").getJSONObject("message").remove("mthread")
        rootPref.getJSONObject("rows").getJSONObject("message").put("mthread", row(fields(
            "channel_id" to "thread", "text" to "thread message", "occurred_at" to 2,
            "authors" to array("a"), "account_id" to ACCOUNT)))
        rootPref.getJSONObject("rows").getJSONObject("channel").getJSONObject("thread").getJSONObject("fields")
            .put("parent_message_id", "mremote")
        val rootHidden = Model.parse(rootPref, ACCOUNT, now = NOW)
        val view3 = SearchVisibility(rootHidden, ACCOUNT, ancestors = ancestors)
        assertFalse(view3.document(rootHidden.searchMessages.first { it.id == "mroot" }))
        assertFalse(view3.document(rootHidden.searchMessages.first { it.id == "mthread" }))
    }

    private fun actingProjection(until: Long, blocked: Boolean = false): JSONObject {
        val p = projection(if (blocked) mapOf("quiet" to listOf("c")) else emptyMap(), listOf("a", "b"), true)
        val rows = p.getJSONObject("rows")
        rows.getJSONObject("channel").getJSONObject("quiet").getJSONObject("fields")
            .put("kind", "member_dm").put("space_id", "direct").put("member_ids", array("a"))
        rows.getJSONObject("relationship").getJSONObject("r1").getJSONObject("fields")
            .put("until_at", until).put("inseparable", false).put("see", "both").put("act", "off")
            .put("side", "both").put("posts", "both").put("shown", "both").put("listed", "both")
            .put("see_messages", "both").put("present", fields("reading" to "both", "mentions" to "both"))
        return p
    }

    @Test fun clearedExclusionsKeepMemberMarks() {
        val p = projection(mapOf("quiet" to null))
        assertEquals(listOf("", "a"), ReadTracking.readersFor(Model.parse(p, ACCOUNT), "quiet", true))
    }

    @Test fun relationTablesMatchWebEvenWhenEmpty() {
        val p = projection(emptyMap())
        val rows = p.getJSONObject("rows")
        rows.put("relationship", JSONObject().put("x", row(fields())))
        assertFalse(Model.parse(p, ACCOUNT).acting)
        rows.put("relationship", JSONObject()).put("relationship_type", JSONObject())
        assertTrue(Model.parse(p, ACCOUNT).acting)
    }

    @Test fun threadExclusionChangesTheInheritedSpeakerList() {
        val p = actingProjection(System.currentTimeMillis() + 60000)
        val rows = p.getJSONObject("rows")
        rows.getJSONObject("message").getJSONObject("mroot").getJSONObject("fields").put("channel_id", "quiet")
        rows.getJSONObject("channel").getJSONObject("thread").getJSONObject("fields").put("space_id", "direct")
        rows.getJSONObject("pref").put("$ACCOUNT||${ChatExclusions.KEY}thread", prefRow(listOf("a")))
        val model = Model.parse(p, ACCOUNT)
        val thread = model.channels.first { it.id == "thread" }
        assertFalse("a" in ChatManage.inheritedSides(thread, model, model.knownMemberIds)!!.mine)
        val before = model.identityCache.size
        val asB = ChatManage.inheritedSides(thread, model, model.knownMemberIds, viewingAs = "b")!!
        assertFalse("a" in asB.mine)
        assertEquals(before + 1, model.identityCache.size)
        assertEquals(deviceIdentity(model, ACCOUNT, reader = "b")!!.privateSpeakers(thread.id), asB.mine)
        assertEquals(before + 1, model.identityCache.size)
    }

    @Test fun listedLabelsAndCaptionsMatchWeb() {
        val model = Model.parse(actingProjection(System.currentTimeMillis() + 60000), ACCOUNT)
        assertTrue("Equivalent: Lune" in model.listedBeside("a"))
        val files = sourceFiles()
        assertTrue(files.getValue("ui/MemberProfile.kt").contains("listedBeside("))
        assertTrue(chatPane().contains("Currently "))
        assertTrue(files.getValue("ui/ChatStage.kt").contains("remember(model, chatRefresh)"))
    }

    @Test fun messageRebuildBudget500() {
        if (System.getenv("PERF") != "1") return
        val p = actingProjection(System.currentTimeMillis() + 600000)
        repeat(497) { p.getJSONObject("rows").getJSONObject("member").put("speaker$it", memberRow("Speaker $it")) }
        var previous = Model.parse(p, ACCOUNT)
        val initial = previous.identityProjection
        fun rebuild(i: Int) {
            Model.applyDelta(p, fields("rows" to fields("message" to fields("new" to row(fields(
                "channel_id" to "quiet", "text" to "hello $i", "authors" to array("a"), "occurred_at" to NOW))))))
            previous = Model.parse(p, ACCOUNT, previous = previous, duals = previous.duals, lineage = previous.lineage)
            assertTrue(initial === previous.identityProjection)
            ChatOrganize.shown(previous)("quiet")
            ChatSpeaker.pick(previous, "quiet")
        }
        repeat(10, ::rebuild)
        val warm = List(30) { i -> kotlin.system.measureNanoTime { rebuild(i) } / 1e6 }.sorted()
        val cold = List(30) { kotlin.system.measureNanoTime { Model.parse(p, ACCOUNT) } / 1e6 }.sorted()
        println("500-member JVM warm rebuild + readers p95=${warm[28]} ms, fresh parse p95=${cold[28]} ms")
        // The desktop JVM runs roughly twice as fast as the phone. Reserve that margin
        // against the 50 ms send budget for this model rebuild and its readers.
        assertTrue("warm p95 ${warm[28]} ms", warm[28] <= 25)
        assertTrue(cold[28] <= 150)
    }

    @Test fun expiryAndResumeRenderDifferentReaders() = runBlocking {
        val model = Model.parse(actingProjection(NOW + 100), ACCOUNT, now = NOW)
        val channel = model.channels.first { it.id == "quiet" }
        var now = NOW
        var calls = 0
        val resolve: IdentityResolveFn = { cfg, moment ->
            calls++
            defaultIdentityResolver(cfg, moment)
        }
        val rendered = kotlinx.coroutines.channels.Channel<Boolean>(kotlinx.coroutines.channels.Channel.UNLIMITED)
        val observer = launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) {
            DeviceChatRefresh.refreshRendered({ model }) { current ->
                val guard = deviceChatGuard(current, ACCOUNT, now = now, resolver = resolve)
                rendered.trySend("c" in guard.readers(channel, listOf("a", "c"))).getOrThrow()
            }
        }
        val watcher = launch { DeviceChatRefresh.watch(model, { now }) { now += it } }
        try {
            kotlinx.coroutines.withTimeout(5000) {
                assertTrue(rendered.receive())
                assertFalse(rendered.receive())
                // The expired relation stays expired. At the same instant only invalidation
                // can force another resolver call for the still-valid second answer.
                val before = calls
                DeviceChatRefresh.resume()
                assertFalse(rendered.receive())
                assertEquals(before + 1, calls)
            }
        } finally {
            watcher.cancel()
            observer.cancel()
        }
    }

    @Test fun identityEditsReplaceTablesWithoutChangingThePreviousView() {
        val p = actingProjection(System.currentTimeMillis() + 60000)
        val old = Model.parse(p, ACCOUNT)
        Model.applyDelta(p, fields("rows" to fields("relationship" to fields("r1" to JSONObject.NULL))))
        val updated = Model.parse(p, ACCOUNT, previous = old)
        assertFalse(old.answers === updated.answers)
        assertTrue("c" in ProfilePresentation.postAuthorIds(old, "a"))
        assertFalse("c" in ProfilePresentation.postAuthorIds(updated, "a"))
    }

    @Test fun messageOnlyRebuildSharesSnapshot() {
        val p = actingProjection(NOW + 100)
        val model = Model.parse(p, ACCOUNT)
        Model.applyDelta(p, fields("rows" to fields("message" to fields("mquiet" to JSONObject.NULL))))
        val updated = Model.parse(p, ACCOUNT, previous = model)
        assertTrue(updated.identityProjection === model.identityProjection)
        Model.applyDelta(p, fields("rows" to fields("message" to fields("mroot" to JSONObject.NULL))))
        assertFalse(Model.parse(p, ACCOUNT, previous = updated).answers === updated.answers)
    }

    @Test fun android_acting_effects_and_expiry_refresh() {
        val until = System.currentTimeMillis() + 60000
        val model = Model.parse(actingProjection(until), ACCOUNT)
        val quiet = model.channels.first { it.id == "quiet" }
        val id = deviceIdentity(model, ACCOUNT)!!
        assertTrue("c" in ProfilePresentation.postAuthorIds(model, "a"))
        assertTrue("c" in ChatPresentation.aligned(model, listOf("a")))
        assertTrue("c" in model.audience(setOf("a")))
        assertTrue(model.pool(ACCOUNT, "mentions").any { it.optString("member") == "c" })
        assertTrue(model.shownCurrent.any { it.subjectId == "c" })
        assertEquals(until, DeviceChatRefresh.earliestExpiry(model, until - 1))
        assertFalse("c" in id.query(fields("member" to "a"), until).ids("profilePosts"))
        assertTrue("c" in id.query(fields("member" to "a"), until - 1).ids("profilePosts"))
        assertFalse("c" in deviceChatGuard(model, ACCOUNT, now = until).readers(quiet, listOf("a","c")))
        DeviceChatRefresh.resume()
        assertTrue("c" in ProfilePresentation.postAuthorIds(model, "a"))
    }

    @Test fun strictSearchAndRecordedMessageViewers() {
        val p = actingProjection(System.currentTimeMillis() + 60000)
        val rows = p.getJSONObject("rows")
        rows.getJSONObject("pref").put("$ACCOUNT||chat.hide_private", prefRow(false))
        rows.getJSONObject("channel").getJSONObject("general").getJSONObject("fields")
            .put("kind", "member_dm").put("member_ids", array("arch"))
        val model = Model.parse(p, ACCOUNT)
        assertTrue(ChatOrganize.shown(model)("general"))
        assertFalse(SearchVisibility(model, ACCOUNT).message(message(model, "mgeneral")))
        assertTrue(model.listedBeside("a").isNotEmpty())
        assertTrue(model.messageReasons(setOf("c"), null).isNotEmpty())
        assertTrue(model.messageReasons(setOf("a"), null).isEmpty())
    }

    @Test fun coConsciousDefaultUsesCountedAuthorship() {
        val p = projection(emptyMap())
        p.getJSONObject("fronts").getJSONObject(ACCOUNT).getJSONArray("current")
            .getJSONObject(0).put("level", "cocon")
        assertEquals("a", ChatSpeaker.pick(Model.parse(p, ACCOUNT), "quiet"))
    }

    @Test fun readMarksRequireVisibilityButNotSpeech() {
        for (blocked in listOf(false, true)) {
            val model = Model.parse(actingProjection(System.currentTimeMillis() + 60000, blocked), ACCOUNT)
            val quiet = model.channels.first { it.id == "quiet" }
            assertFalse(deviceChatGuard(model, ACCOUNT).maySpeak(quiet, "c"))
            assertEquals(if (blocked) listOf("", "a") else listOf("", "a", "c"),
                ReadTracking.readersFor(model, "quiet", true))
        }
    }

    @Test fun batchListAndComposerAcrossMessageDelta() {
        val p = actingProjection(NOW + 100)
        val model = Model.parse(p, ACCOUNT, now = NOW)
        var calls = 0
        val resolver: IdentityResolveFn = { cfg, moment -> calls++; defaultIdentityResolver(cfg, moment) }
        fun run(m: Model) {
            val guard = deviceChatGuard(m, ACCOUNT, now = NOW, resolver = resolver)
            m.channels.forEach { guard.visible(it) }
            val quiet = m.channels.first { it.id == "quiet" }
            m.members.forEach { guard.maySpeak(quiet, it.id) }
            assertEquals(listOf("a", "c"), guard.readers(quiet, listOf("a", "b", "c", "foreign")))
            assertEquals(2, calls)
        }
        run(model)
        Model.applyDelta(p, fields("rows" to fields("message" to fields("new" to row(fields(
            "channel_id" to "quiet", "text" to "hello", "authors" to array("a"), "occurred_at" to NOW))))))
        run(Model.parse(p, ACCOUNT, now = NOW, previous = model))
    }

    @Test fun identityCacheReusesUntilExpiryAndFailedResolverIsNotCached() {
        val model = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b")), ACCOUNT, now = NOW)
        val quiet = model.channels.first { it.id == "quiet" }
        var calls = 0
        val resolver: IdentityResolveFn = { _, _ ->
            calls++
            JSONObject().put("deviceList", JSONObject().put("quiet", true)).put("nextExpiryMs", NOW + 100).toString()
        }
        val guard = deviceChatGuard(model, ACCOUNT, now = NOW, resolver = resolver)
        assertTrue(guard.visible(quiet))
        assertTrue(guard.visible(quiet))
        assertEquals(1, calls)
        val atBoundary = deviceChatGuard(model, ACCOUNT, now = NOW + 100, resolver = resolver)
        assertTrue(atBoundary.visible(quiet))
        assertEquals(2, calls)
        assertTrue(guard.visible(quiet))
        assertEquals(3, calls)
        val fresh = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b")), ACCOUNT, now = NOW)
        val freshGuard = deviceChatGuard(fresh, ACCOUNT, now = NOW, resolver = resolver)
        assertTrue(freshGuard.visible(quiet))
        assertEquals(4, calls)

        var failed = 0
        val failing: IdentityResolveFn = { _, _ -> failed++; error("core failed") }
        val failingModel = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b")), ACCOUNT, now = NOW)
        val broken = deviceChatGuard(failingModel, ACCOUNT, now = NOW, resolver = failing)
        assertFalse(broken.visible(quiet))
        assertFalse(broken.visible(quiet))
        assertEquals(2, failed)
    }

    @Test fun renderedAnswersWakeAtNextExpiryAndResumeReasksBeforeExpiry() {
        val model = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("a")), ACCOUNT, now = NOW)
        val quiet = model.channels.first { it.id == "quiet" }
        var calls = 0
        val resolver: IdentityResolveFn = { _, _ ->
            calls++
            val open = calls >= 2
            JSONObject().put("deviceList", JSONObject().put("quiet", open))
                .put("deviceSpeakers", if (open) array("a") else array())
                .put("nextExpiryMs", if (open) JSONObject.NULL else NOW + 1000).toString()
        }
        val guard = deviceChatGuard(model, ACCOUNT, now = NOW, resolver = resolver)
        assertFalse(guard.visible(quiet))
        assertEquals(NOW + 1000L, DeviceChatRefresh.earliestExpiry(model, NOW))
        var now = NOW
        val waits = ArrayList<Long>()
        var woke = 0
        runBlocking {
            DeviceChatRefresh.awaitDeviceChatWake(
                nowMs = { now },
                nextExpiry = { DeviceChatRefresh.earliestExpiry(model, now) },
                wait = { ms -> waits += ms; now += ms },
                onWake = { woke++; DeviceChatRefresh.expired() },
            )
        }
        assertEquals(listOf(1000L), waits)
        assertEquals(1, woke)
        val after = deviceChatGuard(model, ACCOUNT, now = now, resolver = resolver)
        assertTrue(after.visible(quiet))
        assertTrue(after.maySpeak(quiet, "a"))
        assertNull(DeviceChatRefresh.earliestExpiry(model, now))
        assertTrue(calls >= 2)

        val resumeModel = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("a")), ACCOUNT, now = NOW)
        val resumeQuiet = resumeModel.channels.first { it.id == "quiet" }
        var resumeCalls = 0
        var open = false
        val resumeResolver: IdentityResolveFn = { _, _ ->
            resumeCalls++
            JSONObject().put("deviceList", JSONObject().put("quiet", open))
                .put("deviceSpeakers", if (open) array("a") else array())
                .put("nextExpiryMs", NOW + 5000).toString()
        }
        val before = deviceChatGuard(resumeModel, ACCOUNT, now = NOW, resolver = resumeResolver)
        assertFalse(before.visible(resumeQuiet))
        assertEquals(1, resumeCalls)
        open = true
        val revision = DeviceChatRefresh.revision.value
        DeviceChatRefresh.resume()
        assertTrue(DeviceChatRefresh.revision.value > revision)
        val resumed = deviceChatGuard(resumeModel, ACCOUNT, now = NOW, resolver = resumeResolver)
        assertTrue(resumed.visible(resumeQuiet))
        assertEquals(2, resumeCalls)
        assertTrue(resumed.maySpeak(resumeQuiet, "a"))
    }

    @Test fun olderLocalTargetsUseTheSendTurnAndRemovedHitsFailClosed() {
        val p = projection()
        val original = message(Model.parse(p, ACCOUNT, now = NOW), "mquiet")
        val rows = p.getJSONObject("rows").getJSONObject("message")
        repeat(101) { rows.put("new$it", row(fields("channel_id" to "quiet", "occurred_at" to it + 10))) }
        fun checkTarget(allowed: Boolean) {
            val model = Model.parse(p, ACCOUNT, now = NOW)
            assertFalse(model.chatMessages.getValue("quiet").any { it.id == original.id })
            val turn = ChatManage.SendTurn(model) { p }
            for (actor in listOf("a", "b")) {
                val expected = allowed && actor == "a"
                assertEquals(expected, ChatExclusions.reactionOpsNow(model, ACCOUNT, original.id, "quiet",
                    "+", listOf(actor), emptyList(), now = NOW, turn = turn) != null)
                assertEquals(expected, ChatExclusions.editOpNow(model, ACCOUNT, original,
                    editPayload(original.id, listOf(actor)), now = NOW, turn = turn) != null)
            }
        }
        checkTarget(true)
        rows.getJSONObject(original.id).getJSONObject("fields").put("deleted_at", NOW)
        checkTarget(false)
        rows.remove(original.id)
        checkTarget(false)
    }

    @Test fun firstDraftArmsAndAdvancesTheWakeEvenWhenAlreadyDue() = runBlocking {
        val p = projection(prefs = emptyMap(), withInseparable = true)
        val clean = Model.parse(p, ACCOUNT, now = NOW)
        assertNotNull(clean.identityProjection)
        val model = clean.forExclusionEditor(p, ACCOUNT)
        var now = NOW
        val revision = DeviceChatRefresh.revision.value
        val waiting = kotlinx.coroutines.CompletableDeferred<Long>()
        val watcher = launch(start = kotlinx.coroutines.CoroutineStart.UNDISPATCHED) {
            DeviceChatRefresh.watch(model, { now }) { ms ->
                waiting.complete(ms)
                kotlinx.coroutines.awaitCancellation()
            }
        }
        try {
            assertNull(model.identityDeadline.value)
            val later: IdentityResolveFn = { _, _ -> JSONObject().put("nextExpiryMs", NOW + 100).toString() }
            ChatExclusions.deviceInseparable(model, ACCOUNT, now, later)
            assertEquals(100L, kotlinx.coroutines.withTimeout(3000) { waiting.await() })
            var calls = 0
            val earlier: IdentityResolveFn = { _, _ ->
                calls++
                if (calls == 1) """{"counted":{"inseparable":{"a":["c"]}},"nextExpiryMs":${NOW + 10}}""" else "{}"
            }
            assertEquals(listOf("c"), ChatExclusions.deviceInseparable(model, ACCOUNT, now, earlier)["a"])
            now += 11 // the scheduler hasn't run since the draft was rendered
            kotlinx.coroutines.withTimeout(3000) { DeviceChatRefresh.revision.first { it > revision } }
            assertTrue(ChatExclusions.deviceInseparable(model, ACCOUNT, now, earlier).isEmpty())
            assertEquals(NOW + 100, model.identityDeadline.value)
        } finally {
            watcher.cancel()
        }
    }

    @Test fun historyAndSpeakerBudget() {
        val p = projection(prefs = emptyMap())
        val rows = p.getJSONObject("rows")
        repeat(497) { rows.getJSONObject("member").put("speaker$it", memberRow("Speaker $it")) }
        repeat(50_000) { rows.getJSONObject("message").put("history$it",
            row(fields("channel_id" to "quiet", "occurred_at" to it, "authors" to array("a"), "text" to "local"))) }
        for (saved in listOf(false, true)) {
            if (saved) rows.put("pref", projection().getJSONObject("rows").getJSONObject("pref"))
            val start = System.nanoTime()
            val model = Model.parse(p, ACCOUNT, now = NOW)
            val parsed = System.nanoTime()
            assertTrue(ChatManage.canSendNow(model, "quiet", ACCOUNT, listOf("a"), now = NOW).ok)
            val sent = System.nanoTime()
            if (!saved) assertTrue("clean parse must skip snapshot", model.identityProjection == null)
            else assertEquals(2, model.identityProjection!!.getJSONObject("rows").getJSONObject("message").length())
            val candidates = ChatCompose.members(model, ACCOUNT)
            assertEquals(500, candidates.size)
            val channel = model.channels.first { it.id == "quiet" }
            val guard = deviceChatGuard(model, ACCOUNT, now = NOW)
            var first = 0L
            val speakers = runBlocking {
                guard.speakers(channel, candidates) { if (first == 0L) first = System.nanoTime() }
            }
            if (saved) assertTrue(first > sent) else first = System.nanoTime()
            val done = System.nanoTime()
            assertEquals(if (saved) 499 else 500, speakers.size)
            println("saved=$saved parseMs=${(parsed-start)/1e6} sendMs=${(sent-parsed)/1e6} firstMs=${(first-sent)/1e6} speakersMs=${(done-sent)/1e6}")
            assertTrue(done - start < 30_000_000_000L)
        }
    }

    /** R2c H1: a pick outside the first batch of 16 survives a model rebuild while the speaker list
     * refills; Send can only ever target that member (or nobody), never the default. */
    @Test fun composerKeepsPickedSpeakerWhileSpeakerListReloads() {
        val p = projection()
        repeat(40) { p.getJSONObject("rows").getJSONObject("member").put("speaker$it", memberRow("Speaker $it")) }
        val model = Model.parse(p, ACCOUNT, now = NOW)
        val channel = model.channels.first { it.id == "quiet" }
        val candidates = ChatCompose.members(model, ACCOUNT)
        val candidateIds = candidates.mapTo(LinkedHashSet()) { it.id }
        val picked = "speaker39"
        assertTrue(candidates.indexOfFirst { it.id == picked } >= 16)
        val defaultId = ChatSpeaker.pick(model, "quiet")
        assertNotNull(defaultId)
        assertNotEquals(picked, defaultId)
        var shown: ChatSpeaker.ShownSpeakers? = null
        fun speaker(choice: String) =
            ChatSpeaker.composerSpeaker(choice, candidateIds, null, defaultId, listOf("a"), false, model.lineage)
        val seen = mutableListOf<String?>()
        runBlocking {
            repeat(2) { round -> // the first load, then a rebuild with a fresh guard (incoming message, resume)
                val guard = deviceChatGuard(model, ACCOUNT, now = NOW)
                assertTrue(guard.hasExclusions)
                seen += speaker(picked)
                val done = guard.speakers(channel, candidates) { partial ->
                    shown = ChatSpeaker.shownSpeakers(shown, "quiet", partial, complete = false)
                    seen += speaker(picked)
                    // the rebuilt list never empties or drops the pick while it refills
                    if (round == 1) assertTrue(shown!!.members.any { it.id == picked })
                }
                shown = ChatSpeaker.shownSpeakers(shown, "quiet", done, complete = true)
                seen += speaker(picked)
                assertTrue(guard.canSpeak(channel, picked))
            }
        }
        assertTrue(seen.size > 4)
        assertEquals(listOf(picked), seen.distinct())
        // a pick that really is excluded stays picked and the guard refuses it (Send disabled); no swap
        assertEquals("b", speaker("b"))
        assertFalse(deviceChatGuard(model, ACCOUNT, now = NOW).canSpeak(channel, "b"))
        // a different chat starts from its own list, not this one's
        assertEquals("other", ChatSpeaker.shownSpeakers(shown, "other", emptyList(), complete = false).channelId)
        // the pane composer resolves its speaker from every candidate, not from the loading list
        val chat = chatPane()
        assertTrue(chat.contains("ChatSpeaker.composerSpeaker(selectedAuthor, candidateIds,"))
        assertFalse(chat.contains("selectedSpeaker(selectedAuthor, writableSenderIds"))
    }

    /**
     * R2c H1 M1: an explicit pick that leaves the composer's candidates for a reason other than an
     * exclusion (archived mid-draft, off a D-098 kept side) is never replaced by the default; the
     * composer has no author and the draft parses to nobody, so Send stays off until a new pick.
     * Runs the pane's own path: paneCandidates -> pick (core default) -> composerSpeaker -> preview.
     */
    @Test fun explicitPickThatLeavesCandidatesNeverFallsBackToDefault() {
        fun composer(model: Model, chosen: String?, mine: List<String>?): String? {
            val candidateIds = ChatSpeaker.paneCandidates(model, ACCOUNT, mine).mapTo(LinkedHashSet()) { it.id }
            val defaultId = ChatSpeaker.pick(model, "general")
            return ChatSpeaker.composerSpeaker(chosen, candidateIds, mine, defaultId, listOf("a"), false, model.lineage)
        }
        fun sendsAs(model: Model, speaker: String?) = ChatCompose.preview(model, "hello", speaker, ACCOUNT).authors
        val before = Model.parse(projection(), ACCOUNT, now = NOW)
        assertEquals("a", ChatSpeaker.pick(before, "general"))
        assertEquals("c", composer(before, "c", null))
        assertEquals(listOf("c"), sendsAs(before, composer(before, "c", null)))
        // Lune is archived on another device while the draft is open: the model rebuilds without her
        val p = projection()
        p.getJSONObject("rows").getJSONObject("member").put("c", memberRow("Lune", archived = true))
        val archived = Model.parse(p, ACCOUNT, now = NOW)
        assertFalse(ChatSpeaker.paneCandidates(archived, ACCOUNT, null).any { it.id == "c" })
        assertNull(composer(archived, "c", null))
        assertTrue(sendsAs(archived, composer(archived, "c", null)).isEmpty())
        // the kept side of a private chat changes to Ash only: the pick doesn't become Ash
        assertNull(composer(before, "c", listOf("a")))
        assertTrue(sendsAs(before, composer(before, "c", listOf("a"))).isEmpty())
        // with no explicit pick the default still applies, kept side included
        assertEquals("a", composer(archived, "", null))
        assertEquals("a", composer(before, null, listOf("a")))
        // Chat.kt resolves both composers from these same candidates
        val chat = chatPane()
        assertTrue(chat.contains("ChatSpeaker.paneCandidates(model, senderAccount, paneSides?.mine)"))
        assertTrue(chat.contains("ChatSpeaker.paneCandidates(model, chorus.device?.accountId.orEmpty(), keptTo)"))
        assertFalse(Regex("""ChatCompose\.members\([^)]*\)\s*\.filter""").containsMatchIn(chat))
    }

    /** Writes in the chat pane that act as the composer's speaker without going through ChatSpeaker.acting. */
    private fun actingBypasses(chat: String): List<String> {
        val out = ArrayList<String>()
        // every op the pane writes as a member carries the gate's `actor`, never the raw speaker
        for (m in Regex("""memberId\s*=\s*([\w.?]+)""").findAll(chat)) if (m.groupValues[1] != "actor") out += m.value
        for (raw in listOf("Polls.chatMember(model, actingMemberId)", "speakerId = replySpeakerId, onSpaceChanged",
            "enabled = replySpeakerId != null", "&& author != null, items", "pin(message) }", "replyPrivately(message) }")) if (raw in chat) out += raw
        for (need in listOf("fun pin(message: ChatMessage, acting: ChatSpeaker.Acting)",
            "fun replyPrivately(message: ChatMessage, acting: ChatSpeaker.Acting)",
            "ChatSpeaker.acting(selectedAuthor, replySpeakerId) { exclusionGuard.canSpeak(channel, it) }",
            "enabled = actingId != null", "canAcknowledge = handover?.unread?.isNotEmpty() == true && actingId != null")) if (need !in chat) out += "missing: $need"
        return out
    }

    /**
     * R2c H1 M2: an excluded explicit pick stays picked (no swap), but nothing acts as it: the one
     * gate (ChatSpeaker.acting, over the guard's canSpeak) refuses pin, checklist tick, handover ack,
     * private reply and the default poll voter, as Send is refused. Real core guard and real pick path.
     */
    @Test fun excludedPickCannotPinTickOrAcknowledge() {
        val model = Model.parse(projection(), ACCOUNT, now = NOW)
        val quiet = model.channels.first { it.id == "quiet" }
        val guard = deviceChatGuard(model, ACCOUNT, now = NOW)
        val candidateIds = ChatSpeaker.paneCandidates(model, ACCOUNT, null).mapTo(LinkedHashSet()) { it.id }
        val defaultId = ChatSpeaker.pick(model, "quiet")
        fun acting(chosen: String?, mine: List<String>? = null, closed: Boolean = false): ChatSpeaker.Acting {
            val speaker = ChatSpeaker.composerSpeaker(chosen, candidateIds, mine, defaultId, listOf("a"), closed, model.lineage)
            return ChatSpeaker.acting(chosen, speaker) { guard.canSpeak(quiet, it) }
        }
        // Kai is excluded from quiet: picked, kept, refused for every acting write
        assertEquals("b", ChatSpeaker.composerSpeaker("b", candidateIds, null, defaultId, listOf("a"), false, model.lineage))
        assertEquals(ChatSpeaker.Acting.Refused("b"), acting("b"))
        assertNull(ChatSpeaker.actingId(acting("b")))
        assertEquals("Kai can't speak in this chat now. Choose who is speaking.", ChatSpeaker.refusedLine(acting("b"), model::memberName))
        // the same pick may act in a chat it isn't excluded from
        val general = model.channels.first { it.id == "general" }
        assertEquals(ChatSpeaker.Acting.As("b"), ChatSpeaker.acting("b", "b") { guard.canSpeak(general, it) })
        // allowed picks and the default act as themselves
        assertEquals(ChatSpeaker.Acting.As("c"), acting("c"))
        assertEquals(ChatSpeaker.Acting.As("a"), acting(""))
        assertNull(ChatSpeaker.refusedLine(acting("c"), model::memberName))
        // a pick that left the candidates (M1) is refused too, not acted as the default
        assertEquals(ChatSpeaker.Acting.Refused("c"), acting("c", mine = listOf("a")))
        // no pick and no speaker (closed chat): nobody, as before
        assertEquals(ChatSpeaker.Acting.Nobody, acting(null, closed = true))
        // the pane routes every acting write through that gate; a planted bypass is caught
        val chat = chatPane()
        assertEquals(emptyList<String>(), actingBypasses(chat))
        assertTrue(Regex("""memberId\s*=\s*actor""").findAll(chat).count() >= 3)
        assertEquals(listOf("memberId = replySpeakerId"),
            actingBypasses(chat.replaceFirst("memberId = actor", "memberId = replySpeakerId")))
        assertTrue(actingBypasses(chat.replace("enabled = actingId != null", "enabled = replySpeakerId != null"))
            .contains("enabled = replySpeakerId != null"))
    }

    /**
     * R2c H1 L1: adding an exclusion to the open chat drops that member from the kept speaker list
     * at once (picker, chips, reactors), not only when the rebuilt list completes; a rebuild with
     * the same exclusions still keeps the list whole. Same calls, in order, as Chat.kt's effect.
     */
    @Test fun addedExclusionLeavesKeptSpeakerListAtOnce() {
        fun load(model: Model, previous: ChatSpeaker.ShownSpeakers?, seen: MutableList<List<String>>): ChatSpeaker.ShownSpeakers {
            val channel = model.channels.first { it.id == "quiet" }
            val guard = deviceChatGuard(model, ACCOUNT, now = NOW)
            val exclusions = model.accountPrefs.chatExclusions
            val named = ChatExclusions.namedHere(model, "quiet")
            var shown = ChatSpeaker.shownSpeakers(previous, "quiet", emptyList(), complete = false, exclusions, named)
            seen += shown.members.map { it.id }
            val done = runBlocking {
                guard.speakers(channel, ChatSpeaker.paneCandidates(model, ACCOUNT, null)) {
                    shown = ChatSpeaker.shownSpeakers(shown, "quiet", it, complete = false, exclusions, named)
                    seen += shown.members.map { m -> m.id }
                }
            }
            return ChatSpeaker.shownSpeakers(shown, "quiet", done, complete = true, exclusions).also { seen += it.members.map { m -> m.id } }
        }
        val p = projection()
        repeat(20) { p.getJSONObject("rows").getJSONObject("member").put("speaker$it", memberRow("Speaker $it")) }
        val first = Model.parse(p, ACCOUNT, now = NOW)
        val loaded = load(first, null, mutableListOf())
        assertTrue(loaded.complete)
        assertTrue(loaded.members.any { it.id == "c" })
        assertFalse(loaded.members.any { it.id == "b" })
        // a rebuild with the same exclusions keeps the whole list while it refills
        val same = mutableListOf<List<String>>()
        load(Model.parse(p, ACCOUNT, now = NOW), loaded, same)
        assertTrue(same.all { "c" in it && "speaker19" in it })
        // Lune is excluded from quiet too: she leaves the kept list before the first batch resolves
        p.getJSONObject("rows").getJSONObject("pref").put("$ACCOUNT||${ChatExclusions.KEY}quiet", prefRow(listOf("b", "c")))
        val second = Model.parse(p, ACCOUNT, now = NOW)
        assertEquals(setOf("b", "c"), ChatExclusions.namedHere(second, "quiet"))
        val seen = mutableListOf<List<String>>()
        val reloaded = load(second, loaded, seen)
        assertTrue(seen.size > 2)
        assertTrue(seen.none { "c" in it || "b" in it })
        assertTrue("the kept list stays otherwise whole", "speaker19" in seen.first())
        assertFalse(reloaded.members.any { it.id == "c" })
        // Chat.kt's effect passes the exclusions and who this chat names
        val chat = chatPane()
        assertTrue(chat.contains("ChatExclusions.namedHere(model, id, sendAncestors)"))
        assertTrue(chat.contains("ChatSpeaker.shownSpeakers(shown, id, emptyList(), complete = false, exclusions, named)"))
    }

    @Test fun coreConfigOmitsGuardTablesAndResumeDropsOldEpochs() {
        val model = Model.parse(projection(), ACCOUNT, now = NOW)
        val resolver: IdentityResolveFn = { cfg, _ ->
            val rows = JSONObject(cfg).getJSONObject("projection").getJSONObject("rows")
            for (table in listOf("space", "channel", "message")) assertFalse(rows.has(table))
            "{}"
        }
        repeat(4) {
            DeviceChatRefresh.resume()
            deviceIdentity(model, ACCOUNT, resolver = resolver)!!.counted(NOW)
            assertEquals(1, model.identityCache.size)
        }
    }

    @Test fun queuedConstructorsStayInCheckedFactories() {
        val constructor = Regex("""\bQueuedOp\s*\(""")
        val function = Regex("""\bfun\s+(\w+)\s*\(""")
        val allowed = mapOf(
            "data/ChatManage.kt" to setOf("checkedMessageOp", "attachmentOp"),
            "data/ChatExclusions.kt" to setOf("editOpNow", "reactionOpsNow"),
            "data/PostReactions.kt" to setOf("opsNow"),
        )
        fun violations(files: Map<String, String>) = files.filter { (path, source) ->
            constructor.findAll(source).any { match ->
                val prefix = source.substring(0, match.range.first)
                !(path == "data/ChatManage.kt" && prefix.endsWith("data class ")) &&
                    function.findAll(prefix).lastOrNull()?.groupValues?.get(1) !in allowed[path].orEmpty()
            }
        }.keys
        for (kind in listOf("reaction.add", "reaction.remove", "message.edit", "message.send", "message.forward")) {
            val bypass = "fun reactAs() { val kind = \"$kind\"\nChatManage.QueuedOp(kind, id, payload, scope) }"
            for (path in allowed.keys + "ui/Plant.kt")
                assertEquals(setOf(path), violations(mapOf(path to bypass)))
        }
        val files = sourceFiles()
        assertEquals(emptySet<String>(), violations(files))
        val chat = chatPane()
        val react = chat.substringAfter("fun react(").substringBefore("\n    }")
        for (part in listOf("sendValidated(expectedEditorOwner = owner, unit = together)", "ChatExclusions.reactionOpsNow(", "turn = this", "throw ReactionRefused()"))
            assertTrue(part, react.contains(part))
        assertEquals("one way to react", 1, Regex("""reactionOpsNow\(""").findAll(chat).count())
        // a tap is one change: the store takes its ops as a unit
        val store = files.getValue("data/Chorus.kt")
        assertTrue(store.contains("if (unit && ops.size > 1) return@commit commitBatch(ops.map { it.json(newId()) }, unit = true)"))
        assertTrue(store.contains("sendValidated(expectedEditorOwner = owner, unit = together) { latest, account ->"))
        assertEquals(4, Regex("""ChatManage\.checkedMessageOp\(""").findAll(chat).count())
        assertTrue(files.getValue("data/Reply.kt").contains("ChatManage.checkedMessageOp("))
    }

    @Test fun checkedMessageFactoryValidatesFinalPayloadAndAttachmentKinds() {
        val model = Model.parse(projection(), ACCOUNT, now = NOW)
        for (forward in listOf(false, true)) {
            fun build(actor: String) = ChatManage.checkedMessageOp(model, ACCOUNT, "id",
                Reply.payload("quiet", null, actor, "hi"), "space:home", forward = forward)
            assertEquals(if (forward) "message.forward" else "message.send", build("a").kind)
            assertTrue(runCatching { build("b") }.exceptionOrNull() is IllegalStateException)
        }
        assertTrue(runCatching {
            ChatManage.attachmentOp("id", JSONObject(), "space:home", "reaction.add")
        }.exceptionOrNull() is IllegalArgumentException)
    }

    @Test fun editActionGateChecksEverySegmentAuthorAndCurrentVisibility() {
        val model = Model.parse(projection(prefs = mapOf("quiet" to listOf("b"), "shared" to listOf("b"), "dmchat" to listOf("b"))), ACCOUNT, now = NOW)
        val original = message(model, "mquiet")
        val allowed = ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("a")), now = NOW)
        assertNotNull(allowed)
        assertEquals("message.edit", allowed!!.kind)
        assertEquals("mquiet", allowed.entityId)
        assertEquals("space:home", allowed.scope)
        assertEquals("mquiet", allowed.payload.getString("message_id"))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("b")), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("a"), listOf("b")), now = NOW))
        assertNotNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("a"), listOf("c")), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original,
            JSONObject().put("message_id", "mquiet").put("text", "x").put("entities", JSONArray()).put("segments", JSONArray()), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", emptyList()), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("ghost")), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("mquiet", listOf("foreign")), now = NOW))
        val badSegment = editPayload("mquiet", listOf("a"))
        badSegment.getJSONArray("segments").getJSONObject(0).put("offset", 9)
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, badSegment, now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original,
            JSONObject().put("message_id", "mquiet").put("text", "x").put("entities", JSONArray())
                .put("segments", JSONArray().put(JSONObject().put("offset", 0).put("length", 1))), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, original, editPayload("other", listOf("a")), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, "other", original, editPayload("mquiet", listOf("a")), now = NOW))
        val shared = message(model, "mshared")
        assertNotNull(ChatExclusions.editOpNow(model, ACCOUNT, shared, editPayload("mshared", listOf("a")), now = NOW))
        assertNull(ChatExclusions.editOpNow(model, ACCOUNT, shared, editPayload("mshared", listOf("b")), now = NOW))

        val hidden = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b")), ACCOUNT, now = NOW)
        val hiddenMessage = message(hidden, "mquiet")
        assertNull(ChatExclusions.editOpNow(hidden, ACCOUNT, hiddenMessage, editPayload("mquiet", listOf("a")), now = NOW))
    }

    @Test fun reactionActionGatePreflightsSingleAndMultiMemberAddsAndRemoves() {
        val prefs = mapOf("quiet" to listOf("b"), "shared" to listOf("b"), "dmchat" to listOf("b"))
        val model = Model.parse(projection(prefs = prefs, fronts = listOf("a")), ACCOUNT, now = NOW)
        val added = ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("a"), emptyList(), now = NOW)
        assertNotNull(added)
        assertEquals(1, added!!.size)
        val addOp = added[0]
        assertEquals("reaction.add", addOp.kind)
        assertEquals("mquiet", addOp.entityId)
        assertEquals("space:home", addOp.scope)
        assertEquals("mquiet", addOp.payload.getString("target_id"))
        assertEquals("??", addOp.payload.getString("emoji"))
        assertEquals("a", addOp.payload.getString("member_id"))
        val removed = ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", emptyList(), listOf("c"), now = NOW)
        assertNotNull(removed)
        assertEquals("reaction.remove", removed!!.single().kind)
        assertEquals("c", removed.single().payload.getString("member_id"))
        for ((channel, target) in listOf("quiet" to "mquiet", "shared" to "mshared", "dmchat" to "mdm")) {
            assertNull(channel, ChatExclusions.reactionOpsNow(model, ACCOUNT, target, channel, "??", listOf("b"), emptyList(), now = NOW))
        }
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("a", "b"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("a"), listOf("b"), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", emptyList(), listOf("b"), now = NOW))
        val mixed = ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("a"), listOf("c"), now = NOW)
        assertNotNull(mixed)
        assertEquals(listOf("reaction.add", "reaction.remove"), mixed!!.map { it.kind })
        assertEquals(listOf("a", "c"), mixed.map { it.payload.getString("member_id") })
        assertEquals(listOf("space:home", "space:home"), mixed.map { it.scope })
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "", listOf("a"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", emptyList(), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf(""), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("ghost"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "quiet", "??", listOf("foreign"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "mquiet", "general", "??", listOf("a"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, ACCOUNT, "missing", "quiet", "??", listOf("a"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(model, "other", "mquiet", "quiet", "??", listOf("a"), emptyList(), now = NOW))

        val hidden = Model.parse(projection(prefs = mapOf("quiet" to listOf("b")), fronts = listOf("b")), ACCOUNT, now = NOW)
        assertNull(ChatExclusions.reactionOpsNow(hidden, ACCOUNT, "mquiet", "quiet", "??", listOf("a"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(hidden, ACCOUNT, "mquiet", "quiet", "??", emptyList(), listOf("a"), now = NOW))
    }

    @Test fun reactionAndEditGatesHonourThreadInheritanceAndHiddenThreads() {
        val prefs = mapOf("root" to listOf("b"), "quiet" to listOf("b"))
        val away = Model.parse(projection(prefs = prefs, fronts = listOf("a")), ACCOUNT, now = NOW)
        val threadOp = ChatExclusions.reactionOpsNow(away, ACCOUNT, "mthread", "thread", "??", listOf("a"), emptyList(), now = NOW)
        assertNotNull(threadOp)
        assertEquals("space:home", threadOp!!.single().scope)
        assertNull(ChatExclusions.reactionOpsNow(away, ACCOUNT, "mthread", "thread", "??", listOf("b"), emptyList(), now = NOW))
        val childOp = ChatExclusions.reactionOpsNow(away, ACCOUNT, "mchild", "child", "??", listOf("a"), emptyList(), now = NOW)
        assertNotNull(childOp)
        assertNull(ChatExclusions.reactionOpsNow(away, ACCOUNT, "mchild", "child", "??", listOf("b"), emptyList(), now = NOW))
        val threadMessage = message(away, "mthread")
        assertNotNull(ChatExclusions.editOpNow(away, ACCOUNT, threadMessage, editPayload("mthread", listOf("a")), now = NOW))
        assertNull(ChatExclusions.editOpNow(away, ACCOUNT, threadMessage, editPayload("mthread", listOf("b")), now = NOW))

        val here = Model.parse(projection(prefs = prefs, fronts = listOf("b")), ACCOUNT, now = NOW)
        assertNull(ChatExclusions.reactionOpsNow(here, ACCOUNT, "mthread", "thread", "??", listOf("a"), emptyList(), now = NOW))
        assertNull(ChatExclusions.reactionOpsNow(here, ACCOUNT, "mthread", "thread", "??", emptyList(), listOf("a"), now = NOW))
        assertNull(ChatExclusions.editOpNow(here, ACCOUNT, message(here, "mthread"), editPayload("mthread", listOf("a")), now = NOW))
    }

    @Test fun writerGateChecksAtActionTimeAndWritesReset() = runBlocking {
        var calls = 0
        var written: JSONObject? = null
        assertFalse(ChatExclusions.saveExclusions("quiet", listOf("a"), { false }) { written = it; calls++ })
        assertEquals(0, calls)
        assertNull(written)
        assertTrue(ChatExclusions.saveExclusions("quiet", listOf("a"), { true }) { written = it; calls++ })
        assertEquals(1, calls)
        assertEquals("${ChatExclusions.KEY}quiet", written!!.getString("key"))
        assertEquals(listOf("a"), strings(written!!.getJSONArray("value")))
        assertFalse(ChatExclusions.saveExclusions(" ", listOf("a"), { true }) { written = it; calls++ })
        assertEquals(1, calls)
        assertTrue(ChatExclusions.saveExclusions("quiet", emptyList(), { true }) { written = it; calls++ })
        assertTrue(written!!.isNull("value"))
    }

    @Test fun saveDispatcherGateRejectsStalePermissionAndChangedAccount() {
        assertTrue(ChatExclusions.canSaveNow(true, "base|acct", "base|acct"))
        assertFalse(ChatExclusions.canSaveNow(false, "base|acct", "base|acct"))
        assertFalse(ChatExclusions.canSaveNow(true, "base|acct", "base|other"))
        assertFalse(ChatExclusions.canSaveNow(true, "", "base|acct"))
        assertFalse(ChatExclusions.canSaveNow(true, "base|acct", ""))
    }

    @Test fun inheritedExclusionsResolveIdsThroughCurrentLineage() {
        val p = LineageFixture.projected(listOf(LineageFixture.remap("replaced", LineageFixture.wren, LineageFixture.ember)))
        val rows = p.getJSONObject("rows")
        rows.put("space", JSONObject().put("home", row(fields("kind" to "internal", "name" to "Home", "deleted_at" to null))))
        rows.put("channel", JSONObject()
            .put("root", row(fields("space_id" to "home", "kind" to "text", "name" to "root")))
            .put("thread", row(fields("space_id" to "home", "kind" to "thread", "name" to "thread", "parent_message_id" to "mroot"))))
        rows.put("message", JSONObject().put("mroot", row(fields("channel_id" to "root", "text" to "root", "occurred_at" to 1,
            "authors" to array(LineageFixture.wren), "account_id" to LineageFixture.ME))))
        rows.put("pref", JSONObject().put("${LineageFixture.ME}||${ChatExclusions.KEY}root",
            prefRow(listOf(LineageFixture.wren))))
        if (!p.has("sets")) p.put("sets", JSONObject())
        val sets = p.getJSONObject("sets")
        if (!sets.has("group_membership")) sets.put("group_membership", JSONObject())
        val model = Model.parse(p, LineageFixture.ME, now = LineageFixture.NOW)
        assertNotNull(model.lineage)
        val inherited = ChatExclusions.inheritedExclusions(model, "thread")
        assertEquals("root", inherited?.parentName)
        assertEquals(listOf("Ember"), inherited?.names)
    }

    @Test fun relationshipEffectsStayInIdentityBridge() {
        val effect = """(?:see|act|present|see_messages|seeMessages|inseparable|side|shown|listed|posts|one_shown|oneShown)"""
        val access = Regex("""(?:\.\s*|\w\s*::\s*)\x60?$effect\b(?!\s*\()|["'](?:see|act|see_messages|seeMessages|inseparable|one_shown|oneShown)["']|(?:\[|(?:get\w*|opt\w*|has|listOf|mapOf|setOf|arrayOf)\s*\(|=\s*)\s*"$effect"|\b(?:val|var)\s*\([^)]*\b$effect\b|\{[ \t]*\([^)]*\b$effect\b""")
        fun reads(source: String): Boolean = access.containsMatchIn(foldKeys(source))
        for (bad in listOf("row.see", "row?.act", "row.present", "row::seeMessages",
            "row[\"inseparable\"]", "row.optString(\"see_messages\")", "val key = \"act\"",
            "row[\"se\" + \"e\"]", "val (id, see) = row", "rows.map { (_, present) -> present }"))
            assertTrue(bad, reads(bad))
        for (bad in listOf("row.side", "row.shown", "row.listed", "row.posts", "row.one_shown",
            "listOf(\"present\")", "val k = \"present\";", "val a = \"se\"; row[a + \"e\"]"))
            assertTrue(bad, reads(bad))
        for (bad in listOf("row.has(\"side\")", "mapOf(\"shown\" to true)", "setOf(\"listed\")",
            "arrayOf(\"posts\")", "var a = \"se\"; row[a + \"e\"]",
            "val a = \"sh\"; val b = a + \"ow\"; row[b + \"n\"]",
            "val a = \"si\"; row[\"\${a}de\"]", "val b = \"sts\"; row[\"po\$b\"]"))
            assertTrue(bad, reads(bad))
        fun violation(path: String, source: String): Boolean {
            // Exclude unrelated journal, handle, remap and layer fields, not whole files.
            val code = source.replace(Regex("""\b(?:model|page|counts)\.posts\b|import garden\.vayne\.chorus\.data\.listed"""), "")
            // IDENTITY_STEP2 §4 allows editing the draft's effect fields, never resolving them here.
            return path != "data/IdentityDevice.kt" && reads(when (path) {
                "data/TypeDraft.kt" -> code
                    .replace(Regex("""(?m)^(?:internal val directions|private val effectKeys) = [^\n]+$"""), "")
                    .replace("fields.optJSONObject(\"present\")", "")
                    .replace(Regex("""(?<![.\w])opt(?:JSONObject|String)\("present"\)"""), "")
                    .replace("listOf(\"present\", \"ends\")", "")
                    .replace("key == \"present\"", "")
                "ui/TypeRules.kt" -> code.replace(
                    Regex("""(?:\b(?:on|effect|flag)|(?:d\.)?fields\.opt(?:Boolean|JSONObject)|d\.(?:text|set))\("$effect""""),
                    "form(\"key\"")
                "data/RelationMore.kt" -> code.replace("key == \"present\" && v is JSONObject", "").replace(Regex("""val effects = linkedMapOf\([\s\S]*?\)"""), "")
                    // Only a condition node may use the presence operator outside the effect form.
                    .replace("node.optJSONObject(\"present\")", "node.optJSONObject(\"conditionNode\")")
                "ui/RelationMoreSheet.kt" -> code.replace(Regex("""private fun Overrides\([\s\S]*?\n}"""), "")
                    // Only a condition node may use the presence operator outside the effect form.
                    .replace("node.optJSONObject(\"present\")", "node.optJSONObject(\"conditionNode\")")
                // The switches write these fields back whole (fixtures/subsystem_switches): only their table may spell them.
                "data/SubsystemSwitches.kt" -> code.replace(Regex("""\b(?:Slot|Switch)\("(?:see|act)", """"), "form(")
                    .replace("private val PLAIN = listOf(\"inseparable\", \"one_shown\")", "")
                "data/FriendsFeed.kt" -> code.replace("sources.flatMap { s -> s.posts.map", "")
                "ui/AudienceChip.kt" -> code.replace("val (shown, folded) = garden.vayne.chorus.data.BucketControls.listed", "")
                "ui/ChorusMotion.kt" -> code.replace("}) { (shown, _) ->", "")
                "ui/HomeScreen.kt" -> code.replace("friends.pages.map { (id, posts) ->", "")
                "ui/Journal.kt" -> code.replace("(if (listed === quotes)", "")
                "data/Handles.kt" -> code.replace("h.getString(\"shown\")", "")
                "data/Profile.kt" -> code.replace("stats.getInt(\"posts\")", "")
                "data/Lineage.kt" -> code.replace("it.optString(\"side\")", "")
                "data/Model.kt" -> code.replace("memberHandles[id]?.shown", "")
                "data/Push.kt" -> code.replace("CHANNEL_POSTS = \"posts\"", "")
                "data/ChatPresentation.kt" -> code.replace("g.level == \"present\"", "")
                "data/Duals.kt" -> source.replace(Regex("""private val KEPT = listOf\([^)]*\)"""), "")
                "data/Front.kt" -> source.replace("m.layerId, m.present, frontId, m.primary", "")
                else -> code
            })
        }
        assertTrue(violation("data/Other.kt", "s.posts"))
        for (file in listOf("data/TypeDraft.kt", "ui/TypeRules.kt")) {
            assertTrue(violation(file, "row.see"))
            assertTrue(violation(file, "row.optString(\"see_messages\")"))
        }
        for (path in listOf("data/RelationMore.kt", "ui/RelationMoreSheet.kt", "data/SubsystemSwitches.kt"))
            for (bad in listOf("row.optString(\"see\")", "f.optJSONObject(\"present\")"))
                assertTrue(violation(path, bad))
        val offenders = sourceFiles().filter { (path, source) -> violation(path, source) }
        assertTrue(offenders.keys.toString(), offenders.isEmpty())
    }

    @Test fun onlyTheProfileReaderSelectsRelationshipsForAMember() {
        // Remap review displays the two recorded ends of an already-selected row.
        val selection = Regex("""\.fromMemberId\b|model\.relationships\.(?:mapNotNull|count)\b""")
        fun bypass(path: String, source: String) = path != "data/LocalRelationships.kt" &&
            selection.containsMatchIn(when (path) {
                "data/Remap.kt" -> source.replace("end(\"from\", r.fromMemberId)", "")
                "ui/RemapReview.kt" -> source.replace("if (link.fromMemberId == via) link.toId.orEmpty() else link.fromMemberId", "")
                    .replace("name(link.fromMemberId)", "")
                else -> source
            })
        for (bad in listOf("link.fromMemberId == memberId", "model.relationships.mapNotNull { it.id }"))
            assertTrue(bypass("data/RelationMore.kt", bad))
        val offenders = sourceFiles().filter { (path, source) -> bypass(path, source) }
        assertTrue(offenders.keys.toString(), offenders.isEmpty())
    }

    @Test fun onlyTheDeviceBridgeReadsCoreIdentityAndTheOwnerKey() {
        val files = sourceFiles()
        val resolve = Regex("""\bidentityResolve\s*\(""")
        val preview = Regex("""\bidentityPreviewRelation\s*\(""")
        assertTrue(preview.containsMatchIn("other.identityPreviewRelation(cfg, moment, row)"))
        assertEquals(listOf("data/RelationMore.kt"), files.filterValues { preview.containsMatchIn(it) }.keys.toList())
        val deviceView = Regex("""\bdeviceView\b""")
        val rawAccess = Regex("""["']chatAccess["']|["']maySpeak["']""")
        val excludeKey = Regex("""["']chat_exclude:""")
        fun readers(re: Regex): List<String> = files.filterValues { re.containsMatchIn(it) }.keys.sorted()
        assertEquals(listOf("data/IdentityDevice.kt"), readers(resolve))
        val typePreview = Regex("""\bidentityPreviewType\s*\(""")
        assertTrue(typePreview.containsMatchIn("uniffi.chorus_ffi.identityPreviewType(cfg, moment, change)"))
        assertEquals(listOf("data/IdentityDevice.kt"), readers(typePreview))
        assertEquals(listOf("data/IdentityDevice.kt"), readers(deviceView))
        assertEquals(listOf("data/IdentityDevice.kt"), readers(rawAccess))
        assertEquals(listOf("data/ChatExclusions.kt"), readers(excludeKey))
        // planted bypasses must be caught by the same guards
        for (bad in listOf("identityResolve(cfg, moment)", "uniffi.chorus_ffi.identityResolve(x, y)"))
            assertTrue(bad, resolve.containsMatchIn(bad))
        for (bad in listOf("query.deviceView = true", "JSONObject().put(\"deviceView\", true)"))
            assertTrue(bad, deviceView.containsMatchIn(bad))
        for (bad in listOf("access.optBoolean(\"chatAccess\")", "dto.optBoolean(\"maySpeak\")"))
            assertTrue(bad, rawAccess.containsMatchIn(bad))
        for (bad in listOf("\"chat_exclude:\" + id", "val key = \"chat_exclude:\" + channel"))
            assertTrue(bad, excludeKey.containsMatchIn(bad))
    }

    @Test fun guardedChatWritesHaveNoRawMultilineBypass() {
        val files = sourceFiles()
        val raw = Regex("""\bcreate\s*\([^;{}]*?(?:"(?:message\.(?:edit|send|forward)|reaction\.(?:add|remove))"|ChatExclusions\.exclusionPayload)""")
        assertEquals(emptyList<String>(), files.filterValues { raw.containsMatchIn(it) }.keys.sorted())
        val rawQueuedAction = Regex("""QueuedOp\s*\([^;{}]*?"(?:message\.edit|reaction\.(?:add|remove))""")
        assertEquals(listOf("data/ChatExclusions.kt"),
            files.filterValues { rawQueuedAction.containsMatchIn(it) }.keys.sorted())
        for (planted in listOf(
            "chorus.create(\n  \"message.edit\",\n  id,\n  payload\n)",
            "chorus . create (\n  \"reaction.add\",\n  message.id,\n  payload\n)",
            "chorus.create(\n  \"reaction.remove\",\n  message.id,\n  payload\n)",
            "chorus.create(\n  if (on) \"reaction.add\" else \"reaction.remove\",\n  message.id,\n  payload\n)",
            "chorus.create(\n  \"message.send\",\n  id,\n  payload\n)",
            "chorus.create(\n  \"message.forward\",\n  id,\n  payload\n)",
            "chorus.create(\n  \"pref.set\",\n  null,\n  ChatExclusions.exclusionPayload(channelId, selected)\n)",
        )) assertTrue(planted, raw.containsMatchIn(planted))
        assertFalse(raw.containsMatchIn("ChatManage.QueuedOp(\"reaction.add\", messageId, payload, scope)"))
        assertFalse(raw.containsMatchIn("chorus.create(\"message.delete\", message.id, JSONObject(), scope = scope)"))
        assertFalse(raw.containsMatchIn("createOnDispatcher(\"reaction.add\", id, payload, scope, null, null, owner)"))
    }

    @Test fun chatActionsAndDispatcherSaveUseTheGuardedChokePoints() {
        val files = sourceFiles()
        val chat = chatPane()
        assertTrue(chat.contains("ChatExclusions.reactionOpsNow"))
        assertTrue(chat.contains("exclusionGuard.canSpeak"))
        assertTrue(chat.contains("rememberDeviceChatRevision(model)"))
        assertTrue(chat.contains("sendValidated(expectedEditorOwner = owner"))
        assertTrue(chat.contains("exclusionGuard.canSpeak(channel, message.authors + message.segments.flatMap { it.authors })"))
        val edit = files.getValue("ui/MessageEditDialog.kt")
        assertTrue(edit.contains("ChatExclusions.editOpNow"))
        assertTrue(edit.contains("sendValidated(expectedEditorOwner = owner)"))
        val exclusionsUi = files.getValue("ui/ChatExclusions.kt")
        assertTrue(exclusionsUi.contains("var open by rememberSaveable(channel.id) { mutableStateOf(false) }"))
        assertTrue(exclusionsUi.contains("if (open)"))
        assertTrue(exclusionsUi.contains("Hide"))
        val chorus = files.getValue("data/Chorus.kt")
        val save = chorus.substringAfter("suspend fun saveChatExclusions").substringBefore("suspend fun create")
        assertTrue(save.contains("withContext(dispatcher)"))
        assertTrue(save.contains("ChatExclusions.canSaveNow(mayWriteCapability(\"ident4\"), owner, editorOwner)"))
        assertFalse(save.contains("chorus.create("))
        for (path in listOf("ui/ContentSearch.kt", "ui/HomeScreen.kt", "ui/ChatExclusions.kt",
            "ui/ChatSpacePanel.kt", "ui/Trash.kt", "ui/RemapSheet.kt"))
            assertTrue(path, files.getValue(path).contains("rememberDeviceChatRevision(model)"))
        assertFalse(files.getValue("ui/RemapReview.kt").contains("lazy { ChatOrganize.shown(model) }"))
    }

    /** M2 (r2c-android-v3-opus): Home handover card and ack must obey chat exclusions. */
    @Test fun homeHandoverCardAndAckObeyExclusions() {
        // Real D-132 Handover channel projected through core; exclude Kai from Handover.
        val kai = D132Ops.NAI
        val h1 = D132Ops.u(0x601)
        val specs = D132Ops.system() + listOf(
            D132Ops.Spec("member.create", "account:${D132Ops.ME}", kai,
                JSONObject().put("name", "Kai").put("color", "#7FA8F0")),
            D132Ops.send(D132Ops.HANDOVER, h1, "Feed the cat", listOf(D132Ops.AMY),
                JSONObject().put("handover", JSONObject().put("deliver", "now")), D132Ops.T0 + 1000),
            D132Ops.Spec("front.switch", "account:${D132Ops.ME}", D132Ops.u(0x602),
                JSONObject().put("entries", JSONArray().put(
                    JSONObject().put("subject_type", "member").put("subject_id", kai)
                        .put("level", "front").put("is_primary", true)
                )), D132Ops.T0 + 2000),
            D132Ops.Spec("pref.set", "account:${D132Ops.ME}", null,
                ChatExclusions.exclusionPayload(D132Ops.HANDOVER, listOf(kai)), D132Ops.T0 + 3000),
        )
        val model = D132Ops.model(specs)
        val handoverChat = Special.channel(model, Special.HANDOVER)!!
        val acknowledger = Handover.reader(model, D132Ops.ME)
        assertEquals(kai, acknowledger?.id)
        // Excluded Kai fronting hides Handover from the chat lists.
        assertFalse(ChatOrganize.shown(model, accountId = D132Ops.ME)(handoverChat.id))
        // The Home handover card helper hides it too, and ackActing refuses to ack as Kai.
        assertFalse(Handover.homeVisible(model, D132Ops.ME, handoverChat))
        val refused = Handover.ackActing(model, D132Ops.ME, handoverChat, acknowledger)
        assertEquals(ChatSpeaker.Acting.Refused(kai), refused)
        assertNull(ChatSpeaker.actingId(refused))

        // Without Kai excluded (or when an allowed member fronts), card shows and ack succeeds.
        val unexcludedSpecs = specs.filterNot { it.kind == "pref.set" }
        val shownModel = D132Ops.model(unexcludedSpecs)
        val shownChat = Special.channel(shownModel, Special.HANDOVER)!!
        assertTrue(Handover.homeVisible(shownModel, D132Ops.ME, shownChat))
        assertEquals(ChatSpeaker.Acting.As(kai), Handover.ackActing(shownModel, D132Ops.ME, shownChat, acknowledger))

        // Source scan: HomeScreen.kt gates the handover card on homeVisible (keyed on chatRefresh)
        // and routes handover.ack through Handover.ackActing + ChatSpeaker.actingId (`memberId = actor`).
        val files = sourceFiles()
        val homeScreen = files.getValue("ui/HomeScreen.kt")
        assertTrue(homeScreen.contains("Handover.homeVisible(model, accountId, handoverChat)"))
        assertTrue(homeScreen.contains("remember(model, accountId, handoverChat, chatRefresh)"))
        assertTrue(homeScreen.contains("Handover.ackActing(model, accountId, chat, acknowledger)"))
        assertTrue(homeScreen.contains("ChatSpeaker.actingId(acting)"))
        assertFalse(Regex("""memberId\s*=\s*speaker\.id""").containsMatchIn(homeScreen))
        val ackLiteral = Regex(""""handover\.ack"""")
        val ackMember = Regex(""""handover\.ack"[\s\S]{0,300}?memberId\s*=\s*([\w.?]+)""")
        fun handoverAckIssues(srcFiles: Map<String, String>): List<String> = buildList {
            for ((path, src) in srcFiles) {
                val hits = ackLiteral.findAll(src).count()
                if (hits == 0) continue
                if (path != "ui/Chat.kt" && path != "ui/HomeScreen.kt") add("$path: unlisted handover.ack writer")
                val matched = ackMember.findAll(src).toList()
                if (matched.size != hits) add("$path: handover.ack without memberId (${matched.size}/$hits)")
                for (m in matched) if (m.groupValues[1] != "actor") add("$path: ${m.value}")
            }
        }
        assertEquals(listOf("ui/Chat.kt", "ui/HomeScreen.kt"),
            files.filterValues { ackLiteral.containsMatchIn(it) }.keys.sorted())
        assertEquals(emptyList<String>(), handoverAckIssues(files))
        assertEquals(2, files.values.sumOf { ackMember.findAll(it).count() })
        val plantedHome = files + ("ui/HomeScreen.kt" to homeScreen.replaceFirst("memberId = actor", "memberId = acknowledger.id"))
        assertTrue(handoverAckIssues(plantedHome).any { it.contains("ui/HomeScreen.kt") && it.contains("acknowledger.id") })
        val plantedSecond = files + ("ui/HomeScreen.kt" to "$homeScreen\nchorus.create(\"handover.ack\", id, Handover.ackPayload(id, m.id), scope = s, memberId = m.id)")
        assertTrue(handoverAckIssues(plantedSecond).any { it.contains("ui/HomeScreen.kt") && it.contains("m.id") })
        val plantedNoMember = files + ("ui/HomeScreen.kt" to homeScreen.replaceFirst(", memberId = actor", ""))
        assertTrue(handoverAckIssues(plantedNoMember).any { it.contains("without memberId") })
        val plantedFile = files + ("ui/X.kt" to """chorus.create("handover.ack", id, Handover.ackPayload(id, m.id), scope = s, memberId = m.id)""")
        assertTrue(handoverAckIssues(plantedFile).any { it.contains("ui/X.kt") && it.contains("unlisted") })
    }
}
