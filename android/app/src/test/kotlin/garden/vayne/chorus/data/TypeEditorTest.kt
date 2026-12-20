package garden.vayne.chorus.data

import garden.vayne.chorus.ui.TypeEditorState
import garden.vayne.chorus.ui.summary

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class TypeEditorTest {
    @Test fun explicitOffPurposesSurviveAnEditAndConcurrentUpdates() {
        val fields = JSONObject("""{"name":"Helper","present":"off"}""")
        val draft = TypeDraft("t", fields, fields).withPurpose("access", "both")
        assertEquals("off", draft.change().getJSONObject("effects").getJSONObject("present").getString("mentions"))
        val live = JSONObject("""{"name":"Helper","present":{"reading":"forward"}}""")
        val merged = draft.rebase(live).patches().single().getJSONObject("present")
        assertEquals("forward", merged.getString("reading"))
        assertEquals("both", merged.getString("access"))
        assertFalse(merged.has("mentions"))
    }

    @Test fun replanKeepsConcurrentPurposeAndLabelChanges() {
        val old = JSONObject("""{"name":"A","present":{"reading":"both","access":"back"}}""")
        val draft = TypeDraft("t", old, old).set("present", JSONObject("""{"reading":"both","access":"forward"}"""))
        val next = draft.rebase(JSONObject("""{"name":"B","present":{"reading":"off","access":"back"}}"""))
        assertEquals("B", next.text("name"))
        assertEquals("off", next.patches().single().getJSONObject("present").getString("reading"))
        assertEquals("forward", next.patches().single().getJSONObject("present").getString("access"))
    }

    @Test fun screenVisibilityAndReviewCopy() {
        val one = TypeImpact(JSONObject("""{"total_rows":1}"""))
        val basic = TypeEditorState(false, true, one, 1)
        assertFalse(basic.showRules)
        assertFalse(basic.canDelete)
        assertEquals("In use by 1 relationship. Remove or change those relationships before deleting this type.", basic.inUse)
        assertEquals("Apply to 1 relationship", basic.applyLabel)
        assertTrue(basic.canReview)
        val blocked = TypeEditorState(true, false, TypeImpact(JSONObject("""{"blocking_rows":["secret"]}""")), 0)
        assertTrue(blocked.showRules)
        assertFalse(blocked.rulesEnabled)
        assertFalse(blocked.canReview)
        assertEquals("1 relationship doesn't fit this shape. Change or remove it first.", blocked.conflict)
        val many = TypeEditorState(true, true, TypeImpact(JSONObject("""{"total_rows":2,"blocking_rows":["a","b"]}""")), 0)
        assertEquals("2 relationships don't fit this shape. Change or remove them first.", many.conflict)
        assertEquals("Apply to 2 relationships", many.applyLabel)
        assertTrue(many.rulesEnabled)
        assertFalse(many.canDelete)
        assertEquals("Sees chats · Speaks · Reads kept messages · Excluded together · Counts as present · One shown at a time · Shown fronting · Same side · Listed · Shows posts · Priority 25",
            typeTemplates("us").getValue("dual").draft("dual").set("see_messages", "both")
                .set("inseparable", true).set("shown", "both").set("listed", "both").set("posts", "both").summary())
    }

    @Test fun reviewSurvivesUnrelatedModelUpdatesOnly() {
        val p = LineageFixture.projected(emptyList())
        val before = Model.parse(p, LineageFixture.ME)
        p.getJSONObject("rows").put("message", JSONObject())
        val chat = Model.parse(p, LineageFixture.ME, previous = before)
        assertEquals(before.typeEditorKey, chat.typeEditorKey)
        p.getJSONObject("rows").put("relationship_type", JSONObject())
        val edited = Model.parse(p, LineageFixture.ME, previous = chat)
        assertNotEquals(chat.typeEditorKey, edited.typeEditorKey)
    }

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
