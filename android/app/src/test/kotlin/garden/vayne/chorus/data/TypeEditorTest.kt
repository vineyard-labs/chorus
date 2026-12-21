package garden.vayne.chorus.data

import garden.vayne.chorus.ui.TypeEditorState
import garden.vayne.chorus.ui.summary

import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

class TypeEditorTest {
    @Test fun peerDirectionSupportsTwoNamesAndRoundTripsThroughOneWay() {
        val fields = JSONObject("""{"name":"Teacher","inverse_name":"Student","is_symmetric":false,
            "directional":false,"ends":{"peer":["member"]}}""")
        val peer = TypeDraft("t", fields, fields)
        assertFalse(peer.same)
        assertFalse(peer.directional)
        assertTrue(peer.valid)
        assertEquals(listOf("peer"), peer.roles)
        val one = peer.withDirection(true)
        assertTrue(one.directional)
        assertFalse(one.same)
        assertEquals(listOf("member"), one.kinds("from"))
        assertEquals(listOf("member"), one.kinds("to"))
        assertTrue(one.withDirection(false).patches().isEmpty())
        val named = one.withDirection(false)
        assertEquals("Student", named.text("inverse_name"))
        assertFalse(named.same)
        assertFalse(named.symmetric(true, basic = false).symmetric(false, basic = false).directional)
        assertFalse(named.symmetric(true).withDirection(true).same)
        val legacy = TypeDraft("l").set("name", "Guide")
        assertTrue(legacy.directional)
        assertFalse(legacy.symmetric(true).directional)
        assertFalse(legacy.symmetric(true).patches().single().has("directional"))
        assertFalse(legacy.withDirection(false).same)
    }

    @Test fun onlyLaggingPeersOnFirstIdent4Edit() {
        val f = LineageFixture
        val input = JSONObject("""{"me":{"account":{"id":"${f.ME}"},"needs":[],"devices":[
            {"id":"here","name":"Here"},{"id":"old","name":"Phone","caps":[]},
            {"id":"other","name":"Tablet","caps":["ident4m"]},{"id":"new","name":"Laptop","caps":["ident4"]}]},
            "device":"here","snapshot":"sheet","enabled":["ident4"],"now":${f.NOW}}""")
        val op = DualOp(f.kai, "reltype.set", f.ash, JSONObject().put("see", "forward")).json(f.ME)
        val ops = org.json.JSONArray().put(op)
        input.put("ops", ops)
        uniffi.chorus_ffi.CoreReplica("here", 1u).use { replica ->
            fun lines() = replica.relationshipWarnings(input.toString())
            assertEquals("""["Phone will be read-only until it updates Chorus.","Tablet will be read-only until it updates Chorus."]""", lines())
            val needs = input.getJSONObject("me").getJSONArray("needs")
            needs.put("ident4")
            assertEquals("[]", lines())
            needs.remove(0)
            op.put("payload", JSONObject().put("name", "Guide"))
            assertEquals("[]", lines())
            op.put("payload", JSONObject().put("see", "forward"))
            replica.createBatch(ops.toString(), """{"now":${f.NOW}}""")
            assertEquals("[]", lines())
        }
    }

    @Test fun starterWriteGateMatchesCoreNeeds() {
        val f = LineageFixture
        for ((key, template) in typeTemplates(f.ME)) {
            val draft = template.draft(key)
            val ops = draft.patches().mapIndexed { i, patch ->
                LineageFixture.Op(f.NOW + i, "reltype.set", template.id, patch)
            }
            val needs = uniffi.chorus_ffi.needsForOps("[]", f.ops(emptyList(), ops), """["ident4"]""")
            assertEquals(key, key != "contains", "ident4" in needs)
            val plan = draft.plan(JSONObject(), false, null) { TypeImpact(JSONObject()) }
            assertEquals(key, "ident4" in needs, plan is TypePlan.Refused)
            // A partial projection with v2 fields is not a fresh starter.
            val partial = JSONObject().put("priority", 123)
            assertTrue(template.draft(key, partial).plan(partial, false, null) {
                TypeImpact(JSONObject())
            } is TypePlan.Refused)
            assertTrue(draft.set("priority", 123).plan(JSONObject(), false, null) { error("not writable") } is TypePlan.Refused)
        }
    }

    @Test fun symmetryKeepsRoleExclusivityAndLeavesOneWayEffectsForCore() {
        for (role in listOf("from", "to")) {
            val fields = JSONObject("""{"name":"Guide","exclusive":"$role","reciprocal":true,"see":"forward"}""")
            val same = TypeDraft("t", fields, fields).symmetric(true)
            assertTrue(same.fields.getBoolean("exclusive"))
            assertFalse(same.fields.getBoolean("reciprocal"))
            val result = same.plan(fields, true, null, advanced = false) {
                assertEquals("forward", it.change().getJSONObject("effects").getString("see"))
                TypeImpact(JSONObject("""{"blocking_rows":["r"]}"""))
            }
            assertTrue(result is TypePlan.Blocked)
        }
    }

    @Test fun basicRetryNeverReopensNarrowedEnds() {
        val old = JSONObject("""{"name":"Guide","is_symmetric":false}""")
        val live = JSONObject("""{"name":"Guide","directional":true,"ends":{"from":["member"],"to":["member","group"]}}""")
        val draft = TypeDraft("t", old, old)
        val inverse = draft.set("inverse_name", "Learner")
        val first = inverse.plan(live, true, null, advanced = false) { error("conflict") } as TypePlan.Changed
        assertEquals(listOf("member"), first.resume.kinds("from"))
        val retry = first.resume.plan(live, true, null, advanced = false) { error("label only") } as TypePlan.Write
        assertEquals(setOf("inverse_name"), retry.patches.single().keys().asSequence().toSet())
        val hidden = draft.symmetric(true).plan(live, true, null, advanced = false) { error("conflict") } as TypePlan.Changed
        assertTrue(hidden.hidden)
        assertEquals("This type changed on another device. Open it in Advanced to check it.", hidden.message)
        val narrow = TypeDraft("t", live, live)
        assertTrue(narrow.symmetric(true).symmetric(false).patches().isEmpty())
    }

    @Test fun unrelatedEditLeavesStoredLabelFormattingAlone() {
        val stored = JSONObject("""{"name":"  Guide  ","color":"","inverse_name":" Learner ","icon":""}""")
        val patch = TypeDraft("t", stored, stored).set("priority", 7).patches().single()
        assertEquals(setOf("priority"), patch.keys().asSequence().toSet())
    }

    @Test fun planHandlesBothDependentShapeConflictsWithoutLosingTheEdit() {
        val initial = JSONObject("""{"name":"Tutor","is_symmetric":false,"inverse_name":"Pupil"}""")
        val current = JSONObject("""{"name":"Guide","is_symmetric":true,"directional":false,"ends":{"peer":["member"]}}""")
        val opened = TypeDraft("t", initial, initial)
        for (edit in listOf(opened.set("inverse_name", "Student"),
            opened.set("ends", JSONObject("""{"from":["member"],"to":["member","group"]}""")))) {
            val result = edit.plan(current, true, null) { error("conflict must not preview or write") } as TypePlan.Changed
            assertEquals("This type changed on another device. Check your changes and save again.", result.message)
            assertEquals("Guide", result.resume.text("name"))
            assertTrue(result.resume.same)
            assertEquals(listOf("member"), result.resume.kinds("peer"))
            val restored = result.resume.withDirection(true)
            if (edit.text("inverse_name") == "Student") assertEquals("Student", restored.text("inverse_name"))
            else assertEquals(edit.kinds("from"), restored.kinds("from"))
            assertTrue(restored.change().getBoolean("directional"))
        }
    }

    @Test fun renameKeepsRemoteRevocationAndLastGrantDoesNotVetoDeferredPurposes() {
        val old = JSONObject("""{"name":"Old","see":"both","present":{"access":"forward","reading":{"forward":null,"back":false}}}""")
        val current = JSONObject(old.toString()).put("see", "off")
        val draft = TypeDraft("t", old, old)
        val rename = draft.set("name", "New").plan(current, false, null) { error("label only") } as TypePlan.Write
        assertEquals(setOf("name"), rename.patches.single().keys().asSequence().toSet())
        val off = draft.withPurpose("access", "off").plan(current, true, null) {
            assertEquals("off", it.text("see"))
            TypeImpact(JSONObject())
        } as TypePlan.Write
        val map = off.patches.single().getJSONObject("present")
        assertEquals("off", map.getString("access"))
        assertFalse(map.has("chat_alerts"))
        assertEquals(old.getJSONObject("present").getJSONObject("reading").toString(), map.getJSONObject("reading").toString())
    }

    @Test fun basicSymmetryAndApplyPreflightAgainstLiveRows() {
        val fields = JSONObject("""{"name":"Peer","is_symmetric":true}""")
        val draft = TypeDraft("t", fields, fields)
        fun preview(d: TypeDraft, third: Boolean): TypeImpact {
            val extra = if (third) """,{"role":"peer","kind":"member","id":"c"}""" else ""
            val cfg = """{"config":{"account_id":"us","types":{"t":{"id":"t","is_symmetric":true}},
                "members":{"a":{"id":"a"},"b":{"id":"b"},"c":{"id":"c"}},
                "relations":[{"id":"r","type_id":"t","ends":[{"role":"peer","kind":"member","id":"a"},
                {"role":"peer","kind":"member","id":"b"}$extra]}]}}"""
            return TypeImpact(JSONObject(uniffi.chorus_ffi.identityPreviewType(cfg, """{"at":0}""", d.change().toString())))
        }
        assertTrue(draft.symmetric(false).plan(fields, false, null) { preview(it, false) } is TypePlan.Blocked)
        val pair = draft.set("arity", "pair")
        val review = pair.plan(fields, true, null) { preview(it, false) } as TypePlan.Review
        assertTrue(pair.plan(fields, true, review.impact) { preview(it, true) } is TypePlan.Blocked)
        assertTrue(pair.plan(fields, false, review.impact) { error("lost ident4") } is TypePlan.Refused)
        assertTrue(pair.plan(fields, true, review.impact) { preview(it, false) } is TypePlan.Write)
        assertTrue(pair.plan(fields, true, review.impact) {
            TypeImpact(JSONObject("""{"total_rows":1,"incomplete_warning":"new warning"}"""))
        } is TypePlan.Review)
    }

    @Test fun prefOnlyAndMigratedContainsBothReviewOnce() {
        val f = LineageFixture
        val group = f.recordId(44)
        val template = typeTemplates(f.ME).getValue("contains")
        val draft = template.draft("contains").set("act", "off")
        val base = listOf(LineageFixture.Op(f.NOW - 3, "group.create", group, JSONObject("""{"name":"Garden","kind":"subsystem"}""")),
            LineageFixture.Op(f.NOW - 2, "pref.set", f.recordId(60),
                JSONObject("""{"device":"","key":"member_subsystem:${f.wren}","value":"$group"}""")))
        val link = LineageFixture.Op(f.NOW - 1, "relationship.set", uniffi.chorus_ffi.containsRowId(f.ME, f.wren),
            JSONObject("""{"form":"v2","type_id":"${template.id}","visibility":{"mode":"private"},"migration_source":"${f.recordId(60)}",
                "ends":[{"role":"from","kind":"member","id":"${f.wren}"},{"role":"to","kind":"group","id":"$group"}]}"""))
        for (ops in listOf(base, base + link)) {
            val p = f.projected(emptyList(), ops)
            val model = Model.parse(p, f.ME).forExclusionEditor(p, f.ME)
            val plan = draft.plan(JSONObject(), true, null) { model.previewType(f.ME, it) } as TypePlan.Review
            assertEquals(1, plan.impact.count)
        }
    }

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
        assertTrue(advanced.symmetric(true).valid)
        assertTrue(advanced.symmetric(true).set("see", "both").valid)
        val preview = TypeImpact(JSONObject("""{"total_rows":2,"blocking_rows":[],"banner":["two"],
            "conditional":["later"],"incomplete_warning":"verbatim","display":["lists"]}"""))
        assertTrue(preview.review)
        assertEquals(listOf("two", "Conditional or future changes", "later", "verbatim",
            "Display and lists", "lists"), preview.lines)
        assertFalse(TypeImpact(JSONObject("""{"blocking_rows":["r"]}""")).allowed)
    }
}
