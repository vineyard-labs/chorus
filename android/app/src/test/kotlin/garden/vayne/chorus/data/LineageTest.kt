package garden.vayne.chorus.data

import garden.vayne.chorus.data.LineageFixture.AFTER
import garden.vayne.chorus.data.LineageFixture.BEFORE
import garden.vayne.chorus.data.LineageFixture.Change
import garden.vayne.chorus.data.LineageFixture.DAY
import garden.vayne.chorus.data.LineageFixture.DEC1
import garden.vayne.chorus.data.LineageFixture.HOUR
import garden.vayne.chorus.data.LineageFixture.ME
import garden.vayne.chorus.data.LineageFixture.NOW
import garden.vayne.chorus.data.LineageFixture.Remap
import garden.vayne.chorus.data.LineageFixture.ash
import garden.vayne.chorus.data.LineageFixture.ember
import garden.vayne.chorus.data.LineageFixture.kai
import garden.vayne.chorus.data.LineageFixture.kit
import garden.vayne.chorus.data.LineageFixture.lineage
import garden.vayne.chorus.data.LineageFixture.model
import garden.vayne.chorus.data.LineageFixture.moss
import garden.vayne.chorus.data.LineageFixture.nameOf
import garden.vayne.chorus.data.LineageFixture.projected
import garden.vayne.chorus.data.LineageFixture.remap
import garden.vayne.chorus.data.LineageFixture.remapId
import garden.vayne.chorus.data.LineageFixture.wren
import java.io.File
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNotSame
import org.junit.Assert.assertNull
import org.junit.Assert.assertSame
import org.junit.Assert.assertTrue
import org.junit.Test
import uniffi.chorus_ffi.lineageResolveMany

/** IDENTITY §4.2 on this device, through the real core (slice I3e; web: lineage.test.ts). */
class LineageTest {
    private val late = " before the remap reached this device"

    /** An author line as it is read: the names, then the note. */
    private fun line(l: Lineage?, authors: List<String>, at: Long, account: String? = ME): Pair<String, String?> {
        val by = l?.byline(account, authors, at)
        return (by?.names(::nameOf) ?: authors.joinToString(" & ", transform = ::nameOf)) to by?.note(::nameOf)
    }

    @Test fun anAccountWithNoRemapsOrOnlyReversedOnesNeverAsksCore() {
        val never = { _: String, _: String, _: Long, _: String -> error("core was asked") }
        for (p in listOf(projected(emptyList()), JSONObject("{}"), projected(listOf(Remap(Change(listOf(wren), listOf(ember), "recreated"), reversed = true)))))
            assertNull(Lineage.of(p, ME, NOW, null, ask = never))
        // and another account's remaps are none of ours
        assertNull(Lineage.of(projected(listOf(remap("replaced", wren, ember))), "someone-else", NOW, null, ask = never))
        assertNull(model().lineage)
        assertEquals("Wren & Moss" to null, line(null, listOf(wren, moss), BEFORE))
    }

    @Test fun recreatedAndReplacedReadAsTheHeirWithWhoWasRecorded() {
        for (mode in listOf("recreated", "replaced")) {
            val l = lineage(remap(mode, wren, ember))
            assertEquals("Ember" to "recorded as Wren", line(l, listOf(wren), BEFORE))
            assertEquals("Ember" to "recorded as Wren$late", line(l, listOf(wren), DEC1))
            assertEquals("Ember" to "recorded as Wren$late", line(l, listOf(wren), AFTER, null))
            assertEquals("Ember" to null, line(l, listOf(ember), AFTER))
        }
    }

    @Test fun afterASharedRemapARecordIsItsWritersOwn() { // D-530
        val l = lineage(remap("shared", wren, ember, past = "both"))
        assertEquals("Wren and Ember" to "recorded as Wren", line(l, listOf(wren), BEFORE))
        for (at in listOf(DEC1, AFTER)) for (who in listOf(wren, ember)) assertEquals(nameOf(who) to null, line(l, listOf(who), at))
    }

    @Test fun dormantUnknownAndEndedLeaveEveryRecordAsItWas() {
        for (mode in listOf("dormant", "unknown", "ended")) {
            val l = lineage(remap(mode, wren))
            for (at in listOf(BEFORE, AFTER)) assertEquals("Wren" to null, line(l, listOf(wren), at))
        }
    }

    @Test fun pastKeepHeirsAndBoth() {
        fun past(p: String) = line(lineage(remap("replaced", wren, ember, past = p)), listOf(wren), BEFORE)
        assertEquals("Wren" to null, past("keep"))
        assertEquals("Ember" to "recorded as Wren", past("heirs"))
        assertEquals("Wren and Ember" to "recorded as Wren", past("both"))
    }

    @Test fun severalHeirsSeveralAuthorsAndSomeoneWhoReadsAsACoAuthor() {
        val l = lineage(Remap(Change(listOf(kit), listOf(ember, ash, kai), "recreated"), Change(listOf(wren), listOf(moss), "replaced")))
        assertEquals("Ember, Ash and Kai" to "recorded as Kit", line(l, listOf(kit), BEFORE))
        assertEquals("Moss & Ember, Ash and Kai" to "recorded as Kit", line(l, listOf(moss, kit), BEFORE))
        assertEquals("Moss" to "recorded as Wren", line(l, listOf(wren, moss), BEFORE))
        assertEquals("Moss & Ember, Ash and Kai" to "recorded as Wren and Kit", line(l, listOf(wren, kit), BEFORE))
        assertEquals(listOf("", "Wren", "Wren and Ember", "Ember, Ash and Kit"),
            listOf(emptyList(), listOf("Wren"), listOf("Wren", "Ember"), listOf("Ember", "Ash", "Kit")).map(Lineage::andNames))
    }

    @Test fun aRemapThatEndedKeepsTheRecordsOfItsOwnPeriod() { // D-270
        val r = remap("replaced", wren, ember, until = DEC1 + 5 * DAY)
        val l = lineage(r)
        assertEquals("Ember" to "recorded as Wren$late", line(l, listOf(wren), DEC1 + 2 * DAY))
        for (at in listOf(BEFORE, DEC1 + 5 * DAY)) assertEquals("Wren" to null, line(l, listOf(wren), at))
        assertEquals(listOf(wren), l.current(wren))
        val during = lineage(r, now = DEC1 + DAY)
        assertEquals("Ember" to "recorded as Wren", line(during, listOf(wren), BEFORE))
        assertEquals(DEC1 + 5 * DAY, during.until)
    }

    @Test fun twoRemapsInARowReadAsTheLastHeir() {
        val l = lineage(remap("replaced", wren, ember), remap("replaced", ember, ash, at = DEC1 + 2 * DAY))
        assertEquals("Ash" to "recorded as Wren", line(l, listOf(wren), BEFORE))
        assertEquals("Ash" to "recorded as Wren$late", line(l, listOf(wren), AFTER))
        assertEquals("Ash" to "recorded as Ember", line(l, listOf(ember), AFTER))
    }

    @Test fun anotherAccountsRecordIsNeverReadThroughOurs() {
        assertEquals("Wren" to null, line(lineage(remap("replaced", wren, ember)), listOf(wren), BEFORE, "someone-else"))
    }

    @Test fun aMentionSaysWhoItReadsAs() {
        val l = lineage(remap("replaced", wren, ember, past = "both"))
        assertEquals("Reads as Wren and Ember", l.mention(wren, BEFORE, ::nameOf))
        assertEquals("Reads as Ember", l.mention(wren, AFTER, ::nameOf))
        assertNull(l.mention(moss, AFTER, ::nameOf))
    }

    @Test fun isKeptWhileTheRemapsStandAndBoundAgainWhenOneStarts() {
        val later = NOW + DAY
        val p = projected(listOf(remap("replaced", wren, ember, at = later)))
        val l = Lineage.of(p, ME, NOW)!!
        assertEquals(later, l.until)
        assertEquals("Wren" to null, line(l, listOf(wren), BEFORE))
        // a delta elsewhere changes the same object in place
        Model.applyDelta(p, JSONObject("""{"rows":{"member":{"x":{"exists":true,"fields":{"name":"X"}}}},"sets":{},"fronts":{},"opaque":0}"""))
        assertSame(l, Lineage.of(p, ME, NOW + 1000, l) { _, _, _, _ -> error("core was asked") })
        val started = Lineage.of(p, ME, later, l)
        assertNotSame(l, started)
        assertEquals("Ember" to "recorded as Wren", line(started, listOf(wren), BEFORE))
        // reversed in place: nothing is left of it
        p.getJSONObject("rows").getJSONObject("remap").getJSONObject(remapId(0)).getJSONObject("fields").put("reversed_at", later)
        assertNull(Lineage.of(p, ME, later, started))
    }

    @Test fun aMemberWhoRestsSaysSinceWhen() {
        val l = lineage(Remap(Change(listOf(wren), emptyList(), "dormant"), Change(listOf(ash), emptyList(), "unknown"),
            Change(listOf(kai), emptyList(), "ended"), Change(listOf(kit), listOf(ember), "replaced")))
        val d = Lineage.date(DEC1)
        assertEquals(listOf("dormant since $d", "unknown since $d", "lineage ended $d", null, null, null), listOf(wren, ash, kai, kit, ember, moss).map(l::marker))
        assertEquals(emptyList<String>(), l.current(kai))
        // whom a later remap gives someone's lineage is not resting any more
        assertNull(lineage(remap("dormant", wren), remap("replaced", kit, wren, at = AFTER)).marker(wren))
        val later = lineage(remap("dormant", wren, at = NOW + DAY))
        assertNull(later.marker(wren))
        assertEquals(emptyList<Any>(), later.lines(wren, ::nameOf))
    }

    @Test fun aProfileSaysEachChangeOldestFirst() {
        val (d1, d2, end) = listOf(DEC1, AFTER, DEC1 + 90 * DAY).map { Lineage.date(it) }
        val l = lineage(Remap(Change(listOf(ember, ash), listOf(kit), "recreated"), at = AFTER), remap("recreated", wren, ember))
        assertEquals(listOf(remapId(1) to "Was Wren until $d1", remapId(0) to "Ember and Ash became Kit on $d2"), l.lines(ember, ::nameOf))
        assertEquals(emptyList<Any>(), l.lines(moss, ::nameOf))
        fun said(me: String, mode: String, to: List<String> = emptyList(), until: Long? = null) =
            Lineage.line(Lineage.Change("r", "e", mode, listOf(wren), to, DEC1, until), me, ::nameOf)
        assertEquals("Became Ember on $d1", said(wren, "recreated", listOf(ember)))
        assertEquals("Became Ember and Ash on $d1", said(wren, "replaced", listOf(ember, ash)))
        assertEquals("Wren became Ember and Ash on $d1", said(ash, "replaced", listOf(ember, ash)))
        assertEquals("Became Ember on $d1, until $end", said(wren, "recreated", listOf(ember), DEC1 + 90 * DAY))
        assertEquals("Wren became Ember on $d1, until $end", said(ember, "recreated", listOf(ember), DEC1 + 90 * DAY))
        assertEquals("Shares a lineage with Ember since $d1", said(wren, "shared", listOf(ember)))
        assertEquals("Shares a lineage with Wren since $d1", said(ember, "shared", listOf(ember)))
        assertEquals(listOf("Dormant since $d1", "Unknown since $d1", "Lineage ended $d1", null), listOf("dormant", "unknown", "ended", "later").map { said(wren, it) })
    }

    private fun stay(id: String, start: Long, end: Long?, type: String = "member") = FrontInterval("s", type, id, "front", true, start, end)
    private fun short(rows: List<FrontInterval>) = rows.map { Triple(nameOf(it.subjectId), (it.startAt - DEC1) / DAY, it.endAt?.let { e -> (e - DEC1) / DAY }) }

    @Test fun frontTimeIsCutWhereTheRemapStarts() {
        val across = listOf(stay(wren, DEC1 - 2 * DAY, DEC1 + 3 * DAY))
        fun past(p: String) = short(lineage(remap("replaced", wren, ember, past = p)).fronts(across))
        assertEquals(listOf(Triple("Wren", -2L, 0L), Triple("Ember", 0L, 3L)), past("keep"))
        assertEquals(listOf(Triple("Ember", -2L, 3L)), past("heirs")) // one person all along: no cut
        assertEquals(listOf(Triple("Wren", -2L, 0L), Triple("Ember", -2L, 0L), Triple("Ember", 0L, 3L)), past("both"))
        // both carry on: from the remap on, the time is Wren's own (D-530)
        assertEquals(listOf(Triple("Wren", -2L, 0L), Triple("Ember", -2L, 0L), Triple("Wren", 0L, 3L)),
            short(lineage(remap("shared", wren, ember, past = "both")).fronts(across)))
    }

    @Test fun nobodyIsCountedTwiceForTheSameTime() {
        val l = lineage(Remap(Change(listOf(wren), listOf(ember), "shared", "both"), Change(listOf(kit), listOf(moss), "replaced")))
        val rows = listOf(stay(wren, DEC1 - 2 * DAY, DEC1 - DAY), stay(kit, DEC1 - 4 * DAY, DEC1 - DAY), stay(moss, DEC1 - 3 * DAY, null))
        assertEquals(listOf(Triple("Moss", -4L, -1L), Triple("Moss", -1L, null), Triple("Wren", -2L, -1L), Triple("Ember", -2L, -1L)), short(l.fronts(rows)))
        // time that reads as several stays with who was recorded
        assertEquals(listOf(Triple("Wren", -2L, -1L)), short(l.fronts(rows, single = true)).filter { it.first != "Moss" })
        val group = listOf(stay(wren, DEC1 - DAY, null, "group"))
        assertEquals(group, l.fronts(group))
    }

    @Test fun anHeirHasReadAsFarAsTheirLineageHas() {
        val l = lineage(remap("replaced", wren, ember))
        assertEquals(listOf(ReadMark(ember, BEFORE, "m2"), ReadMark(moss, 5, "m0")),
            l.marks(listOf(ReadMark(wren, BEFORE, "m2"), ReadMark(ember, BEFORE - 1, "m1"), ReadMark(moss, 5, "m0"))))
    }

    @Test fun historySaysWhoASwitchBelongsTo() {
        fun switch(at: Long, vararg ids: String) = FrontState("$at", at, ids.map { Entry("member", it, "front", false) })
        val m = model(remap("recreated", wren, ember, at = NOW - 3 * HOUR))
        fun lines(m: Model) = FrontStory.lines(listOf(switch(NOW - 5 * HOUR, wren), switch(NOW - 2 * HOUR, moss), switch(NOW - HOUR, wren), switch(NOW, ember)),
            listOf("front"), "front", { it }, { t, id, at, but -> m.subjectName(t, id, at, but) ?: "Someone" }) { t, id, at -> m.lineage?.subject(t, id, at)?.ids ?: listOf(id) }
        assertEquals(listOf("Ember started fronting" to "recorded as Wren", "Moss took over from Ember" to null, "Ember took over from Moss" to "recorded as Wren$late",
            "Ember started fronting" to null), lines(m).map { it.text to m.lineage!!.subject("member", it.subjectId, it.at)?.note(m::memberName) })
        assertEquals("Wren started fronting", lines(model()).first().text)
    }

    @Test fun fiveHundredRecordsAskCoreNothingMore() {
        var asked = 0
        val p = projected(listOf(Remap(Change(listOf(wren), listOf(ember), "replaced"), Change(listOf(kit), listOf(ash, kai), "recreated"))))
        val l = Lineage.of(p, ME, NOW, null) { rows, items, at, reading -> asked++; lineageResolveMany(rows, items, at, reading) }!!
        assertEquals(2, asked) // whose records are, and who everyone is now
        val who = listOf(wren, kit, moss, ember)
        val one = { i: Int -> l.byline(ME, listOf(who[i % 4]), BEFORE - i * 1000L) }
        repeat(500) { one(it) } // warm
        val start = System.nanoTime()
        repeat(500) { one(it) }
        val took = (System.nanoTime() - start) / 1_000_000.0
        assertEquals(2, asked)
        if (System.getenv("PERF") == "1") assertTrue("500 rows took $took ms", took < 16)
    }

    // D-443: "whose is this record" and "who is this now" are answered in Lineage.kt; nothing else reads remap rows.
    private val reads = Regex("""["']remap(_entry|_member)?["']|\blineageResolve(Many)?\b|\bcountGroups\b|\.remaps\(""")
    @Test fun onlyTheListedFilesReadRemapRows() {
        val root = listOf("src/main/kotlin", "app/src/main/kotlin").map(::File).first { it.isDirectory }
        val readers = root.walkTopDown().filter { it.extension == "kt" && reads.containsMatchIn(it.readText()) }
            .map { it.relativeTo(root).invariantSeparatorsPath.removePrefix("garden/vayne/chorus/") }.toSet()
        assertEquals(setOf(
            "data/Lineage.kt", // whose a record is: hands the rows to core
            "data/Chorus.kt", // the remap screen's own list, from core's `remaps`
            "data/Remap.kt", // the draft it hands to core's preview
            "ui/RemapReview.kt", // the remap a conflict in that preview names
        ), readers)
        for (bad in listOf("""rows("remap")""", """table("remap_entry")""", "lineageResolveMany(x)", "countGroups(x)", "chorus.remaps()")) assertTrue(bad, reads.containsMatchIn(bad))
    }
}
