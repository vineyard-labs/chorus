package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class RelationMoreTest {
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
        val next = ops.first { it.payload.has("supersedes") }.payload
        assertEquals("r", next.getString("supersedes"))
        assertEquals(100L, next.getLong("since_at"))
        assertFalse(next.getBoolean("certain"))
        assertTrue(next.has("act") && next.isNull("act"))
        assertFalse(next.getBoolean("inseparable"))
        assertEquals(4, next.getInt("priority"))
        assertNotEquals("r", ops[1].entity)
        assertEquals(listOf("uncertain", "future", "unchecked", "display"),
            RelationMore.lines(JSONObject("""{"uncertain_warning":"uncertain","conditional":["future"],
                "incomplete_warning":"unchecked","display":["display"]}""")))
    }
}
