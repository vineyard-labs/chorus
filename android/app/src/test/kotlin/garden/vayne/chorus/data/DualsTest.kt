package garden.vayne.chorus.data

import garden.vayne.chorus.data.DualEdit.Change
import garden.vayne.chorus.data.DualEdit.Draft
import garden.vayne.chorus.data.Duals.End
import garden.vayne.chorus.data.LineageFixture.Change as Remapped
import garden.vayne.chorus.data.LineageFixture.DAY
import garden.vayne.chorus.data.LineageFixture.DEC1
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.Op
import garden.vayne.chorus.data.LineageFixture.Remap
import garden.vayne.chorus.data.LineageFixture.ash
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
import garden.vayne.chorus.data.LineageFixture.kit
import garden.vayne.chorus.data.LineageFixture.moss
import garden.vayne.chorus.data.LineageFixture.nameOf
import garden.vayne.chorus.data.LineageFixture.projected
import garden.vayne.chorus.data.LineageFixture.remap
import garden.vayne.chorus.data.LineageFixture.wren
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.CoreReplica
import uniffi.chorus_ffi.dualTemplate
import uniffi.chorus_ffi.identityShown

/** Duals (IDENTITY §5.4.1, slice D1c; web: duals.test.ts, one to one): the reader over real
 * projections, the ops the sheet writes put through the real core, and the guard that nothing else
 * reads Dual rows (D-443). */
class DualsTest {
    private val day0 = DEC1 - 20 * DAY
    private fun rowId(n: Int) = "0192f8c2-0000-7000-9000-${n.toString(16).padStart(12, '0')}"
    private val template = DualEdit.Template.parse(dualTemplate(ME))
    private fun typeOps() = template.patches.mapIndexed { i, p -> Op(day0 + i, "reltype.set", template.id, p) }
    private fun ends(ids: List<String>) = JSONArray(ids.map { JSONObject().put("role", "peer").put("kind", "member").put("id", it) })
    private fun dualRow(n: Int, ends: List<String>, more: JSONObject.() -> Unit = {}) = Op(day0 + 10 + n, "relationship.set", rowId(n),
        JSONObject().put("form", "v2").put("type_id", template.id).put("ends", ends(ends)).put("visibility", JSONObject().put("mode", "private")).apply(more))
    private fun front(vararg ids: String) = Op(NOW - 1000, "front.switch", rowId(900), JSONObject().put("entries", JSONArray(ids.mapIndexed { i, id ->
        JSONObject().put("subject_type", "member").put("subject_id", id).put("level", "front").put("is_primary", i == 0) })))

    private val everyone = listOf(wren, ember, ash, kit, moss, kai)
    private fun model(more: List<Op>, remaps: List<Remap> = emptyList(), now: Long = NOW) = Model.parse(projected(remaps, typeOps() + more), ME, now = now)
    private fun bind(more: List<Op>, remaps: List<Remap> = emptyList()): Duals = model(more, remaps).duals!!
    private fun list(d: Duals, ids: List<String> = everyone) = d.list(ids) { it }.map(::nameOf)
    private fun named(ids: List<String>) = ids.map(::nameOf)
    private fun entry(id: String) = Entry("member", id, "front", false)

    // ── who a list and a front show ──

    @Test fun noDualsNothingToReadAndCoreIsNeverAsked() {
        val never = { _: String, _: String, _: Long -> error("core was asked") }
        val pair = listOf(Op(day0, "reltype.set", rowId(500), JSONObject().put("name", "Friend").put("is_symmetric", true)),
            Op(day0 + 1, "relationship.set", rowId(501), JSONObject().put("from_member_id", wren).put("to_kind", "member").put("to_id", kai).put("type_id", rowId(500))))
        for (p in listOf(projected(emptyList()), projected(emptyList(), pair), projected(emptyList(), typeOps()),
            projected(emptyList(), typeOps() + dualRow(1, listOf(wren, ember)) + Op(NOW, "relationship.delete", rowId(1), JSONObject()))))
            assertNull(Duals.of(p, ME, NOW, null, null, never))
        assertNull(Model.parse(projected(emptyList()), ME, now = NOW).duals)
    }

    @Test fun aPairTheUsualOneElseWhoeverFrontsAndTheOtherBesideThem() {
        val quiet = bind(listOf(dualRow(1, listOf(wren, ember))))
        assertEquals(listOf("Wren", "Ash", "Kit", "Moss", "Kai"), list(quiet))
        assertEquals(listOf(listOf("Ember"), listOf("Wren"), emptyList()), listOf(wren, ember, kai).map { named(quiet.swaps(it)) })
        val away = bind(listOf(dualRow(1, listOf(wren, ember)), front(ember)))
        assertEquals(listOf("Ember", "Ash", "Kit", "Moss", "Kai"), list(away))
        assertEquals(listOf("Wren"), named(away.swaps(ember)))
        assertEquals(listOf(entry(ember)), away.front(ME, listOf(entry(ember))))
        assertEquals(emptyList<String>(), away.frontSwaps(ME, ember)) // nobody rests on the front itself
    }

    @Test fun bothOnTheFrontOneShowsTheOtherOpensBesideThemAwayIsNeither() {
        val d = bind(listOf(dualRow(1, listOf(wren, ember)), front(ember, wren, kai)))
        val here = listOf(ember, wren, kai).map(::entry)
        assertEquals(listOf("Ember", "Kai"), d.front(ME, here).map { nameOf(it.subjectId) })
        assertEquals(listOf(listOf("Wren"), emptyList(), emptyList()), listOf(ember, wren, kai).map { named(d.frontSwaps(ME, it)) })
        assertSame(here, d.front("another", here))
        assertEquals(listOf("Ash", "Kit", "Moss"), d.away(everyone, here) { it }.map(::nameOf))
        // the other half is not "away" while their alternate is here
        assertEquals(listOf(kai), bind(listOf(dualRow(1, listOf(wren, ember)), front(ember))).away(listOf(wren, kai), listOf(entry(ember))) { it })
    }

    @Test fun aListThatHoldsOnlyTheRestingOneStillShowsThem() {
        val d = bind(listOf(dualRow(1, listOf(wren, ember))))
        assertEquals(listOf("Ember", "Kai"), list(d, listOf(ember, kai)))
        assertEquals(listOf("Kai", "Wren"), list(d, listOf(ember, kai, wren)))
    }

    @Test fun aTripleAndTwoRowsThatOverlapAreOneDual() {
        val triple = bind(listOf(dualRow(1, listOf(wren, ember, ash))))
        assertEquals(listOf("Wren", "Kit", "Moss", "Kai"), list(triple))
        assertEquals(listOf("Ember", "Ash"), named(triple.swaps(wren)))
        val both = bind(listOf(dualRow(1, listOf(wren, ember)), dualRow(2, listOf(ember, ash))))
        assertEquals(listOf("Wren", "Kit", "Moss", "Kai"), list(both))
        assertEquals(1, both.live.size)
        assertEquals(listOf(rowId(1), rowId(2)), both.live[0].rows.map { it.id })
        assertEquals(listOf("Wren", "Ember", "Ash"), named(both.live[0].members))
    }

    @Test fun turnedOffForOneDualEveryoneShowsAndItIsStillTheirDual() {
        val d = bind(listOf(dualRow(1, listOf(wren, ember)) { put("one_shown", "off") }, front(ember, wren)))
        assertEquals(6, list(d).size)
        assertEquals(2, d.front(ME, listOf(entry(ember), entry(wren))).size)
        assertEquals(emptyList<String>(), d.swaps(wren))
        assertEquals(listOf("Wren", "Ember"), named(d.of(ember)[0].members))
    }

    @Test fun anArchivedHalfTheOtherShowsAloneAndTheDualIsStillOnTheProfile() {
        val d = bind(listOf(dualRow(1, listOf(wren, ember)), Op(NOW - 5, "member.archive", wren, JSONObject())))
        assertEquals(listOf("Ember", "Kai"), list(d, listOf(ember, kai)))
        assertEquals(emptyList<String>(), d.swaps(ember))
        assertEquals(listOf(End(wren, emptyList()), End(ember, listOf(ember))), d.of(ember).single().ends)
        assertEquals(listOf(ember), d.of(ember).single().members)
        assertEquals(1, d.of(wren).size)
        assertEquals("Archived", Duals.endNote(d.of(ember)[0].ends[0], ::nameOf) { it == wren })
    }

    @Test fun aRemappedHalfTheHeirIsTheAlternateAndAFrontStillNamingTheOldIdRestsToo() {
        val d = bind(listOf(dualRow(1, listOf(wren, kai)), front(wren, kai)), listOf(remap("replaced", wren, ember)))
        assertEquals(listOf(End(wren, listOf(ember)), End(kai, listOf(kai))), d.live[0].ends)
        assertEquals(listOf("Kai"), named(d.swaps(ember)))
        assertEquals(listOf(entry(wren)), d.front(ME, listOf(entry(wren), entry(kai))))
        assertEquals(listOf(kai), d.frontSwaps(ME, wren))
        assertEquals(1, d.of(ember).size)
        assertEquals("recorded as Wren", Duals.endNote(d.live[0].ends[0], ::nameOf) { false })
    }

    @Test fun twoHeirsOfOneHalfBothShowBesideTheSameAlternate() { // D-532
        val d = bind(listOf(dualRow(1, listOf(wren, kai))), listOf(Remap(Remapped(listOf(wren), listOf(ember, ash), "recreated"))))
        assertEquals(listOf("Ember", "Ash", "Moss"), list(d, listOf(ember, ash, kai, moss)))
        assertEquals(listOf(listOf("Kai"), listOf("Kai")), listOf(ember, ash).map { named(d.swaps(it)) })
        assertEquals(End(wren, listOf(ember, ash)), d.live[0].ends[0])
    }

    @Test fun theAnswerIsBoundOnceAndChangesByItselfWhenADualStartsOrEnds() {
        val p = projected(emptyList(), typeOps() + dualRow(1, listOf(wren, ember)) { put("since_at", NOW + 50) } +
            dualRow(2, listOf(kai, moss)) { put("until_at", NOW + 90) })
        var asked = 0
        val ask = { a: String, b: String, c: Long -> asked++; identityShown(a, b, c) }
        val one = Duals.of(p, ME, NOW, null, null, ask)!!
        assertSame(one, Duals.of(JSONObject(p.toString()), ME, NOW + 1, null, one, ask))
        assertEquals(1, asked)
        assertEquals(Triple(NOW + 50, emptyList<String>(), listOf("Moss")), Triple(one.until, named(one.swaps(wren)), named(one.swaps(kai))))
        val two = Duals.of(p, ME, NOW + 50, null, one, ask)!!
        assertEquals(NOW + 90 to listOf("Ember"), two.until to named(two.swaps(wren)))
        assertEquals(1, Duals.of(p, ME, NOW + 90, null, two, ask)!!.past(kai).size)
    }

    @Test fun restingAlternateRemainsInFilteredListsButNotAwayWhileItsPeerIsHere() {
        val m = model(listOf(dualRow(1, listOf(wren, ember)), front(wren)))
        val only = listOf(m.member(ember)!!)
        assertEquals(only, m.listed(only))
        assertEquals(only, MemberDirectory.shown(m, only, false))
        assertEquals(5, MemberDirectory.counts(m, ME).all)
        assertFalse(FrontScene.shown(m, ME, m.current, ME).away.any { it.id == ember })
    }

    @Test fun aDualCountsOnceWhereItsListShowsOneRow() {
        val m = model(listOf(dualRow(1, listOf(wren, ember, ash)), front(ember, wren, kai)))
        assertEquals(MemberDirectory.Counts(4, 2, 0), MemberDirectory.counts(m, ME))
        assertEquals(2, FrontScene.shown(m, ME, m.current, ME).nested.sumOf { it.entries.size })
        assertEquals(3, FrontScene.build(m, ME, m.current, ME).nested.sumOf { it.entries.size }) // the switcher's: who is really on it
    }

    // ── what the sheet writes ──

    private var n = 0
    private fun writer(hasType: Boolean) = DualEdit.Writer(ME, template, hasType) { "0192f8c2-0000-7000-a000-${(++n).toString(16).padStart(12, '0')}" }
    private fun draft(from: List<Duals.Dual> = emptyList(), ends: List<String>, since: Long? = null, at: Long = NOW, share: DualEdit.Share? = null) =
        Draft(from, ends, since, at, share)
    private fun replica(more: List<Op>, remaps: List<Remap> = emptyList()): CoreReplica = CoreReplica.restore("d1", 10u,
        JSONObject().put("epoch", "e1").put("scopes", JSONArray(listOf("account:$ME"))).put("cursors", JSONObject()).put("account", ME).toString(),
        LineageFixture.ops(remaps, more), "")
    private fun latest(r: CoreReplica, at: Long = NOW): Duals? = Model.parse(JSONObject(r.projection()), ME, now = at).duals
    /** Through the real core, as one batch: refused if any op is not valid. */
    private fun apply(r: CoreReplica, ops: List<DualOp>, at: Long = NOW): Duals? {
        r.createBatch(JSONArray(ops.map { it.json(ME) }).toString(), JSONObject().put("now", at).put("tz_offset_min", 0).toString())
        return latest(r, at + 1)
    }
    private fun kinds(ops: List<DualOp>) = ops.map { it.kind to it.payload.keys().asSequence().sorted().joinToString(",") }

    @Test fun legacySuccessorStaysListedAndRemovableInsideOneUnit() {
        val type = rowId(500)
        val id = rowId(501)
        val r = replica(listOf(Op(day0, "reltype.set", type, JSONObject().put("name", "Friend").put("is_symmetric", true)),
            Op(day0 + 1, "relationship.set", id, JSONObject().put("from_member_id", wren).put("to_kind", "member")
                .put("to_id", kai).put("type_id", type).put("visibility", JSONObject().put("mode", "private")))))
        val before = Model.parse(JSONObject(r.projection()), ME, now = NOW)
        val original = RelationMore.fields(before.identityProjection, id)!!
        val patch = JSONObject().put("certain", false).put("see", JSONObject.NULL)
        var n = 810
        val ops = RelationMore.plan(id, original, patch, true, NOW, null) { rowId(n++) }
        assertEquals(3, ops.size)
        assertEquals(ops[1].entity, ops[2].entity)
        RelationMore.write(r, ops, ME, JSONObject().put("now", NOW).put("tz_offset_min", 0).toString())
        val after = Model.parse(JSONObject(r.projection()), ME, now = NOW + 1)
        val pairs = RelationMore.pairs(after, wren, NOW + 1)
        assertEquals(id, pairs.single { it.ended }.id)
        assertEquals(ops.last().entity, pairs.single { !it.ended && it.uncertain }.id)
        assertEquals(1, ProfilePresentation.counts(after, wren).relationships)
        val next = RelationMore.fields(after.identityProjection, ops.last().entity!!)!!
        assertTrue(next.has("see") && next.isNull("see"))
        assertEquals(NOW, next.getLong("since_at"))
        val successor = ops.last().entity!!
        val stored = JSONObject(r.takeRecordChanges()).getJSONArray("ops")
        val unit = JSONArray(ops.map { it.id }).toString()
        for (i in 0 until stored.length()) {
            val item = stored.getJSONObject(i)
            if (ops.any { it.id == item.getString("id") })
                assertEquals(unit, JSONObject(item.getString("json")).getJSONArray("unit").toString())
        }
        for (member in listOf(wren, kai)) {
            assertEquals(successor, LocalRelationships.rows(after, member).single().id)
            assertEquals(successor, LocalRelationships.forMember(after, member).single().id)
        }
        apply(r, listOf(DualOp(rowId(n++), "relationship.delete", successor, JSONObject())), NOW + 2)
        assertTrue(LocalRelationships.rows(Model.parse(JSONObject(r.projection()), ME, now = NOW + 3), wren).isEmpty())
    }

    @Test fun oversizedRelationshipUnitsShowTheCatalogueSentenceAndLeaveTheReplicaUntouched() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, kai)))
        val before = r.projection()
        val clock = JSONObject().put("now", NOW).put("tz_offset_min", 0).toString()
        // Exercise both too_large errors through UniFFI: one oversized payload and
        // a group of individually valid payloads that cannot travel together.
        for ((count, kib) in listOf(1 to 300, 32 to 220)) {
            val note = "x".repeat(kib * 1024)
            val ops = listOf(DualOp(rowId(880), "relationship.set", rowId(1), JSONObject().put("until_at", NOW))) +
                List(count) { i ->
                    val payload = dualRow(2, listOf(wren, kai)).payload
                        .put("supersedes", rowId(1)).put("note", note)
                    DualOp(rowId(881 + i), "relationship.set", rowId(100 + i), payload)
                }
            val failure = runCatching { RelationMore.write(r, ops, ME, clock) }.exceptionOrNull()
            assertEquals("This change is too large to send in one piece. Make the text in it shorter and try again.",
                failure?.message)
            assertEquals(before, r.projection())
        }
    }

    @Test fun refusedRelationshipUnitDoesNotChangeTheReplica() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, kai)))
        val before = r.projection()
        val ops = listOf(DualOp(rowId(880), "relationship.set", rowId(1), JSONObject().put("until_at", NOW)),
            DualOp(rowId(881), "relationship.set", rowId(2), JSONObject().put("supersedes", rowId(1)).put("priority", 3000)))
        val failure = runCatching {
            RelationMore.write(r, ops, ME, JSONObject().put("now", NOW).put("tz_offset_min", 0).toString())
        }.exceptionOrNull()
        assertEquals("Could not save that. Try again.", failure?.message)
        assertEquals(before, r.projection())
    }

    @Test fun advancedAndProfileShareLineageAndEndedRows() {
        val id = rowId(510)
        val m = model(listOf(Op(day0 + 3, "relationship.set", id, JSONObject().put("from_member_id", wren)
            .put("to_kind", "member").put("to_id", kai).put("type_id", template.id))),
            listOf(remap("replaced", wren, ember)))
        assertEquals(listOf(id), LocalRelationships.rows(m, ember).map { it.id })
        assertEquals(listOf(id), RelationMore.pairs(m, ember, NOW).map { it.id })
        assertTrue(LocalRelationships.rows(m, wren).isEmpty())
    }

    @Test fun replacementSharesItsConditionalAndClearedFieldsWithTheSummary() {
        val condition = RelationMore.time("08:00", "17:00", listOf(1))
        val model = model(listOf(dualRow(1, listOf(wren, ember)) {
            put("condition", condition).put("see", JSONObject.NULL).put("act", "off")
        }))
        val dual = model.duals!!.of(wren).single()
        val d = draft(listOf(dual), listOf(wren, ember, kai))
        val written = DualEdit.write(writer(true), d).last().payload
        assertTrue(written.has("see") && written.isNull("see"))
        assertEquals(condition.toString(), written.getJSONObject("condition").toString())
        val shown = DualEdit.summary(model.identityProjection, template.id, d).second
        assertEquals(written.toString(), shown.toString())
        val summary = RelationMore.preview(model, ME, "draft", shown, NOW, dual = true)
        assertTrue(dual.members.contains(ember))
        assertTrue(summary.toString(), summary.none { it.contains("The same goes between") })
        val none = JSONObject(shown.toString()).apply {
            remove("condition")
            for (key in RelationMore.effects.keys) put(key, JSONObject.NULL)
        }
        val quiet = RelationMore.preview(model, ME, "draft", none, NOW, dual = true)
        assertTrue(quiet.toString(), quiet.first().startsWith("Name only."))
        assertTrue(summary.toString(), summary.any { it.contains("weren't fully checked") })
    }

    @Test fun dualSummaryAndRowMoreUseCoreBeforeAndAfterAnOverrideReset() {
        val pair = listOf(wren, ember)
        val draft = JSONObject().put("type_id", template.id).put("ends", ends(pair))
        val first = Model.parse(projected(emptyList()), ME, now = NOW)
        val defaults = RelationMore.preview(first, ME, "draft", draft, NOW, dual = true)
        assertTrue(defaults.toString(), defaults.any { "private chats" in it })
        val r = replica(typeOps() + dualRow(1, pair) { put("see", "off") })
        val model = Model.parse(JSONObject(r.projection()), ME, now = NOW)
        val fields = RelationMore.fields(model.identityProjection, rowId(1))!!
        val patch = JSONObject().put("see", "inherit").put("certain", false)
            .put("condition", RelationMore.time("08:00", "09:30", listOf(1, 2)))
        val preview = RelationMore.preview(model, ME, rowId(1), RelationMore.merged(fields, patch), NOW)
        assertTrue(preview.toString(), preview.any { it.startsWith("Marked uncertain") })
        assertTrue(preview.toString(), preview.any { "weren't fully checked" in it })
        var n = 800
        apply(r, RelationMore.plan(rowId(1), fields, patch, false, NOW, null) { rowId(n++) })
        val changed = RelationMore.fields(JSONObject(r.projection()), rowId(1))!!
        assertEquals("inherit", changed.getString("see"))
        val note = PostCompose.payload(model, ME, "note", wren, "Changed.", "", "", "private", "", "")
        val ops = RelationMore.plan(rowId(1), changed, JSONObject().put("certain", true), true, NOW + 1, note) { rowId(n++) }
        RelationMore.write(r, ops, ME, JSONObject().put("now", NOW + 1).put("tz_offset_min", 0).toString())
        val stored = JSONObject(r.takeRecordChanges()).getJSONArray("ops")
        val byId = (0 until stored.length()).associate { index ->
            val entry = stored.getJSONObject(index)
            entry.getString("id") to JSONObject(entry.getString("json"))
        }
        for (op in ops) assertEquals(JSONArray(ops.map { it.id }).toString(), byId.getValue(op.id).getJSONArray("unit").toString())
        val saved = JSONObject(r.projection())
        assertEquals(NOW + 1, RelationMore.fields(saved, rowId(1))!!.getLong("until_at"))
        assertEquals(rowId(1), RelationMore.fields(saved, ops[1].entity!!)!!.getString("supersedes"))
        assertEquals("private", ops.last().payload.getJSONObject("visibility").getString("mode"))
    }

    @Test fun aNewDualTheTypeTheFirstTimeOneV2RowEvenForTwoAndTheSharedSubsystemTogether() {
        val g = rowId(800)
        val r = replica(listOf(Op(day0, "group.create", g, JSONObject().put("name", "Garden").put("kind", "subsystem")),
            Op(day0 + 1, "pref.set", rowId(801), JSONObject().put("device", "").put("key", "member_subsystem:$wren").put("value", g))))
        val ops = DualEdit.write(writer(false), draft(ends = listOf(wren, ember), since = DEC1, share = DualEdit.Share(g, listOf(ember))))
        assertEquals(listOf("reltype.set", "reltype.set", "relationship.set", "pref.set"), ops.map { it.kind })
        val row = ops[2].payload
        assertEquals("ends,form,since_at,type_id,visibility", row.keys().asSequence().sorted().joinToString(","))
        assertEquals(listOf("v2", template.id, DEC1, "private"), listOf(row.get("form"), row.get("type_id"), row.getLong("since_at"), row.getJSONObject("visibility").getString("mode")))
        assertEquals(ends(listOf(wren, ember)).toString(), row.getJSONArray("ends").toString())
        val d = apply(r, ops)!!
        assertEquals(listOf("Wren", "Ash", "Kit", "Moss", "Kai"), list(d))
        assertEquals(listOf(Duals.With(End(ember, listOf(ember)), DEC1)), d.with(d.live[0], wren))
        assertEquals(g, Model.parse(JSONObject(r.projection()), ME, now = NOW).accountPrefs.memberSubsystems[ember])
        assertEquals(listOf("relationship.set"), DualEdit.write(writer(true), draft(ends = listOf(wren, ember))).map { it.kind })
    }

    @Test fun whoIsUsuallyShownIsAnEditInPlaceNothingChangedWritesNothing() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember, ash)) { put("since_at", day0) })
        val before = latest(r)!!.live
        assertEquals(emptyList<DualOp>(), DualEdit.write(writer(true), draft(before, listOf(wren, ember, ash))))
        val ops = DualEdit.write(writer(true), draft(before, listOf(ash, wren, ember)))
        assertEquals(listOf("relationship.set" to "ends"), kinds(ops))
        assertEquals(rowId(1), ops[0].entity)
        assertEquals(listOf("Ash", "Kit", "Moss", "Kai"), list(apply(r, ops)!!))
    }

    @Test fun addingSomeoneEndsTheOldRowAndStartsAFreshOneDatesArePerPerson() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) {
            put("since_at", day0); put("note", "twins"); put("one_shown", JSONObject().put("scopes", JSONArray(listOf("lists"))))
        })
        val from = latest(r)!!.live
        val ops = DualEdit.write(writer(true), draft(from, listOf(wren, ember, kai), at = DEC1))
        assertEquals(listOf("relationship.set" to "until_at", "relationship.set" to "ends,form,note,one_shown,since_at,supersedes,type_id,visibility"), kinds(ops))
        assertEquals(listOf<Any>(DEC1, rowId(1), "twins", "lists"), ops[1].payload.let { listOf(it.getLong("since_at"), it.getString("supersedes"), it.getString("note"),
            it.getJSONObject("one_shown").getJSONArray("scopes").getString(0)) })
        val d = apply(r, ops, DEC1)!!
        assertEquals(listOf("Wren", "Ember", "Kai"), named(d.live[0].members))
        // Ember has been an alternate of Wren since day 0, Kai since 1 Dec: one line each on the profile
        assertEquals(listOf(ember to day0, kai to DEC1), d.with(d.live[0], wren).map { it.end.id to it.since })
        assertEquals(emptyList<Duals.Past>(), d.past(wren)) // the old row went on as the new one
        val old = JSONObject(r.projection()).getJSONObject("rows").getJSONObject("relationship").getJSONObject(rowId(1)).getJSONObject("fields")
        assertEquals(DEC1 to 2, old.getLong("until_at") to old.getJSONArray("ends").length()) // its own ends are untouched
        // Kai taken out again: under Ended with their own dates, and nothing to bring back while the dual goes on
        val out = apply(r, DualEdit.write(writer(true), draft(d.live, listOf(wren, ember), at = DEC1 + DAY)), DEC1 + DAY)!!
        val past = out.past(wren).single()
        assertEquals(Triple(listOf(kai to DEC1), DEC1 + DAY, true), Triple(past.who.map { it.end.id to it.since }, past.until, past.wentOn))
        assertEquals(listOf(ember to day0), out.with(out.live[0], wren).map { it.end.id to it.since })
    }

    /** R2d2b r2 (web parity): a replacement keeps the condition and every explicit clear (D-537), so
     *  adding someone never brings back an effect the old row had cleared. */
    @Test fun aReplacementKeepsTheConditionAndEveryExplicitClear() {
        val condition = JSONObject().put("present", JSONObject().put("who", JSONObject().put("member", wren)))
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) {
            put("since_at", day0); put("condition", condition); put("see", JSONObject.NULL); put("see_messages", JSONObject.NULL); put("one_shown", "off")
        })
        val fresh = DualEdit.write(writer(true), draft(latest(r)!!.live, listOf(wren, ember, kai), at = DEC1))[1].payload
        assertEquals(condition.toString(), fresh.getJSONObject("condition").toString())
        assertEquals(listOf(true, true, "off"), listOf(fresh.has("see") && fresh.isNull("see"), fresh.has("see_messages") && fresh.isNull("see_messages"), fresh.getString("one_shown")))
        // a row that never overrode anything follows the type in its replacement too: no clear made up
        val plain = replica(typeOps() + dualRow(1, listOf(wren, ember)) { put("since_at", day0) })
        val plainNew = DualEdit.write(writer(true), draft(latest(plain)!!.live, listOf(wren, ember, kai), at = DEC1))[1].payload
        assertEquals(emptyList<String>(), listOf("see", "act", "see_messages", "one_shown", "present", "condition").filter { plainNew.has(it) })
        apply(r, DualEdit.write(writer(true), draft(latest(r)!!.live, listOf(wren, ember, kai), at = DEC1)), DEC1)
    }

    @Test fun aChangeToACombinedDualCoversEveryRowAndRemoveTakesOnlyItsOwnRows() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) + dualRow(2, listOf(ember, ash)))
        val from = latest(r)!!.live
        val ops = DualEdit.write(writer(true), draft(from, listOf(ember, wren)))
        assertEquals(listOf(rowId(1) to NOW, rowId(2) to NOW), ops.take(2).map { it.entity to it.payload.getLong("until_at") })
        val d = apply(r, ops)!!
        assertEquals(1, d.live.size)
        assertEquals(listOf("Ember", "Wren"), named(d.live[0].members))
        // Ash is under Ended with both (Wren through the rows combined), with no button while Ember and Wren go on
        assertEquals(listOf(listOf(wren, ember) to true), d.past(ash).map { p -> p.who.map { it.end.id } to p.wentOn })
        // the two rows it ended are one entry, and the question offers them back
        val earlier = d.before(d.live[0]).single()
        assertEquals(listOf(rowId(1), rowId(2)), earlier.rows.map { it.id })
        val back = apply(r, DualEdit.remove(writer(true), d.live[0], listOf(earlier)), NOW + 10)!!
        assertEquals(listOf("Wren", "Ember", "Ash"), named(back.live.single().members))
        assertEquals(emptyList<Duals.Dual>(), back.ended)
    }

    @Test fun removingWithoutBringingBackLeavesTheEarlierOnesUnderEnded() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)))
        val d = apply(r, DualEdit.write(writer(true), draft(latest(r)!!.live, listOf(wren, ember, kai))))!!
        val gone = apply(r, DualEdit.remove(writer(true), d.live[0]), NOW + 10)!!
        assertEquals(emptyList<Duals.Dual>(), gone.live)
        val past = gone.past(wren).single()
        assertEquals(Triple(listOf(ember), NOW, false), Triple(past.who.map { it.end.id }, past.until, past.wentOn))
        val rows = JSONObject(r.projection()).getJSONObject("rows").getJSONObject("relationship")
        assertTrue(rows.getJSONObject(rowId(1)).getBoolean("exists")) // never deleted by matching times
    }

    @Test fun shownUsuallyWhenOnlyALaterRowNamesThemNeedsTheRowsMadeOne() {
        val from = bind(listOf(dualRow(1, listOf(wren, ember)), dualRow(2, listOf(ember, ash)))).live
        assertEquals(Change.ORDER, DualEdit.changeOf(from, listOf(ember, wren, ash)))
        assertEquals(Change.REPLACE, DualEdit.changeOf(from, listOf(ash, wren, ember)))
    }

    @Test fun pickingSomeoneWhoAlreadyHasADualMakesOneOfThemAll() {
        val r = replica(typeOps() + dualRow(1, listOf(kai, moss)))
        val from = latest(r)!!.of(kai)
        val d = apply(r, DualEdit.write(writer(true), draft(from, listOf(wren, kai, moss))))!!
        assertEquals(1, d.live.size)
        assertEquals(listOf("Wren", "Kai", "Moss"), named(d.live[0].members))
    }

    @Test fun endingIsDatedCanBeTakenBackAndKeepsTheRow() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) { put("since_at", day0) })
        val live = latest(r)!!.live.single()
        val ops = DualEdit.end(writer(true), live, DEC1)
        assertEquals(listOf(rowId(1) to DEC1), ops.map { it.entity to it.payload.getLong("until_at") })
        val d = apply(r, ops)!!
        assertEquals(Triple(0, 6, listOf(DEC1)), Triple(d.live.size, list(d).size, d.past(ember).map { it.until }))
        assertEquals(listOf(wren to day0), d.past(ember).single().who.map { it.end.id to it.since })
        val back = apply(r, DualEdit.revive(writer(true), d.past(ember).single().dual!!), NOW + 10)!!
        assertEquals(1 to 0, back.live.size to back.ended.size)
    }

    @Test fun rowsThatEndedTogetherAreOneEntryAndComeBackTogether() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) + dualRow(2, listOf(ember, ash)) + dualRow(3, listOf(kai, moss)))
        val all = latest(r)!!
        val d = apply(r, all.live.flatMap { DualEdit.end(writer(true), it, DEC1) })!!
        assertEquals(listOf(listOf(rowId(1), rowId(2)), listOf(rowId(3))), d.ended.map { e -> e.rows.map { it.id } })
        val back = apply(r, DualEdit.revive(writer(true), d.past(wren).single().dual!!), NOW + 10)!!
        assertEquals(listOf("Wren", "Ember", "Ash"), named(back.live.single().members))
    }

    @Test fun beforeAnyWriteTheRowsOnScreenAreCheckedAgainstTheLatest() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)))
        val seen = latest(r)!!
        assertNull(DualEdit.changedSince(seen, seen.live))
        val now = apply(r, DualEdit.end(writer(true), seen.live[0], DEC1))
        assertEquals(DualEdit.CHANGED, DualEdit.changedSince(now, seen.live))
        assertEquals(DualEdit.CHANGED, DualEdit.changedSince(null, seen.live))
        // a new one: someone named in it got a dual on another device meanwhile
        val other = apply(r, DualEdit.write(writer(true), draft(ends = listOf(kai, moss))))!!
        assertEquals(DualEdit.CHANGED, DualEdit.changedSince(other, emptyList(), listOf(wren, kai)))
        assertNull(DualEdit.changedSince(other, emptyList(), listOf(wren, ash)))
        assertNull(DualEdit.changedSince(other, other.of(kai), listOf(wren, kai))) // the one it holds is no news
    }

    @Test fun bringingBackIsRefusedWhileADualInForceHoldsOneOfItsMembers() {
        val m = model(listOf(dualRow(1, listOf(wren, ember)) { put("until_at", DEC1) }, dualRow(2, listOf(ember, kai)) { put("since_at", DEC1 + DAY) }))
        val d = m.duals!!
        val past = d.past(wren).single()
        assertFalse(past.wentOn)
        assertEquals("Ember already has a dual with Kai. End that one first.", DualEdit.blockedBy(d, listOf(past.dual!!), null, null, ::nameOf))
        assertNull(DualEdit.blockedBy(d, listOf(past.dual!!), DEC1 + DAY, null, ::nameOf)) // until the other began, it fits
    }

    @Test fun everyStoredEndIsKeptAndOneThatReadsAsAnotherRests() {
        val d = bind(listOf(dualRow(1, listOf(wren, ember, kai))), listOf(remap("replaced", wren, ember)))
        val dual = d.live.single()
        assertEquals(listOf(End(wren, listOf(ember), twin = true), End(ember, listOf(ember)), End(kai, listOf(kai))), dual.ends)
        assertEquals("Wren" to "Reads as Ember", Duals.endName(dual.ends[0], ::nameOf) to Duals.endNote(dual.ends[0], ::nameOf) { false })
        val ops = DualEdit.write(writer(true), draft(listOf(dual), listOf(ember, wren, kai, moss)))
        assertEquals(ends(listOf(ember, wren, kai, moss)).toString(), ops.last().payload.getJSONArray("ends").toString())
        // on Kai's page they are one alternate; on Ember's the recorded one reads as them
        assertEquals(listOf(ember), Duals.others(dual, kai).map { it.id })
        assertEquals(listOf(wren, kai), Duals.others(dual, ember).map { it.id })
    }

    @Test fun aDateHasToBeAfterItStartedAndNotInTheFuture() {
        val d = listOf(Duals.Dual(listOf(Duals.Held("r", emptyList(), DEC1, null)), emptyList(), emptyList(), null, emptyMap()))
        assertEquals("Choose a date that isn't in the future.", DualEdit.dateProblem(NOW + 1, d, NOW))
        assertTrue(DualEdit.dateProblem(DEC1, d, NOW)!!.matches(Regex("^This dual started on .*2026\\. Choose a later date\\.$")))
        assertEquals(null to null, DualEdit.dateProblem(DEC1 + 1, d, NOW) to DualEdit.dateProblem(1, emptyList(), NOW))
    }

    @Test fun offersOneSubsystemForAllNeverOneThatWouldPutSomeoneInsideThemselves() {
        val g = rowId(800); val h = rowId(810)
        fun sub(group: String, m: String) = listOf(Op(day0, "group.create", group, JSONObject().put("name", "Sub").put("kind", "subsystem")),
            Op(day0 + 1, "pref.set", rowId(801), JSONObject().put("device", "").put("key", "member_subsystem:$m").put("value", group)))
        fun inside(group: String, m: String) = Op(day0 + 2, "group.add_member", group, JSONObject().put("member_id", m))
        fun of(ops: List<Op>) = Model.parse(projected(emptyList(), ops), ME, now = NOW)
        fun offer(ops: List<Op>, members: List<String>, added: List<String> = members) = DualEdit.subsystemOffer(of(ops), members, added)
        assertNull(offer(emptyList(), listOf(wren, ember)))
        assertEquals(DualEdit.Offer.Share(g, wren, listOf(ember, kai), emptyList()), offer(sub(g, wren), listOf(wren, ember, kai)))
        assertNull(offer(sub(g, wren), listOf(wren, ember), emptyList())) // a change that adds nobody asks nothing
        assertEquals(DualEdit.Offer.Several, offer(sub(g, wren) + sub(h, ember), listOf(wren, ember, kai)))
        val loop = offer(sub(g, wren) + inside(g, ash) + sub(h, ash) + inside(h, ember), listOf(wren, ember)) as DualEdit.Offer.Share
        assertEquals(emptyList<String>() to listOf(ember), loop.members to loop.blocked)
        assertEquals(listOf(false, true), listOf(DualEdit.shareOne(of(sub(g, wren)), listOf(wren, ember)),
            DualEdit.shareOne(of(sub(g, wren) + Op(day0 + 3, "pref.set", rowId(802), JSONObject().put("device", "").put("key", "member_subsystem:$ember").put("value", g))), listOf(wren, ember))))
        val twice = offer(sub(g, wren) + inside(g, kai) + inside(g, ember), listOf(wren, ember, kai)) as DualEdit.Offer.Share
        assertEquals(listOf(ember) to listOf(kai), twice.members to twice.blocked)
    }

    @Test fun saysItPlainly() {
        assertEquals("San Tiago shares Foxglove's subsystem", DualEdit.sharesText(listOf("San Tiago"), "Foxglove"))
        assertEquals("San Tiago and Kai share Foxglove's subsystem", DualEdit.sharesText(listOf("San Tiago", "Kai"), "Foxglove"))
        assertEquals("The dual as it was ends now, and one with A, B and C starts. The old one stays in their records.", DualEdit.replaceText(listOf("A", "B", "C"), null))
        assertEquals("San Tiago already has a dual with Kai. All three become alternates of each other.", DualEdit.alreadyText(listOf("San Tiago"), listOf("Kai"), 3))
    }

    @Test fun theRemapSheetHasADualsOwnWords() {
        val d = bind(listOf(dualRow(1, listOf(wren, kai))))
        assertEquals(listOf(wren, kai), d.live.flatMap { it.rows }.single { it.id == rowId(1) }.ends) // what RemapReview names a Dual row by
        assertEquals("Ember becomes a dual of Kai, through Wren.", DualEdit.gainText("Ember", "Kai", "Wren"))
        assertEquals("Wren is no longer a dual of Kai.", DualEdit.lossText("Wren", "Kai"))
        assertEquals("The dual of Wren and Kai rests: both sides are the same member now.", DualEdit.restsText("Wren and Kai", "both sides are the same member now."))
        assertEquals("The dual of Wren and Kai rests: one side has nobody left.", DualEdit.restsText("Wren and Kai", "one side has nobody left."))
    }

    // ── the sheet's draft (round 2: identity-d1c-astra, identity-d1c-hydrogen) ──

    private fun idsOf(d: DualDraft) = d.ends.map { it.id }
    private fun rowsOf(d: DualDraft) = d.from.flatMap { x -> x.rows.map { it.id } }

    @Test fun joiningADualKeepsEveryStoredEndEvenTwoThatAreOnePersonNow() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) + dualRow(2, listOf(kai, moss)), listOf(remap("replaced", kai, moss)))
        val seen = latest(r)!!
        val d = DualDraft.of(seen.of(wren).single(), wren).settle(listOf(moss), seen).draft!!
        assertEquals(listOf(End(wren, listOf(wren)), End(ember, listOf(ember)), End(kai, listOf(moss), twin = true), End(moss, listOf(moss))), d.ends)
        val ops = DualEdit.write(writer(true), draft(d.from, d.ordered.map { it.id }))
        assertEquals(ends(listOf(wren, ember, kai, moss)).toString(), ops.last().payload.getJSONArray("ends").toString())
        assertEquals(listOf(wren, ember, kai, moss), apply(r, ops)!!.live.single().ends.map { it.id })
    }

    @Test fun aDualPickedAlongIsHeldAsItWasWhenNextWasPressed() {
        val elsewhere = listOf<(Duals.Dual) -> List<DualOp>>(
            { DualEdit.write(writer(true), draft(listOf(it), listOf(kai, moss, ash))) }, // it changed
            { DualEdit.end(writer(true), it, DEC1) }) // it ended
        for (change in elsewhere) {
            val r = replica(typeOps() + dualRow(2, listOf(kai, moss)))
            val seen = latest(r)!!
            val d = DualDraft.of(null, wren).settle(listOf(kai), seen).draft!!
            assertNull(d.stale(seen))
            val now = apply(r, change(seen.of(kai).single()))
            assertEquals(DualEdit.CHANGED, d.stale(now))
            assertEquals(listOf(wren, kai, moss), idsOf(d)) // the draft on screen is what was accepted
            assertEquals(listOf(rowId(2)), rowsOf(d))
        }
        // and someone in it gained a dual meanwhile
        val r = replica(typeOps() + dualRow(2, listOf(kai, moss)))
        val seen = latest(r)!!
        val d = DualDraft.of(null, wren).settle(listOf(kai), seen).draft!!
        assertEquals(DualEdit.CHANGED, d.stale(apply(r, DualEdit.write(writer(true), draft(ends = listOf(wren, ash))))))
    }

    @Test fun takingOutWhoWasPickedLeavesTheOnesWhoCameAlong() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)) + dualRow(2, listOf(kai, moss)))
        val seen = latest(r)!!
        val made = DualDraft.of(null, wren).settle(listOf(kai), seen).draft!!
        assertEquals(listOf(kai), made.brought)
        val alone = made.takeOut(made.ends.single { it.id == kai })
        assertEquals(listOf(wren, moss) to listOf(rowId(2)), idsOf(alone) to rowsOf(alone))
        val edit = DualDraft.of(seen.of(wren).single(), wren).settle(listOf(kai), seen).draft!!
        assertEquals(setOf(wren, ember, kai, moss), edit.taken) // a second "Add an alternate" offers none of them again
        assertEquals(DualEdit.PICK_ONE, edit.settle(emptyList(), seen).error)
        val out = edit.takeOut(edit.ends.single { it.id == kai })
        assertEquals(listOf(wren, ember, moss) to listOf(rowId(1), rowId(2)), idsOf(out) to rowsOf(out))
        // both who came along taken out: their dual is left alone
        assertEquals(listOf(rowId(1)), rowsOf(out.takeOut(out.ends.single { it.id == moss })))
        // saved: Kai is in no dual now, Wren, Ember and Moss are one
        val after = apply(r, DualEdit.write(writer(true), draft(out.from, out.ordered.map { it.id })))!!
        assertEquals(listOf("Ember", "Moss", "Wren"), named(after.live.single().members).sorted())
        assertEquals(emptyList<Duals.Dual>(), after.of(kai))
    }

    @Test fun aRecordedEndThatReadsAsAnotherIsNeverUsuallyShownAndStopsRestingWhenTheOtherGoes() {
        val d = Duals.Dual(listOf(Duals.Held(rowId(1), listOf(wren, ash, kai), null, null)),
            listOf(End(wren, listOf(kai), twin = true), End(ash, listOf(ash)), End(kai, listOf(kai))), listOf(kai, ash), null, emptyMap())
        val draft = DualDraft.of(d, ash)
        assertEquals(kai, draft.first?.id)
        assertEquals(listOf(End(wren, listOf(kai)), End(ash, listOf(ash))), draft.takeOut(d.ends[2]).ends)
    }

    @Test fun goingBackToTheAlternatePickerKeepsWhoIsUsuallyShown() {
        val r = replica(typeOps() + dualRow(1, listOf(wren, ember)))
        val seen = latest(r)!!
        // new dual: pick Ember, choose Ember as usually shown, go Back to picker, settle again
        val settled = DualDraft.of(null, wren).settle(listOf(ember), seen).draft!!
        assertEquals(wren, settled.first?.id)
        val chosen = settled.choose(settled.ends.single { it.id == ember })
        assertEquals(ember, chosen.first?.id)
        val backed = chosen.back()
        assertEquals(setOf(wren), backed.taken)
        val resettled = backed.settle(listOf(ember), seen).draft!!
        assertEquals(ember, resettled.first?.id)
        // picking someone else falls back to Wren for display, but Ember stays usual if picked again
        val other = resettled.back().settle(listOf(kai), seen).draft!!
        assertEquals(wren, other.first?.id)
        val restored = other.back().settle(listOf(ember, kai), seen).draft!!
        assertEquals(ember, restored.first?.id)
        // existing dual: choose Ember, open Add an alternate (keep), go Back
        val existing = DualDraft.of(seen.of(wren).single(), wren)
        val edited = existing.choose(existing.ends.single { it.id == ember }).keep()
        assertEquals(ember, edited.back().first?.id)
    }

    @Test fun twoWhoWereNeverInOneRowAreAlternatesSinceTheLaterOfTheirStarts() {
        fun rows(until: Long?) = listOf(dualRow(1, listOf(wren, ember)) { put("since_at", day0); until?.let { put("until_at", it) } },
            dualRow(2, listOf(ember, ash)) { put("since_at", DEC1); until?.let { put("until_at", it) } })
        val d = bind(rows(null))
        assertEquals(listOf(ember to day0, ash to DEC1), d.with(d.live.single(), wren).map { it.end.id to it.since })
        assertEquals(listOf(wren to DEC1, ember to DEC1), d.with(d.live.single(), ash).map { it.end.id to it.since })
        val ended = bind(rows(DEC1 + DAY))
        assertEquals(listOf(ember to day0, ash to DEC1), ended.past(wren).single().who.map { it.end.id to it.since })
        assertEquals(listOf(wren to DEC1, ember to DEC1), ended.past(ash).single().who.map { it.end.id to it.since })
    }

    // ── round 3 and 4 (web 93612a88, 26dd6dfc) ──

    private fun dated(d: Duals, id: String) = d.past(id).map { p -> Triple(p.until, p.who.map { nameOf(it.end.id) to it.since }, p.dual?.rows?.map { it.id }) }
    private fun row(n: Int, ends: List<String>, since: Long, until: Long? = null, supersedes: Int? = null) = dualRow(n, ends) {
        put("since_at", since); until?.let { put("until_at", it) }; supersedes?.let { put("supersedes", rowId(it)) }
    }

    @Test fun consolidatingCombinedRowsKeepsTheirContinuousStartAndAnEarlierSeparateIntervalStaysSeparate() {
        val d8 = DEC1 + 7 * DAY; val d10 = DEC1 + 9 * DAY; val d12 = DEC1 + 11 * DAY
        val base = listOf(row(10, listOf(ash, kai), day0, day0 + 2 * DAY), row(1, listOf(wren, ember), DEC1, d8),
            row(2, listOf(wren, ember, ash), d8, d10, supersedes = 1), row(3, listOf(wren, ember, kai), d8, d10, supersedes = 1))
        // the combined rows ended directly, with an older separate interval for Ash and Kai
        assertEquals(listOf(d10 to listOf("Wren" to d8, "Ember" to d8, "Kai" to d8), day0 + 2 * DAY to listOf("Kai" to day0)),
            dated(bind(base), ash).map { it.first to it.second })
        // made one on Dec 10 with Kit: Ash and Kai still since Dec 8, Kit since Dec 10
        val made = bind(base + row(4, listOf(wren, ember, ash, kai, kit), d10, supersedes = 2))
        assertEquals(listOf("Wren" to d8, "Ember" to d8, "Kai" to d8, "Kit" to d10), made.with(made.of(ash)[0], ash).map { nameOf(it.end.id) to it.since })
        // ended on Dec 12: the same dates, and the older interval
        assertEquals(listOf(d12 to listOf("Wren" to d8, "Ember" to d8, "Kai" to d8, "Kit" to d10), day0 + 2 * DAY to listOf("Kai" to day0)),
            dated(bind(base + row(4, listOf(wren, ember, ash, kai, kit), d10, d12, supersedes = 2)), ash).map { it.first to it.second })
    }

    @Test fun whenTheLaterDualEndsAnEarlierTakenOutEntryCanBeActedOnAgain() {
        val d8 = DEC1 + 7 * DAY; val d10 = DEC1 + 9 * DAY; val d12 = DEC1 + 11 * DAY
        val start = listOf(row(1, listOf(wren, ember), DEC1, d8), row(2, listOf(wren, ember, kai), d8, d10, supersedes = 1))
        val ended = bind(start + row(3, listOf(wren, ember), d10, d12, supersedes = 2))
        assertEquals(listOf(d10 to false), ended.past(kai).map { it.until to it.wentOn })
        assertEquals(listOf(Triple(d12, listOf("Ember"), false), Triple(d10, listOf("Kai"), false)),
            ended.past(wren).map { p -> Triple(p.until, p.who.map { nameOf(it.end.id) }, p.wentOn) })
        // a live dual that goes on from the one that ended: still nothing to bring back
        val going = bind(start + row(3, listOf(wren, ember), d10, d12 - DAY, supersedes = 2) + row(4, listOf(wren, ember, ash), d12 - DAY, supersedes = 3))
        assertEquals(listOf(d10 to true), going.past(kai).map { it.until to it.wentOn })
        // the profile: ended up to now, so Kai's entry has its button again
        assertEquals(listOf(false), bind(start + row(3, listOf(wren, ember), d10, NOW, supersedes = 2)).past(kai).map { it.wentOn })
    }

    @Test fun endedKeepsJoinedPairHistoryWhenCombinedRowsEndSeparatelyAndActsOnlyOnItsOwnRows() {
        val d2 = DEC1 + DAY; val d4 = DEC1 + 3 * DAY; val d5 = DEC1 + 4 * DAY; val d8 = DEC1 + 7 * DAY; val d10 = DEC1 + 9 * DAY; val d12 = DEC1 + 11 * DAY
        // three rows recorded apart: Wren/Ember Dec 1-5, Wren/Kai Dec 2-10, Ember/Kai Dec 4-8
        val staggered = bind(listOf(row(1, listOf(wren, ember), DEC1, d5), row(2, listOf(wren, kai), d2, d10), row(3, listOf(ember, kai), d4, d8)))
        assertEquals(listOf(Triple(d10, listOf("Kai" to d2), listOf(rowId(2))), Triple(d8, listOf("Ember" to DEC1), null)), dated(staggered, wren))
        assertEquals(listOf(Triple(d8, listOf("Wren" to DEC1, "Kai" to d2), listOf(rowId(3)))), dated(staggered, ember))
        assertEquals(listOf(Triple(d10, listOf("Wren" to d2), listOf(rowId(2))), Triple(d8, listOf("Ember" to d2), listOf(rowId(3)))), dated(staggered, kai))
        // Wren/Ember/Ash (ended Dec 10) and Wren/Ember/Kai (ended Dec 12): Ash and Kai, Dec 8-10, on both pages,
        // while each entry acts only on its own ended row
        val forked = bind(listOf(row(1, listOf(wren, ember), DEC1, d8), row(2, listOf(wren, ember, ash), d8, d10, supersedes = 1),
            row(3, listOf(wren, ember, kai), d8, d12, supersedes = 1)))
        assertEquals(listOf(Triple(d10, listOf("Wren" to d8, "Ember" to d8, "Kai" to d8), listOf(rowId(2)))), dated(forked, ash))
        assertEquals(listOf(Triple(d12, listOf("Wren" to d8, "Ember" to d8), listOf(rowId(3))), Triple(d10, listOf("Ash" to d8), null)), dated(forked, kai))
        assertEquals(listOf(Triple(d12, listOf("Ember" to DEC1, "Kai" to d8), listOf(rowId(3))), Triple(d10, listOf("Ash" to d8), listOf(rowId(2)))), dated(forked, wren))
        assertEquals(listOf("relationship.delete" to rowId(3)), DualEdit.remove(writer(true), staggered.past(ember)[0].dual!!).map { it.kind to it.entity })
        assertEquals(listOf("relationship.set" to rowId(2)), DualEdit.revive(writer(true), forked.past(ash)[0].dual!!).map { it.kind to it.entity })
        // the other branch still going on: the ended one keeps Ash and Kai's interval
        val live = bind(listOf(row(1, listOf(wren, ember), DEC1, d8), row(2, listOf(wren, ember, ash), d8, d10, supersedes = 1),
            row(3, listOf(wren, ember, kai), d8, supersedes = 1)))
        assertEquals(listOf(Triple(d10, listOf("Wren" to d8, "Ember" to d8, "Kai" to d8), listOf(rowId(2)))), dated(live, ash))
        assertEquals(listOf(Triple(d10, listOf("Ash" to d8), null)), dated(live, kai))
    }

    @Test fun removeHoldsWhatItOfferedWhenTheRowsChangeElsewhereWhileItIsOpen() {
        val t = NOW - 5 * DAY
        fun start() = replica(typeOps() + row(1, listOf(wren, ember), day0, t) + row(2, listOf(wren, ember, ash), t, supersedes = 1))
        fun synced(r: CoreReplica, since: Long?) = apply(r, listOf(DualOp(rowId(700 + (since?.let { 1 } ?: 0)), "relationship.set", rowId(1),
            JSONObject().put("ends", ends(listOf(ember, wren))).apply { since?.let { put("since_at", it) } })), NOW - 1)
        // unticked: a synced edit to that dual neither ticks it again nor brings it back
        val r = start()
        val seen = latest(r)!!
        var removal = DualEdit.Removal.open(seen, seen.of(wren).single())
        assertEquals(listOf(listOf(rowId(1))), removal.offered.map { d -> d.rows.map { it.id } })
        removal = removal.tick(removal.offered[0], false)
        val now = synced(r, null)
        assertEquals(listOf(wren, ember), removal.offered[0].ends.map { it.id }) // as it was when it opened
        assertFalse(removal.ticked(removal.offered[0]))
        assertNull(removal.problem(now, ::nameOf))
        assertEquals(listOf("relationship.delete" to rowId(2)), removal.ops(writer(true)).map { it.kind to it.entity })
        // ticked: the dual it would bring back changed elsewhere, so nothing is written
        val r2 = start()
        val seen2 = latest(r2)!!
        val ticked = DualEdit.Removal.open(seen2, seen2.of(wren).single())
        val now2 = synced(r2, day0 + DAY)
        assertTrue(ticked.ticked(ticked.offered[0]))
        assertEquals(DualEdit.CHANGED, ticked.problem(now2, ::nameOf))
        assertNull(ticked.problem(seen2, ::nameOf)) // against the rows it opened on, it was fine
    }

    @Test fun anEndedEntryKeepsItsKeyWhenTheRowsAreReadAgain() {
        val d2 = DEC1 + DAY; val d4 = DEC1 + 3 * DAY; val d5 = DEC1 + 4 * DAY; val d8 = DEC1 + 7 * DAY; val d10 = DEC1 + 9 * DAY
        val rows = listOf(row(1, listOf(wren, ember), DEC1, d5), row(2, listOf(wren, kai), d2, d10), row(3, listOf(ember, kai), d4, d8))
        val keys = bind(rows).past(wren).map(Duals::key)
        assertEquals(listOf(rowId(2), "$d8:$ember"), keys)
        assertEquals(keys, bind(rows + row(4, listOf(ash, moss), DEC1)).past(wren).map(Duals::key)) // a refresh with something else new
    }

    @Test fun searchingAndSelectingCountEveryone() {
        val m = model(listOf(dualRow(1, listOf(wren, ember, ash)), front(ember, wren, kai)))
        assertEquals(MemberDirectory.Counts(6, 3, 0), MemberDirectory.counts(m, ME, everyone = true))
        assertEquals(MemberDirectory.Counts(4, 2, 0), MemberDirectory.counts(m, ME))
    }

    // D-443: "who is whose alternate" and "which one shows" are answered in Duals.kt; nothing else asks
    // core or reads relationship rows for it.
    private val readers = mapOf(
        "garden/vayne/chorus/data/RelationMore.kt" to "row editor and core preview inputs",
        "garden/vayne/chorus/data/IdentityDevice.kt" to "device projection inputs",
        "garden/vayne/chorus/data/Duals.kt" to "the choke point",
        "garden/vayne/chorus/data/LocalRelationships.kt" to "the plain links of a profile (a v2 row is nobody's plain link)",
        "garden/vayne/chorus/data/SubsystemSwitches.kt" to "a subsystem's own Contains link and its effects, never a dual",
    )
    private val reads = Regex("""\bidentityShown\b|hidden_(lists|fronts)|"template"|"relationship"""")

    @Test fun onlyTheListedFilesReadDualRows() {
        val root = listOf("src/main/kotlin", "app/src/main/kotlin").map(::File).first { it.isDirectory }
        val found = root.walkTopDown().filter { file ->
            if (!file.isFile || file.extension != "kt") return@filter false
            val source = file.readText()
            // Preserve template metadata in the editor's field list. Still catch row reads in this file.
            val checked = if (file.name == "TypeDraft.kt")
                source.replace("\"ends\", \"priority\", \"template\")", "\"ends\", \"priority\")") else source
            reads.containsMatchIn(foldKeys(checked
                .replace("ProfileStat(counts.relationships, \"relationship\", \"relationships\")", "")))
        }
            .map { it.relativeTo(root).invariantSeparatorsPath }.sorted().toList()
        for (bad in listOf("optJSONObject(\"relation\" + \"ship\")", "val key = \"relat\"; rows[key + \"ionship\"]"))
            assertTrue(bad, reads.containsMatchIn(foldKeys(bad)))
        assertEquals(readers.keys.sorted(), found)
        for (bad in listOf("identityShown(a, b, c)", "shown.idsOf(\"hidden_lists\")", "f.optString(\"template\") == \"dual\"",
            "rows(p, \"relationship\")", "optJSONObject(\"relationship\")")) assertTrue(bad, reads.containsMatchIn(bad))
    }
}

/** Fold both inline and separately named Kotlin string fragments for the two D-443 scans. */
internal fun foldKeys(source: String): String {
    if ('+' !in source && '$' !in source) return source
    val bindings = mutableMapOf<String, String>()
    val template = Regex("""\x24(?:\{(\w+)}|(\w+))""")
    val literal = Regex(""""\w*(?:\x24(?:\{\w+}|\w+)\w*)+"""")
    val parts = Regex("""(?:"\w*"|\b\w+)(?:\s*\+\s*(?:"\w*"|\w+))+""")
    val declaration = Regex("""\b(?:val|var)\s+(\w+)\s*(?::\s*String\s*)?=\s*"(\w+)"""")
    // Process declarations in order so a fragment can itself depend on an earlier one.
    return source.lineSequence().joinToString("\n") { line ->
        line.split(';').joinToString(";") { statement ->
            val expanded = literal.replace(statement) { quoted ->
                template.replace(quoted.value) { slot ->
                    bindings[slot.groupValues[1].ifEmpty { slot.groupValues[2] }] ?: slot.value
                }
            }
            val folded = parts.replace(expanded) { match ->
                val values = match.value.split('+').map { token ->
                    val word = token.trim()
                    if (word.startsWith('"')) word.trim('"') else bindings[word] ?: return@replace match.value
                }
                "\"" + values.joinToString("") + "\""
            }
            declaration.find(folded)?.let { bindings[it.groupValues[1]] = it.groupValues[2] }
            folded
        }
    }
}
