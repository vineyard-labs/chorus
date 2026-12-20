package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class TypeEditorTest {
    @Test fun unrestrictedV1AndAsymmetricTemplateEndsMatchTheForm() {
        val legacy = TypeDraft("t")
        assertEquals(listOf("member", "group"), legacy.kinds("from"))
        val overseer = typeTemplates("us").getValue("overseer").draft("overseer")
        assertEquals(listOf("member"), overseer.symmetric(false).kinds("from"))
        assertEquals(listOf("member", "group"), overseer.symmetric(false).kinds("to"))
    }

    @Test fun modelBridgeHandlesAnEmptyAccountAndStoredTerminology() {
        val projection = JSONObject("""{"rows":{"system":{"us":{"exists":true,"fields":{
            "terminology":{"system":["collective","collectives"]}}}}},"sets":{}}""")
        val model = Model.parse(projection, "us").forExclusionEditor(projection, "us")
        val result = model.previewType("us", TypeDraft("t").set("name", "Sibling"))
        assertEquals("What this type will do", result.title)
        assertTrue(result.lines.first().startsWith("Name only."))
        assertTrue(result.lines.last().contains("collective"))
    }

    @Test fun realCorePreviewsEachStarterAndRejectsIncompatibleEnds() {
        val templates = typeTemplates("us")
        assertEquals(setOf("dual", "contains", "equivalent", "overseer"), templates.keys)
        val cfg = """{"config":{"account_id":"us","members":{"a":{"id":"a"},"b":{"id":"b"}},
            "types":{"t":{"id":"t","directional":true}},"relations":[{"id":"r","type_id":"t",
            "ends":[{"role":"from","kind":"member","id":"a"},{"role":"to","kind":"member","id":"b"}]}]}}"""
        fun preview(d: TypeDraft) = TypeImpact(JSONObject(uniffi.chorus_ffi.identityPreviewType(
            cfg, """{"at":0,"names":{"a":"Ember","b":"Kai","t":"Friend"}}""", d.change().toString())))
        for ((key, template) in templates) {
            val d = template.draft(key)
            assertTrue(key, d.valid)
            assertEquals(2, d.patches().size)
            assertEquals(key !in setOf("dual", "contains"), d.canDelete(0))
            val result = preview(d)
            assertTrue(result.allowed)
            assertFalse(result.review)
            assertEquals("What this type will do", result.title)
            assertTrue(result.lines.isNotEmpty())
        }
        val friend = TypeDraft("t").set("name", "Friend").set("see", "forward")
        assertEquals(listOf("r"), preview(friend.symmetric(true).set("see", "both")).blockers)
        val review = preview(friend)
        assertEquals(1, review.count)
        assertTrue(review.lines.any { "Ember" in it && "Kai" in it })
    }

    @Test fun basicRenameDoesNotOverwriteAdvancedFields() {
        val fields = JSONObject("""{"name":"Old","is_symmetric":false,"priority":9,"see":"both"}""")
        val rename = TypeDraft("t", fields, fields).set("name", "New")
        assertEquals(setOf("name"), rename.patches().single().keys().asSequence().toSet())
        assertEquals("both", rename.change().getJSONObject("effects").getString("see"))
        assertFalse(rename.set("ends", JSONObject()).valid)
    }

    @Test fun android_type_editor_basic_advanced_and_d535_preview() {
        val basic = TypeDraft("t").set("name", "Sibling")
        assertEquals(1, basic.patches().size)
        assertFalse(basic.patches().single().has("priority"))
        assertTrue(basic.canDelete(0))
        assertFalse(basic.canDelete(1))
        val advanced = basic.set("see", "forward").set("priority", 20)
        assertEquals("forward", advanced.change().getJSONObject("effects").getString("see"))
        assertEquals(20, advanced.patches().last().getInt("priority"))
        assertFalse(advanced.set("priority", 1001).valid)
        assertFalse(advanced.symmetric(true).valid)
        assertTrue(advanced.symmetric(true).set("see", "both").valid)
        val preview = TypeImpact(JSONObject("""{"total_rows":2,"blocking_rows":[],"banner":["two"],
            "conditional":["later"],"incomplete_warning":"verbatim","display":["lists"]}"""))
        assertTrue(preview.review)
        assertEquals(listOf("two", "Conditional or future changes", "later", "verbatim",
            "Display and lists", "lists"), preview.lines)
        assertFalse(TypeImpact(JSONObject("""{"blocking_rows":["r"]}""")).allowed)
    }
}
