package garden.vayne.chorus.data

import garden.vayne.chorus.ui.RemapSession
import garden.vayne.chorus.ui.chatGains
import garden.vayne.chorus.ui.reverseQuestion
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.launch
import kotlinx.coroutines.runBlocking
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RemapTest {
    private fun JSONObject.optional(key: String) = if (isNull(key)) null else getString(key)
    private fun JSONObject.mapRows() = keys().asSequence().associateWith { getJSONObject(it) }

    @Test fun onlyTheRemapBuilderWritesRemapsAndOnlyCorePreviewsThem() {
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile).resolve("kotlin/garden/vayne/chorus")
        val files = src.walkTopDown().filter { it.extension == "kt" }.associate { it.relativeTo(src).invariantSeparatorsPath to it.readText() }
        // A DM card can be looked up to describe a chat, but never offer the
        // unfiltered directory as a source of candidates or preview members.
        files.filterKeys { it.substringAfterLast('/').startsWith("Remap") }.forEach { (file, contents) ->
            assertFalse(file, Regex("""\bmodel\.(members|active)\b""").containsMatchIn(contents))
        }
        assertEquals(setOf("data/Remap.kt"), files.filterValues { it.contains("remapPreview(") }.keys)
        assertEquals(setOf("data/HeldUi.kt", "data/RemapDraft.kt", "data/SyncIssues.kt"), files.filterValues {
            it.contains("\"remap.create\"") || it.contains("\"remap.reverse\"")
        }.keys)
    }

    @Test fun webAndAndroidWriteTheSameOps() {
        val files = File(System.getProperty("chorus.fixtures"), "remap_batch").listFiles()!!.filter { it.extension == "json" }
        val cases = files.flatMap { JSONObject(it.readText()).rowsOf("cases") }
        assertTrue(cases.size >= 52)
        cases.forEach { case ->
            val name = case.getString("name")
            val input = case.getJSONObject("input")
            val expect = case.getJSONObject("expect")
            val ids = input.idsOf("op_ids").iterator()
            val build = case.getString("build")
            val result = runCatching {
                if (build == "record") record(input, ids::next)
                else reverseRemap(input.getString("remap_id"), build == "reverse", input.idsOf("unarchive"), ids::next)
            }
            if (expect.has("error")) assertEquals(name, expect.getString("error"), result.exceptionOrNull()?.message)
            else {
                val actual = JSONArray(result.getOrThrow().map { it.json(input.getString("account_id")) })
                assertTrue("$name: $actual", expect.getJSONArray("ops").similar(actual))
            }
        }
    }

    private fun record(i: JSONObject, next: () -> String): List<RemapOp> {
        val data = i.getJSONObject("draft")
        val answers = i.getJSONObject("answers")
        val claims = i.getJSONObject("handles")
        val members = i.getJSONObject("members").mapRows().map { (id, m) ->
            Member(id, m.getString("name"), null, null, "", emptyList(), null, !m.getBoolean("active"), handles = claims.idsOf(id))
        }.sortedBy { listOf("wren", "kai", "moss", "ember", "ash", "fox", "tiago", "old").indexOf(it.id) }
        val model = Model(members, listOf(Group("s", "Shared", "subsystem", null, null)),
            mapOf("s" to i.idsOf("inside").toSet()), emptyList(), null, emptyList(),
            accountPrefs = AccountPrefs(memberSubsystems = mapOf("fox" to "s", "tiago" to "s")))
        val changes = data.rowsOf("entries").map { c ->
            val to = c.idsOf("to")
            RemapChange(c.getString("id"), c.idsOf("from"), c.optional("mode")?.let { ChangeMode.valueOf(it) },
                to, c.getString("past"), if (c.optString("handles") == "pass") c.optional("pass_to") ?: to.firstOrNull() else null)
        }
        val archive = answers.getJSONObject("archive")
        val draft = RemapDraft(i.getString("remap_id"), data.getString("scope"), data.optional("root"), changes,
            data.rowsOf("new_members").associate { it.getString("id") to it.getString("name") },
            data.optLong("effective_at", Long.MIN_VALUE), if (data.isNull("until_at")) null else data.getLong("until_at"),
            archive.keys().asSequence().associateWith { archive.getBoolean(it) },
            trash = answers.idsOf("trash").toSet(),
            split = data.rowsOf("entries").filter { it.optString("counts") == "split" }.map { it.getString("id") }.toSet(),
            groups = answers.rowsOf("groups").map { it.getString("group") to it.getString("member") }.toSet(),
            maintainer = data.optional("maintainer"))
        val rows = i.getJSONObject("switches")
        val switches = rows.keys().asSequence().associateWith { key ->
            rows.rowsOf(key).map { CountedSwitch(it.getString("id"), it.optional("front"), it.getLong("at")) }
        }
        return draft.batch(model, RemapPreview(i.getJSONObject("preview"), switches, ticks = draft.archive), next)
    }

    @Test fun refusedPreviewCannotAllocateAnOp() {
        val preview = RemapPreview(JSONObject().put("settled", false), emptyMap())
        assertFalse(preview.settled)
        val m = Member("a", "A", null, null, "", emptyList(), null, false)
        val model = Model(listOf(m), emptyList(), emptyMap(), emptyList(), null, emptyList())
        val draft = RemapDraft("r", changes = listOf(RemapChange("e", listOf("a"), ChangeMode.ended)))
        assertThrows(IllegalArgumentException::class.java) { draft.batch(model, preview) { error("allocated") } }
        val many = draft.copy(groups = (0..5000).map { "g$it" to "a" }.toSet())
        val big = runCatching { many.batch(model, RemapPreview(JSONObject(), emptyMap())) { "op" } }
        assertEquals(RemapDraft.TOO_BIG, big.exceptionOrNull()?.message)
        val members = List(501) { m.copy(id = it.toString()) }
        val system = Model(members, emptyList(), emptyMap(), emptyList(), null, emptyList())
        val full = draft.copy(changes = members.map { RemapChange(it.id, listOf(it.id), ChangeMode.ended) })
        assertEquals(RemapDraft.TOO_BIG, full.problem(system))
    }

    @Test fun nativePreviewSeesPrivateChatThroughBothHoldersAndChecksEveryFront() {
        val members = listOf("fox", "tiago", "wren", "ember").map {
            Member(it, it, null, null, "", emptyList(), null, false)
        }
        val model = Model(members, listOf(Group("s", "Garden", "subsystem", null, null)),
            mapOf("s" to setOf("wren")), emptyList(), null, emptyList(),
            spaces = listOf(ChatSpace("dm", "dm", "Chat")),
            channels = listOf(ChatChannel("c", "dm", "member_dm", "Private", null, listOf("fox", "outside"))),
            accountPrefs = AccountPrefs(memberSubsystems = mapOf("fox" to "s", "tiago" to "s")),
            namedFronts = NamedFronts("""{"layers":{},"fronts":{}}""", emptyList(), emptyMap(), emptyMap()))
        val draft = RemapDraft("r", "local", "fox",
            listOf(RemapChange("e", listOf("wren"), ChangeMode.replaced, listOf("ember"))), start = 100)
        val row = SwitchRow("one", "switch", 100, listOf(Entry("member", "wren", "front", true)), emptyList(), null, false)
        val ctx = RemapContext("acct", JSONObject(), mapOf("acct" to listOf(row),
            "other" to listOf(row.copy(id = "two", occurredAt = 120), row.copy(id = "gone", retracted = true))))
        val preview = ctx.preview(model, draft, 150)
        assertTrue(preview.settled)
        assertEquals(listOf("wren"), preview.archived)
        assertTrue(preview.result.rowsOf("gains").any { it.getString("what") == "private_chat" && it.getString("heir") == "ember" })
        assertTrue(preview.result.rowsOf("conflicts").any { it.optString("container") == "tiago" })
        assertEquals(listOf("acct", "other"), preview.countedSwitches(setOf("wren")).map { it.front })
        val keep = ctx.preview(model, draft.copy(archive = mapOf("wren" to false)), 150)
        assertFalse(keep.archives.single().getBoolean("ticked"))
    }

    @Test fun offlineBatchRefusesAsAUnitAndReversesWithoutLosingTheNewMember() {
        var serial = 0
        fun id() = uniffi.chorus_ffi.newId(1765000000000uL, ByteArray(10).also { it[9] = (++serial).toByte() })
        val account = id()
        val wren = Member(id(), "Wren", null, null, "", emptyList(), null, false)
        val ember = id()
        val model = Model(listOf(wren), emptyList(), emptyMap(), emptyList(), null, emptyList())
        val draft = RemapDraft(id(), changes = listOf(RemapChange(id(), listOf(wren.id), ChangeMode.replaced, listOf(ember))),
            newNames = mapOf(ember to "Ember"), start = 100)
        val preview = RemapContext(account, JSONObject()).preview(model, draft, 200)
        val ops = draft.batch(model, preview, ::id)
        val clock = """{"now":1765000000000,"tz_offset_min":480}"""
        fun batch(rows: List<RemapOp>) = JSONArray(rows.map { it.json(account) }).toString()
        uniffi.chorus_ffi.CoreReplica(id(), 1u).use { r ->
            val invalid = ops + ops.first()
            assertTrue(runCatching { r.createBatch(batch(invalid), clock) }.isFailure)
            assertEquals(0uL, r.pendingCount())
            r.createBatch(batch(ops), clock)
            fun record() = JSONObject(r.remaps(account)).rowsOf("remaps").single()
            assertEquals(ops.dropLast(1).map { it.id }, record().idsOf("companion_ids"))
            assertEquals(listOf("member.create", "member.archive"), record().rowsOf("companions").map { it.getString("kind") })
            for (reverse in listOf(true, false)) {
                r.createBatch(batch(reverseRemap(draft.id, reverse, emptyList(), ::id)), clock)
                assertEquals(reverse, record().getBoolean("reversed"))
                assertTrue(JSONObject(r.projection()).getJSONObject("rows").getJSONObject("member").has(ember))
            }
            assertEquals(listOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), CapabilityAck.STATED_CAPS)
            r.setCaps(JSONArray(CapabilityAck.STATED_CAPS).toString())
            val hello = JSONObject(r.connect("""{"wall":1765000000000,"mono":null,"boot_id":null}""", "test"))
            val stated = hello.getJSONArray("caps")
            assertEquals(setOf("ident1", "ident2", "ident3", "ident4", "ident4m", "access1"), (0 until stated.length()).map { stated.getString(it) }.toSet())
        }
    }

    @Test fun projectedDmAndSharedSpaceCardsStayOutOfOurDirectoryAndPreview() {
        val projection = JSONObject("""{"rows":{
            "member":{
                "old":{"exists":true,"fields":{"name":"Legacy"}},
                "us":{"exists":true,"fields":{"name":"Wren","created_by_account_id":"ours"}},
                "dm":{"exists":true,"fields":{"name":"Rose","created_by_account_id":"friend"}},
                "shared":{"exists":true,"fields":{"name":"Mint","created_by_account_id":"friend"}},
                "gone":{"exists":true,"fields":{"deleted_at":42,"created_by_account_id":"friend"}},
                "retired":{"exists":true,"fields":{"deleted_at":42,"created_by_account_id":"ours"}}
            },
            "space":{
                "a":{"exists":true,"fields":{"kind":"dm","name":"Conversation"}},
                "b":{"exists":true,"fields":{"kind":"shared","name":"Garden"}}
            },
            "channel":{
                "c":{"exists":true,"fields":{"space_id":"a","kind":"member_dm","member_ids":["us","dm"]}},
                "d":{"exists":true,"fields":{"space_id":"b","kind":"member_dm","member_ids":["us","shared"]}}
            }
        }}""")
        val model = Model.parse(projection, "ours")
        assertEquals(setOf("old", "us", "dm", "shared"), model.members.map { it.id }.toSet())
        assertEquals(setOf("dm", "shared"), model.channels.flatMap { it.memberIds }.toSet() - "us")
        assertEquals(setOf("old", "us"), model.ownMemberIds)
        assertEquals(model.ownMemberIds, MemberOrdering.eligible(model.members, "ours").map { it.id }.toSet())
        val ctx = RemapContext("ours", JSONObject(), extra = remapExtras(projection, "ours"))
        assertEquals(setOf("old", "us", "retired"), ctx.memberConfig(model).keys().asSequence().toSet())
        val entry = RemapChange("e", listOf("us"), ChangeMode.replaced, listOf("old"))
        val draft = RemapDraft("r", "full", changes = listOf(entry))
        assertNull(draft.problem(model))
        for (card in listOf("dm", "shared")) {
            for (invalid in listOf(entry.copy(from = listOf(card)), entry.copy(to = listOf(card)))) {
                assertEquals(RemapDraft.CHANGED, draft.withChanges(listOf(invalid)).problem(model))
            }
        }
        val local = Model(model.members, listOf(Group("g", "Garden", "subsystem", null, null)),
            mapOf("g" to setOf("us", "dm", "shared")), emptyList(), null, emptyList(),
            accountPrefs = AccountPrefs(memberSubsystems = mapOf("old" to "g", "dm" to "g")), viewerAccountId = "ours")
        assertEquals(listOf("us"), draft.copy(scope = "local", root = "old").inside(local))
        assertEquals("Pick a subsystem.", draft.copy(scope = "local", root = "dm").problem(local))
    }

    @Test fun editsKeepSharedHeirsButRemoveUnusedNamesAndResetOnlyTemporaryInput() {
        val first = RemapChange("1", listOf("Wren"), ChangeMode.replaced, listOf("Ember"), pass = "Ember")
        val shared = first.withMode(ChangeMode.shared)
        assertEquals(first.to, shared.to)
        assertEquals("Ember", shared.pass)
        assertEquals("both", shared.past)
        assertEquals(listOf("keep" to "As recorded", "both" to "As Wren and Ember"), shared.pastChoices { it })
        assertEquals("heirs", shared.withMode(ChangeMode.recreated).past)
        assertNull(shared.withMode(ChangeMode.ended).pass)
        val other = first.copy(id = "2", from = listOf("Kai"))
        val draft = RemapDraft("r", changes = listOf(first, other), newNames = mapOf("Ember" to "Ember", "unused" to "Ash"))
        assertEquals(setOf("Ember"), draft.withChanges(listOf(other)).newNames.keys)
        assertTrue(draft.withChanges(listOf(other.withMode(ChangeMode.ended))).newNames.isEmpty())
        val session = RemapSession()
        session.exported = true
        session.input = "Unfinished"
        session.leaveHeirs()
        assertEquals("", session.input)
        assertTrue(session.exported)
        session.forgetDraft()
        assertFalse(session.exported)
    }

    @Test fun chatIsListedOncePerHeirAndReverseRechecksWhoWouldBecomeVisible() {
        fun gain(heir: String, via: String) = JSONObject().put("heir", heir).put("via", via).put("id", "chat")
        val rows = chatGains(listOf(gain("Ember", "Wren"), gain("Ember", "Kai"), gain("Ash", "Kai")))
        assertEquals("Wren", rows.getValue("Ember").single().getString("via"))
        assertEquals("Kai", rows.getValue("Ash").single().getString("via"))
        val row = JSONObject("""{"companions":[{"kind":"member.archive","entity_id":"w"}]}""")
        val wren = Member("w", "Wren", null, null, "", emptyList(), null, true)
        fun ask(m: Member) = reverseQuestion(row, Model(listOf(m), emptyList(), emptyMap(), emptyList(), null, emptyList()))
        val shown = ask(wren)
        assertEquals(listOf("w"), shown.defaults())
        val friends = ask(wren.copy(visibility = """{"mode":"friends"}"""))
        assertNotEquals(shown, friends)
        assertTrue(friends.defaults().isEmpty())
        assertNotEquals(shown, ask(wren.copy(archived = false)))
        row.put("reversed", true)
        assertNotEquals(shown, ask(wren))
    }

    @Test fun incompleteExportDocumentsAreRemovedEvenOnCancellation() = runBlocking {
        var removals = 0
        val copy = launch(start = CoroutineStart.UNDISPATCHED) {
            withExportDocument(false, { removals++ }) { awaitCancellation() }
        }
        copy.cancelAndJoin()
        assertEquals(1, removals)
        assertTrue(runCatching { withExportDocument(false, { removals++ }) { error("short write") } }.isFailure)
        assertEquals(2, removals)
        withExportDocument(false, { removals++ }) { }
        assertEquals(2, removals)
        // "Overwrite?" picked an older backup: it stays unless this export had begun to write it
        assertTrue(runCatching { withExportDocument(true, { removals++ }) { error("offline") } }.isFailure)
        assertEquals(2, removals)
        assertTrue(runCatching { withExportDocument(true, { removals++ }) { began -> began(); error("short write") } }.isFailure)
        assertEquals(3, removals)
    }

    @Test fun groupTicksTheLastPreviewNoLongerOffersAreNotWritten() {
        val members = listOf("wren", "ember").map { Member(it, it, null, null, "", emptyList(), null, false) }
        val model = Model(members, emptyList(), emptyMap(), emptyList(), null, emptyList())
        val draft = RemapDraft("r", changes = listOf(RemapChange("c", listOf("wren"), ChangeMode.replaced, listOf("ember"))),
            start = 1, groups = setOf("crew" to "ember", "old" to "ember"))
        val result = JSONObject().put("gains", JSONArray().put(JSONObject().put("what", "group").put("id", "crew").put("heir", "ember")))
        var n = 0
        val preview = RemapPreview(result, emptyMap())
        val ops = draft.offeredBy(preview).batch(model, preview) { "op${n++}" }
        assertEquals(listOf("crew"), ops.filter { it.kind == "group.add_member" }.map { it.entity })
    }

    @Test fun aDeletedMemberKeepsTheirNameInTheRemapList() {
        fun row(name: String, deleted: Boolean, by: String = "us") = JSONObject().put("exists", true).put("fields", JSONObject()
            .put("name", name).put("deleted_at", if (deleted) 5 else JSONObject.NULL).put("created_by_account_id", by))
        val p = JSONObject().put("rows", JSONObject().put("member", JSONObject()
            .put("a", row("Wren", true)).put("b", row("Ash", false))
            .put("c", row("Friend", true, "them"))))
        assertEquals(mapOf("a" to "Wren"), goneNames(p, "us"))
    }
}
