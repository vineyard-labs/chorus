package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RelationMoreTest {
    @Test fun reviewMustStillMatchAtSaveAndAtBatchTime() {
        val first = listOf("old")
        assertFalse(RelationMore.canCommit(false, first, first))
        assertFalse(RelationMore.canCommit(true, first, listOf("changed")))
        assertTrue(RelationMore.canCommit(true, first, first))
        val live = JSONObject().put("since_at", 5L)
        assertTrue(RelationMore.canRecord(live, 6, true))
        assertFalse(RelationMore.canRecord(live, 5, true))
        assertTrue(RelationMore.unchanged(JSONObject(), "present", JSONObject().put("access", "inherit")))
        assertFalse(RelationMore.unchanged(JSONObject().put("act", JSONObject.NULL), "act", "inherit"))
        assertEquals("both", RelationMore.direction(JSONObject().put("forward", true).put("back", true)))
        assertEquals("custom", RelationMore.direction(JSONObject().put("forward", true).put("back", false)))
        assertFalse(RelationMore.canRecord(live, 4, true))
        assertFalse(RelationMore.canRecord(live, 5, false))
        assertFalse(RelationMore.canRecord(JSONObject().put("until_at", 5), 5, true))
        fun checkBatch(ok: Boolean, current: JSONObject?) = runCatching {
            RelationMore.checkWrite(ok, live, current, null, null)
        }.isSuccess
        assertFalse(checkBatch(false, live))
        assertFalse(checkBatch(true, JSONObject()))
        assertTrue(checkBatch(true, live))
        assertTrue(runCatching { RelationMore.lines(JSONObject("""{"blocking_rows":["x"]}""")) }.isFailure)
        assertEquals(listOf("impossible"), RelationMore.lines(JSONObject("""{"banner":["impossible"]}""")))
    }

    @Test fun unsupportedConditionsStayWholeAndBodyHasNoExplicitFront() {
        for (raw in listOf("""{"not":true}""", """{"any":[false]}""", """{"present":{"who":"anyone"}}"""))
            assertNull(RelationMore.clauses(JSONObject(raw)))
        val here = RelationMore.presence("member", "a", "", emptyList())
        assertFalse(here.getJSONObject("present").has("front"))
        assertEquals(1, RelationMore.clauses(here)!!.size)
    }
    @Test fun mixedLegacyNoteAndDirectionEditsKeepVersionsSeparate() {
        val old = JSONObject("""{"from_member_id":"a","to_kind":"member","to_id":"b","type_id":"t",
            "present":{"reading":{"forward":true,"back":false},"access":"both"}}""")
        val edited = RelationMore.withDirection(old.getJSONObject("present").getJSONObject("reading"), "forward", "inherit")
        val purposes = JSONObject(old.getJSONObject("present").toString()).put("reading", edited)
        val patch = JSONObject().put("note", "updated").put("present", purposes)
        val ops = RelationMore.plan("r", old, patch, false, 100L, null) { "id" }
        assertEquals(2, ops.size)
        assertEquals("updated", ops.first().payload.getString("note"))
        assertFalse(ops.last().payload.has("note"))
        val saved = ops.last().payload.getJSONObject("present")
        assertEquals("both", saved.getString("access"))
        assertEquals("inherit", saved.getJSONObject("reading").getString("forward"))
        assertFalse(saved.getJSONObject("reading").getBoolean("back"))
        assertTrue(old.getJSONObject("present").getJSONObject("reading").getBoolean("forward"))
    }

    @Test fun android_row_more_conditions_v3_inherit_and_semantic_save() {
        val fields = JSONObject("""{"type_id":"t","from_member_id":"a","to_kind":"member","to_id":"b",
            "see":"both","act":null,"inseparable":false,"note":"before","priority":4}""")
        val condition = RelationMore.presence("member", "a", "body", listOf("front"))
        assertEquals("a", condition.getJSONObject("present").getJSONObject("who").getString("member"))
        val patch = JSONObject().put("see", "inherit").put("certain", false).put("condition", condition)
        var n = 0
        fun plan(record: Boolean) = RelationMore.plan("r", fields, patch, record, 100L,
            if (record) JSONObject().put("kind", "note") else null) { "id${n++}" }
        val edit = plan(false).single()
        assertEquals("r", edit.entity)
        assertEquals("inherit", edit.payload.getString("see"))
        assertFalse(edit.payload.has("act"))
        val ops = plan(true)
        assertEquals(100L, ops.first().payload.getLong("until_at"))
        assertEquals("post.create", ops.last().kind)
        assertEquals(3, ops.size)
        assertEquals("v2", ops[1].payload.getString("form"))
        assertEquals(2, ops[1].payload.getJSONArray("ends").length())
        val next = ops.first { it.payload.has("supersedes") }.payload
        assertEquals("r", next.getString("supersedes"))
        assertEquals(100L, next.getLong("since_at"))
        assertFalse(next.getBoolean("certain"))
        assertTrue(next.has("act") && next.isNull("act"))
        assertFalse(next.getBoolean("inseparable"))
        assertEquals(4, next.getInt("priority"))
        assertNotEquals("r", ops[1].entity)
        assertEquals(listOf("uncertain", "Conditional or future changes", "future", "unchecked", "Display and lists", "display"),
            RelationMore.lines(JSONObject("""{"uncertain_warning":"uncertain","conditional":["future"],
                "incomplete_warning":"unchecked","display":["display"]}""")))
    }
}
