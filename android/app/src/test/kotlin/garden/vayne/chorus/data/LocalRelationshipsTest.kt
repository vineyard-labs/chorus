package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Test

class LocalRelationshipsTest {
    @Test fun groupPickerBuildsBothPairShapesAndMixedRows() {
        for (symmetric in listOf(true, false)) {
            val draft = JSONObject("""{"type":{"is_symmetric":$symmetric,"arity":"pair"},"kind":"group","id":"g",
                "type_id":"t","targets":[{"kind":"group","id":"h"}]}""")
            fun payload() = JSONObject(uniffi.chorus_ffi.relationshipPicker(draft.toString())).getJSONArray("patches").getJSONObject(0)
            assertEquals("v2", payload().getString("form"))
            assertEquals(if (symmetric) "peer" else "from", payload().getJSONArray("ends").getJSONObject(0).getString("role"))
            assertEquals(if (symmetric) "peer" else "to", payload().getJSONArray("ends").getJSONObject(1).getString("role"))
            draft.put("kind","member")
            assertEquals("group", payload().getJSONArray("ends").getJSONObject(1).getString("kind"))
            draft.getJSONObject("type").put("arity","group")
            draft.getJSONArray("targets").put(JSONObject("""{"kind":"member","id":"m"}"""))
            assertEquals(3, payload().getJSONArray("ends").length())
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
            assertEquals("Garden and Hill", view("m").rows.single().name)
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
