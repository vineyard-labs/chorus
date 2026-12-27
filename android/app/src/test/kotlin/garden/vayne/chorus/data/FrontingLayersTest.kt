package garden.vayne.chorus.data

import org.junit.Assert.*
import org.junit.Test

class FrontingLayersTest {
    @Test fun onlyValidSelectionsProduceAnAccountPrefAndDefaultsResetIt() {
        assertNull(FrontingLayers.plan("id", emptyList()))
        assertNull(FrontingLayers.plan("id", List(17) { it.toString() }))
        assertNotNull(FrontingLayers.plan("id", List(16) { it.toString() }))
        val op = FrontingLayers.plan("id", listOf("present"))!!
        assertEquals("pref.set", op.kind)
        assertNull(op.entity)
        assertEquals("", op.payload.getString("device"))
        assertEquals("identity.fronting_layers", op.payload.getString("key"))
        assertEquals("present", op.payload.getJSONArray("value").getString(0))
        val reset = FrontingLayers.plan("id", listOf("cocon", "front"))!!.payload
        assertTrue(reset.has("value") && reset.isNull("value"))
    }

    @Test fun eachRelevantCapabilityAloneFetchesDevices() {
        for (cap in listOf("ident1", "ident4", "ident4m")) assertTrue(RelationMore.reviewDevicesEnabled(listOf(cap)))
        assertFalse(RelationMore.reviewDevicesEnabled(listOf("ident3")))
    }

    @Test fun pickerLeavesOutBothBuiltInsAndKeepsCustomNames() {
        val templates = typeTemplates("acct")
        val types = templates.values.map { RelationshipType(it.id, "Contains", null, false) }
        assertEquals(setOf("equivalent", "overseer").map { templates.getValue(it).id }.toSet(),
            LocalRelationships.pickerTypes(types, "acct").map { it.id }.toSet())
    }
}
