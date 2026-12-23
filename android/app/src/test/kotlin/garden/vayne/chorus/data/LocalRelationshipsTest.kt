package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class LocalRelationshipsTest {
    /** What web's identity.test.ts and core's own test run: every picker draft and every row as read from an end. */
    @Test fun everySharedRelationshipCase() {
        val cases = JSONArray(java.io.File(System.getProperty("chorus.fixtures"), "relationship_picker.json").readText())
        assertTrue(cases.length() > 30)
        for (i in 0 until cases.length()) {
            val case = cases.getJSONObject(i)
            val input = case.getJSONObject("input").toString()
            if (case.optString("call") == "rows")
                assertTrue(case.getString("name"), case.getJSONArray("output").similar(JSONArray(uniffi.chorus_ffi.relationshipRows(input))))
            else assertTrue(case.getString("name"), case.getJSONObject("output").similar(JSONObject(uniffi.chorus_ffi.relationshipPicker(input))))
        }
    }

    @Test fun directGroupsHaveNamesAndEditableRows() {
        for ((a, b) in listOf("peer" to "peer", "from" to "to")) {
            val p = JSONObject("""{"rows":{
              "member":{"m":{"exists":true,"fields":{"name":"May"}}},
              "member_group":{"g":{"exists":true,"fields":{"name":"Garden","kind":"group"}},
                              "h":{"exists":true,"fields":{"name":"Hill","kind":"group"}}},
              "relationship_type":{"t":{"exists":true,"fields":{"name":"Guide","inverse_name":"Guided"}}},
              "relationship":{"r":{"exists":true,"fields":{"type_id":"t","form":"v2","ends":[
                {"kind":"group","id":"g","role":"$a"},{"kind":"group","id":"h","role":"$b"}]}}}}}""")
            fun view(id: String) = LocalRelationships.view(Model.parse(p, "acct"), id, 10)
            assertEquals("Hill", view("g").rows.single().name)
            assertEquals(if (b == "to") "Guided" else "Guide", view("h").rows.single().type)
            assertEquals(emptyList<RelationshipRow>(), view("m").rows)
            val fields = RelationMore.fields(p, "r")!!
            val ends = fields.getJSONArray("ends")
            ends.put(JSONObject("""{"kind":"member","id":"m","role":"$a"}"""))
            assertEquals(if (a == "from") "Hill (with Garden)" else "Garden and Hill", view("m").rows.single().name)
            ends.remove(1)
            assertEquals("Garden", view("m").rows.single().name)
            assertEquals("v2", RelationMore.plan("r", fields, JSONObject().put("note","Hi"), false, 10, null) { "op" }.single().payload.getString("form"))
            fields.put("until_at", 5)
            assertEquals(true, view("g").pairs.single().ended)
        }
    }
    @Test fun aGroupRowFollowsAMemberWhoWasRemapped() {
        val f = LineageFixture
        val (type, garden, row) = listOf(1, 2, 3).map(f::recordId)
        val ends = org.json.JSONArray("[{\"role\":\"from\",\"kind\":\"member\",\"id\":\"${f.wren}\"},{\"role\":\"to\",\"kind\":\"group\",\"id\":\"$garden\"}]")
        val m = f.model(f.remap("replaced", f.wren, f.ember), more = listOf(
            LineageFixture.Op(f.BEFORE, "reltype.set", type, JSONObject().put("name", "Guide").put("is_symmetric", false)),
            LineageFixture.Op(f.BEFORE, "group.create", garden, JSONObject().put("name", "Garden").put("kind", "group")),
            LineageFixture.Op(f.BEFORE, "relationship.set", row, JSONObject().put("form", "v2").put("type_id", type).put("ends", ends))))
        assertEquals("Garden", LocalRelationships.rows(m, f.ember).single().name)
        assertEquals("Ember", LocalRelationships.rows(m, garden).single().name)
        assertEquals(emptyList<RelationshipRow>(), LocalRelationships.rows(m, f.wren))
    }

    private val f = LineageFixture
    private val type = f.recordId(1)
    private val effect = f.recordId(2)
    private val garden = f.recordId(3)
    private val hill = f.recordId(4)
    private val row = f.recordId(5)

    /** Garden, Hill, a type that only describes, one with an effect, and one row between [ends]. */
    private fun grouped(of: String, vararg ends: Triple<String, String, String>, remap: LineageFixture.Remap? = null) = f.model(*listOfNotNull(remap).toTypedArray(), more = listOf(
        LineageFixture.Op(f.BEFORE, "group.create", garden, JSONObject().put("name", "Garden").put("kind", "group")),
        LineageFixture.Op(f.BEFORE, "group.create", hill, JSONObject().put("name", "Hill").put("kind", "group")),
        LineageFixture.Op(f.BEFORE, "reltype.set", type, JSONObject().put("name", "Oversees").put("inverse_name", "Overseen by").put("is_symmetric", false)),
        LineageFixture.Op(f.BEFORE + 1, "reltype.set", type, JSONObject().put("arity", "group").put("directional", true)),
        LineageFixture.Op(f.BEFORE, "reltype.set", effect, JSONObject().put("name", "Guide").put("is_symmetric", false)),
        LineageFixture.Op(f.BEFORE + 1, "reltype.set", effect, JSONObject().put("see", "forward")),
        LineageFixture.Op(f.BEFORE + 2, "relationship.set", row, JSONObject().put("form", "v2").put("type_id", of).put("ends",
            JSONArray(ends.map { (role, kind, id) -> JSONObject().put("role", role).put("kind", kind).put("id", id) })))))

    @Test fun someoneBesideYouIsNotOnTheOtherSide() { // H1
        val m = grouped(type, Triple("from", "group", garden), Triple("from", "group", hill), Triple("to", "member", f.wren))
        val here = LocalRelationships.view(m, garden, f.NOW)
        assertEquals("Wren (with Hill)" to "Oversees", here.rows.single().let { it.name to it.type })
        val pair = here.pairs.single()
        assertEquals("Garden and Hill → Wren", pair.title)
        assertEquals("Garden, Hill and Wren", pair.everyone)
        assertEquals(listOf("Garden and Hill", "Wren"), pair.sides)
        assertEquals("Garden and Hill" to "Overseen by", LocalRelationships.rows(m, f.wren).single().let { it.name to it.type })
    }

    @Test fun anEndedMemberKeepsTheirNameInAGroupRow() { // M1
        val m = grouped(type, Triple("from", "group", garden), Triple("to", "member", f.wren), remap = f.remap("ended", f.wren))
        val line = LocalRelationships.rows(m, garden).single()
        assertEquals("Wren", line.name)
        assertNull(line.otherId)
    }

    @Test fun twoMembersAreAnOrdinaryPairHoweverTheRowWasStored() { // M2
        val m = grouped(type, Triple("from", "member", f.wren), Triple("to", "member", f.ember))
        val view = LocalRelationships.view(m, f.wren, f.NOW)
        assertEquals(f.ember, view.rows.single().otherId)
        assertEquals(true, view.rows.single().inside)
        assertEquals(false, view.pairs.single().explicit) // in the main list, so not again under Advanced
    }

    @Test fun onlyARowOfATypeWithAnEffectWaitsForTheGrant() { // M3, L1
        fun line(of: String, vararg ends: Triple<String, String, String>) = LocalRelationships.rows(grouped(of, *ends), ends[0].third).single()
        val group = arrayOf(Triple("from", "member", f.wren), Triple("to", "group", garden))
        assertEquals(true to false, line(type, *group).let { it.groups to it.needs })
        assertEquals(true to true, line(effect, *group).let { it.groups to it.needs })
        assertEquals(false, line(type, Triple("from", "member", f.wren), Triple("to", "member", f.ember)).groups)
    }

    @Test fun projectionFiltersDeletedLinksAndUsesInverseLabels() {
        val p = JSONObject("""{"rows":{
            "member":{"kai":{"exists":true,"fields":{"name":"Kai"}},"rin":{"exists":true,"fields":{"name":"Rin"}}},
            "relationship_type":{
                "sibling":{"exists":true,"fields":{"name":"Sibling","is_symmetric":true}},
                "mentor":{"exists":true,"fields":{"name":"Mentor","inverse_name":"Mentee"}},
                "gone":{"exists":true,"fields":{"name":"Old","deleted_at":1}}},
            "relationship":{
                "dual":{"exists":true,"fields":{"form":"v2","type_id":"dual","ends":[{"id":"kai"},{"id":"rin"}]}},
                "old":{"exists":true,"fields":{"form":"v2","type_id":"old","deleted_at":1}},
                "one":{"exists":true,"fields":{"from_member_id":"kai","to_kind":"member","to_id":"rin","type_id":"mentor","note":"Helpful"}},
                "two":{"exists":true,"fields":{"from_member_id":"rin","to_kind":"member","to_id":"kai","type_id":"sibling"}},
                "three":{"exists":true,"fields":{"from_member_id":"kai","to_kind":"external","to_label":"Sam","type_id":"sibling"}},
                "deleted":{"exists":true,"fields":{"from_member_id":"kai","to_kind":"member","to_id":"rin","type_id":"mentor","deleted_at":5}},
                "broken":{"exists":true,"fields":{"from_member_id":"kai","to_kind":"member","type_id":"mentor"}}
            }}}""")
        val model = Model.parse(p, "acct")
        assertEquals(setOf("dual", "mentor", "sibling"), model.relationships.map { it.typeId }.toSet())
        assertEquals(listOf("mentor", "sibling"), model.relationshipTypes.map { it.id })
        assertEquals(setOf(ProfileLink("one", "Mentor", "Rin", "Helpful"),
            ProfileLink("two", "Sibling", "Rin", null), ProfileLink("three", "Sibling", "Sam", null)),
            LocalRelationships.forMember(model, "kai").toSet())
        assertEquals("Mentee", LocalRelationships.forMember(model, "rin").first().type)
        // F6.5 rows: our own members first, then people elsewhere (outside Chorus by their label)
        val rows = LocalRelationships.rows(model, "kai")
        assertEquals(listOf("Rin", "Rin", "Sam"), rows.map { it.name })
        assertEquals(listOf(true, true, false), rows.map { it.inside })
        assertEquals(listOf(true, false), rows.filter { it.inside }.map { it.outgoing })
    }

    @Test fun queuedPayloadsStayPrivateAndIdentifyTheTarget() {
        val link = LocalRelationships.linkPayload("kai", "mentor", "rin", null, "Helpful")
        assertEquals("member", link.getString("to_kind"))
        assertEquals("rin", link.getString("to_id"))
        assertEquals("private", link.getJSONObject("visibility").getString("mode"))
        val external = LocalRelationships.linkPayload("kai", "mentor", null, "Sam", null)
        assertEquals("external", external.getString("to_kind"))
        assertEquals("Sam", external.getString("to_label"))
        assertEquals("Mentor", LocalRelationships.typePayload("Mentor", null, true).getString("inverse_name"))
    }
}
