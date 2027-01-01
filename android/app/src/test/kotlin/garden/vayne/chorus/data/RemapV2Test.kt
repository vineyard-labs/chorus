package garden.vayne.chorus.data

import garden.vayne.chorus.ui.recordedLine
import garden.vayne.chorus.ui.reverseQuestion
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica

/** The remap sheet once the account has held review: what it would edit goes in the remap's plan (D-548, REMAP_SHEET §10). */
class RemapV2Test {
    private fun JSONObject.optional(key: String) = if (isNull(key)) null else getString(key)

    /** One case of `fixtures/remap_batch_v2/plan_v2.json`, as the sheet would write it. */
    private fun record(i: JSONObject, planMode: Boolean): List<RemapOp> {
        val data = i.getJSONObject("draft")
        val answers = i.getJSONObject("answers")
        val claims = i.getJSONObject("handles")
        val people = i.getJSONObject("members")
        val members = people.keys().asSequence().map { id ->
            val m = people.getJSONObject(id)
            Member(id, m.getString("name"), null, null, "", emptyList(), null, !m.getBoolean("active"), handles = claims.idsOf(id))
        }.toList()
        val model = Model(members, emptyList(), emptyMap(), emptyList(), null, emptyList())
        val changes = data.rowsOf("entries").map { c ->
            val to = c.idsOf("to")
            RemapChange(c.getString("id"), c.idsOf("from"), ChangeMode.valueOf(c.getString("mode")), to, c.getString("past"),
                if (c.optString("handles") == "pass") c.optional("pass_to") ?: to.first() else null)
        }
        val archive = answers.getJSONObject("archive")
        val draft = RemapDraft(i.getString("remap_id"), data.getString("scope"), data.optional("root"), changes,
            data.rowsOf("new_members").associate { it.getString("id") to it.getString("name") },
            data.getLong("effective_at"), if (data.isNull("until_at")) null else data.getLong("until_at"),
            archive.keys().asSequence().associateWith { archive.getBoolean(it) },
            trash = answers.idsOf("trash").toSet(),
            split = data.rowsOf("entries").filter { it.optString("counts") == "split" }.map { it.getString("id") }.toSet(),
            groups = answers.rowsOf("groups").map { it.getString("group") to it.getString("member") }.toSet(),
            maintainer = data.optional("maintainer"))
        val rows = i.getJSONObject("switches")
        val switches = rows.keys().asSequence().associateWith { key ->
            rows.rowsOf(key).map { CountedSwitch(it.getString("id"), it.optional("front"), it.getLong("at")) }
        }.toMutableMap()
        i.optJSONObject("repeat")?.getJSONObject("switches")?.let { r ->
            switches[r.getString("member")] = switches[r.getString("member")].orEmpty() + (1..r.getInt("count")).map { n ->
                CountedSwitch("s%05d".format(n).padEnd(r.getInt("id_length"), 'x'), null, r.getLong("at") + n - 1)
            }
        }
        val ids = i.idsOf("op_ids").iterator()
        return draft.batch(model, RemapPreview(i.getJSONObject("preview"), switches, ticks = draft.archive), planMode, ids::next)
    }

    @Test fun android_remap_v2_plan_fixture_conformance() {
        val cases = JSONObject(File(System.getProperty("chorus.fixtures"), "remap_batch_v2/plan_v2.json").readText()).rowsOf("cases")
        assertTrue(cases.size >= 11)
        cases.forEach { case ->
            val name = case.getString("name")
            val input = case.getJSONObject("input")
            val expect = case.getJSONObject("expect")
            val result = runCatching { record(input, input.getBoolean("plan_mode")) }
            when {
                expect.has("error") -> assertEquals(name,
                    expect.getString("error").let { if (it == "STALE") RemapDraft.CHANGED else it }, result.exceptionOrNull()?.message)
                expect.has("sizes") -> {
                    val plan = result.getOrThrow().single().payload.getJSONObject("plan")
                    for (part in listOf("edits", "trash")) {
                        assertEquals("$name: $part", expect.getJSONObject("sizes").getInt(part), plan.getJSONArray(part).length())
                    }
                }
                else -> {
                    val actual = JSONArray(result.getOrThrow().map { it.json(input.getString("account_id")) })
                    assertTrue("$name: $actual", expect.getJSONArray("ops").similar(actual))
                }
            }
        }
    }

    /** With the plan mode off, every v2 case is written as step 1 writes it, whether or not it says so. */
    @Test fun withoutHeldReviewNothingIsAPlan() {
        assertFalse(remapPlanMode(null, false))
        assertFalse(remapPlanMode(JSONObject().put("on", false), false))
        assertTrue("the server takes it already, and this device is about to", remapPlanMode(JSONObject().put("on", false), true))
        val cases = JSONObject(File(System.getProperty("chorus.fixtures"), "remap_batch_v2/plan_v2.json").readText()).rowsOf("cases")
        val everything = cases.first { it.getString("name") == "everything at once" }.getJSONObject("input")
        val same = cases.first { it.getString("name") == "the same without a plan" }.getJSONObject("expect").getJSONArray("ops")
        assertTrue(same.similar(JSONArray(record(everything, false).map { it.json("acct") })))
    }

    @Test fun offlineSaysWhatHappensLaterOnlyWhenThereIsAPlan() {
        assertEquals("Remap recorded.", recordedLine(connected = true, plan = true))
        assertEquals("Remap recorded on this device. Your other devices get it when you're online.", recordedLine(connected = false, plan = false))
        assertEquals("Remap recorded on this device. Its archives, handles and moves to Trash happen when you're online.",
            recordedLine(connected = false, plan = true))
    }

    private var serial = 0
    private fun id() = uniffi.chorus_ffi.newId(1765000000000uL, ByteArray(10).also { it[9] = (++serial).toByte() })

    private fun welcome(epoch: String, caps: List<String>) = JSONObject(ReplicaKit.welcome(epoch, false, listOf("account:${ReplicaKit.ME}")))
        .put("enabled_caps", JSONArray(caps)).toString()

    /** What a phone that was online with [caps] finds when it starts again without a connection. */
    private fun coldStart(caps: List<String>, use: (CoreReplica) -> Unit) {
        val scope = "account:${ReplicaKit.ME}"
        val saved = CoreReplica.restoreRecords(ReplicaKit.DEVICE, ReplicaKit.NODE, ReplicaKit.meta(cursors = mapOf(scope to 0)), "[]", "").use { r ->
            r.setCaps(JSONArray(caps).toString())
            r.connect(ReplicaKit.CLOCK, "tok")
            r.onFrameRecords(welcome("e1", caps), 5_000)
            JSONObject(r.takeRecordChanges()).getString("meta_json")
        }
        CoreReplica.restoreRecords(ReplicaKit.DEVICE, ReplicaKit.NODE, saved, "[]", "").use(use)
    }

    @Test fun cold_offline_start_writes_v2() {
        val wren = Member(id(), "Wren", null, null, "", emptyList(), null, false)
        val ember = id()
        val model = Model(listOf(wren), emptyList(), emptyMap(), emptyList(), null, emptyList())
        val draft = RemapDraft(id(), changes = listOf(RemapChange(id(), listOf(wren.id), ChangeMode.replaced, listOf(ember))),
            newNames = mapOf(ember to "Ember"), start = 100)
        val preview = RemapContext(ReplicaKit.ME, JSONObject()).preview(model, draft, 200)
        // the server's word lives in memory only: at a cold start nothing says ident3 may be written
        val granted = CapabilityAck().mayWrite("ident3", "https://chorus", ReplicaKit.ME)
        assertFalse(granted)
        for ((caps, kinds) in listOf(listOf("ident2", "ident3") to listOf("member.create", "remap.create"),
            listOf("ident2") to listOf("member.create", "member.archive", "remap.create"))) coldStart(caps) { r ->
            val ops = draft.batch(model, preview, remapPlanMode(JSONObject(r.heldView()), granted), ::id)
            assertEquals("$caps", kinds, ops.map { it.kind })
            assertEquals("$caps", "ident3" in caps, ops.last().payload.has("plan"))
            r.createBatch(JSONArray(ops.map { it.json(ReplicaKit.ME) }).toString(), """{"now":1765000000000,"tz_offset_min":0}""")
            assertEquals("core takes it: $caps", kinds.size.toULong(), r.pendingCount())
        }
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile).resolve("kotlin/garden/vayne/chorus")
        val sheet = src.resolve("ui/RemapSheet.kt").readText()
        assertTrue("the sheet asks core and the grant, by the one rule", sheet.contains("remapPlanMode(") && sheet.contains("chorus.heldView()"))
        val asking = src.walkTopDown().filter { it.extension == "kt" && it.readText().contains("\"ident3\"") }.map { it.name }.toList()
        assertEquals("stated in one place, asked in the other", listOf("CapabilityAck.kt", "RemapSheet.kt"), asking.sorted())
    }

    @Test fun android_remap_list_reverse_and_waiting_v2() {
        assertNull(waitingRemapsLine(0))
        assertEquals("1 remap is waiting for you", waitingRemapsLine(1))
        assertEquals("3 remaps are waiting for you", waitingRemapsLine(3))
        assertEquals(0, waitingRemaps(null))
        assertEquals(2, waitingRemaps(JSONObject().put("waiting_remaps", 2)))

        // what stands there with no remaps: never a promise that nothing waits while core can't know
        assertEquals("No remaps yet", emptyRemaps(null))
        assertEquals("No remaps yet", emptyRemaps(JSONObject().put("on", true).put("checking", false)))
        assertEquals("Checking held changes. Some may not be listed yet.", emptyRemaps(JSONObject().put("on", true).put("checking", true)))
        assertNull(emptyRemaps(JSONObject().put("on", true).put("checking", true).put("waiting_remaps", 1)))
        val list = File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile!!.resolve("kotlin/garden/vayne/chorus/ui/RemapList.kt").readText()
        assertTrue("going offline brings no new model, only a new status; nor does the server taking what was sent, only upToDate",
            list.contains("LaunchedEffect(model, creating, reversing, status, upToDate)"))

        fun edit(kind: String, entity: String?) = JSONObject().put("kind", kind).put("entity_id", entity)
        fun row(edits: List<JSONObject>, unpacked: String = "[]", trash: List<String> = emptyList()) = JSONObject()
            .put("id", "r").put("plan", JSONObject().put("edits", JSONArray(edits)).put("trash", JSONArray(trash)))
            .put("unpacked", JSONArray(unpacked))
        val archive = listOf(edit("member.archive", "w"), edit("member.archive", "k"), edit("handle.move", null))
        val done = """[{"part":"edits","outcomes":[{"result":"refused","why":"deleted","indexes":[1]}]}]"""

        // the pill: only while the server has made nothing of a plan it is going to make
        assertTrue(waitsForEdits(row(archive)))
        assertTrue(waitsForEdits(row(emptyList(), trash = listOf("s1"))))
        assertFalse("nothing to make", waitsForEdits(row(emptyList())))
        assertFalse("made", waitsForEdits(row(archive, done)))
        assertFalse("a reversed one is never made", waitsForEdits(row(archive).put("reversed", true)))
        assertFalse("v1", waitsForEdits(JSONObject().put("id", "r")))

        // Reverse: what the plan really did, no more
        val people = listOf("w", "k").map { Member(it, it, null, null, "", emptyList(), null, true) }
        val model = Model(people, emptyList(), emptyMap(), emptyList(), null, emptyList())
        fun ask(r: JSONObject) = reverseQuestion(r, model)
        assertEquals(emptyList<Member>(), ask(row(archive)).archived)
        assertFalse(ask(row(archive)).passed)
        assertEquals("k was deleted: not archived by it", listOf("w"), ask(row(archive, done)).archived.map { it.id })
        assertTrue(ask(row(archive, done)).passed)
        val superseded = """[{"part":"edits","outcomes":[{"result":"superseded","indexes":[0,2]}]}]"""
        assertEquals(listOf("k"), ask(row(archive, superseded)).archived.map { it.id })
        assertFalse(ask(row(archive, superseded)).passed)
        val trashOnly = """[{"part":"trash","outcomes":[]}]"""
        assertEquals("only the switches moved so far", emptyList<Member>(), ask(row(archive, trashOnly)).archived)
        // without a plan as before
        val v1 = JSONObject("""{"companions":[{"kind":"member.archive","entity_id":"w"},{"kind":"member.set","entity_id":"w"}]}""")
        assertEquals(listOf("w"), ask(v1).archived.map { it.id })
        assertTrue(ask(v1).passed)
    }
}
