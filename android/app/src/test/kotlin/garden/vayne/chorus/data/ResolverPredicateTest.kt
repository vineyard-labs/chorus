package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class ResolverPredicateTest {
    @Test fun onlyLiveOwnMaintainersSelectCore() {
        val f = LineageFixture
        val p = f.projected(listOf(f.remap("ended", f.wren)))
        val remaps = p.getJSONObject("rows").getJSONObject("remap")
        val fields = remaps.getJSONObject(remaps.keys().next()).getJSONObject("fields")
        assertFalse(Model.parse(p, f.ME).acting)
        fields.put("maintainer_id", f.ash)
        assertTrue(Model.parse(p, f.ME).acting)
        assertFalse(Model.parse(p, "other").acting)
        fields.put("reversed_at", f.NOW)
        assertFalse(Model.parse(p, f.ME).acting)
    }

    @Test fun pendingResetWinsOverStoredLayers() {
        val prefs = JSONObject("""{"me||identity.fronting_layers":{"exists":true,"fields":{"value":["present"]}}}""")
        val p = JSONObject().put("rows", JSONObject().put("pref", prefs))
        assertFalse(Model.parse(p, "other").acting)
        assertTrue(Model.parse(p, "me").acting)
        prefs.put("||identity.fronting_layers", JSONObject("""{"exists":true,"fields":{"value":null}}"""))
        assertFalse(Model.parse(p, "me").acting)
    }

    @Test fun stableLinkHiddenFromBothProfilesButOtherRowsRemain() {
        val type = typeTemplates("acct").getValue("contains").id
        val stable = uniffi.chorus_ffi.containsRowId("acct", "m")
        val p = JSONObject("""{"rows":{
          "member":{"m":{"exists":true,"fields":{"name":"May"}}},
          "member_group":{"g":{"exists":true,"fields":{"name":"Garden","kind":"group"}}},
          "relationship_type":{"$type":{"exists":true,"fields":{"name":"Contains"}}},
          "relationship":{"$stable":{"exists":true,"fields":{"type_id":"$type","form":"v2","ends":[
            {"kind":"member","id":"m","role":"from"},{"kind":"group","id":"g","role":"to"}]}}}}}""")
        val links = p.getJSONObject("rows").getJSONObject("relationship")
        links.put("other", links.getJSONObject(stable))
        val model = Model.parse(p, "acct")
        assertTrue(model.acting)
        for (id in listOf("m", "g")) {
            val view = LocalRelationships.view(model, id, 0)
            assertEquals(listOf("other"), view.rows.map { it.id })
            assertEquals(listOf("other"), view.pairs.map { it.id })
        }
    }
}
