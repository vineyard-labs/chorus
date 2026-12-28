package garden.vayne.chorus.data

import garden.vayne.chorus.ui.chatListRows
import garden.vayne.chorus.ui.nobodyLeft
import garden.vayne.chorus.ui.nobodyLeftLine
import java.io.File
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.*
import org.junit.Test

/** The maintainer of an ended remap (IDENTITY §4.5, I3m; REMAP_SHEET): the chats they keep open, and choosing one. */
class MaintainerTest {
    private val f = LineageFixture
    private val kai = f.kai; private val moss = f.moss; private val ember = f.ember; private val ash = f.ash

    private fun ends(who: String, maintainer: String? = null, reversed: Boolean = false) =
        LineageFixture.Remap(LineageFixture.Change(listOf(who), emptyList(), "ended"), maintainer = maintainer, reversed = reversed)
    private fun row(vararg fields: Pair<String, Any?>) = JSONObject().put("exists", true).put("fields", JSONObject(mapOf(*fields)))

    /** A private chat `c` that lists [listed], and a thread `t` in it, with [here] fronting. */
    private fun chat(listed: List<String>, vararg remaps: LineageFixture.Remap, here: String = moss, kind: String = "dm",
        more: (JSONObject) -> Unit = {}): JSONObject {
        val p = f.projected(remaps.toList())
        p.put("fronts", JSONObject().put(f.ME, JSONObject().put("current", JSONArray().put(JSONObject()
            .put("subject_type", "member").put("subject_id", here).put("level", "front").put("is_primary", true)))))
        val rows = p.getJSONObject("rows")
        rows.getJSONObject("member").put("theirs", row("name" to "Robin", "account_id" to "them", "created_by_account_id" to "them"))
        rows.put("space", JSONObject().put("s", row("id" to "s", "kind" to kind, "name" to "s", "created_by_account_id" to f.ME)))
            .put("channel", JSONObject()
                .put("c", row("id" to "c", "space_id" to "s", "kind" to "member_dm", "name" to "Kai", "member_ids" to JSONArray(listed)))
                .put("t", row("id" to "t", "space_id" to "s", "kind" to "thread", "name" to "t", "parent_message_id" to "m")))
            .put("message", JSONObject().put("m", row("id" to "m", "channel_id" to "c", "account_id" to f.ME, "text" to "x",
                "authors" to JSONArray(listOf(kai)), "occurred_at" to f.BEFORE)))
        more(rows)
        return p
    }
    private fun model(p: JSONObject, account: String = f.ME) = Model.parse(p, account, now = f.NOW)
    private fun state(m: Model, id: String = "c") = m.channels.first { it.id == id }.let {
        ChatManage.privateChatState(it, m, m.knownMemberIds, now = f.NOW)
    }
    private fun sends(m: Model, who: String, id: String = "c") =
        ChatManage.canSendNow(m, id, f.ME, listOf(who), now = f.NOW)
    private fun kept(by: List<String>, ended: List<String>, remap: Int) =
        ChatManage.PrivateChatState(null, ChatManage.KeptOpen(by, Lineage.ClosedChat(ended, f.remapId(remap))), by)
    private fun closed(ended: List<String>, remap: Int) =
        ChatManage.PrivateChatState(Lineage.ClosedChat(ended, f.remapId(remap)), null, emptyList())

    @Test fun openThenClosedThenKeptThenClosedAgainOnceTheRemapThatKeptItIsReversed() {
        for (kind in listOf("dm", "internal")) {
            val open = model(chat(listOf(kai), kind = kind))
            assertEquals(ChatManage.PrivateChatState(null, null, listOf(kai)), state(open))
            val shut = model(chat(listOf(kai), ends(kai), kind = kind))
            assertEquals(closed(listOf(kai), 0), state(shut))
            assertEquals("You can't write here any more.", sends(shut, moss).reason)
            val stood = model(chat(listOf(kai), ends(kai, moss), kind = kind))
            assertEquals(kept(listOf(moss), listOf(kai), 0), state(stood))
            assertEquals("a thread is as open as its chat", state(stood), state(stood, "t"))
            assertNull(ChatManage.closedUi(stood.channels.first { it.id == "c" }, stood, stood.knownMemberIds))
        }
        val stood = model(chat(listOf(kai), ends(kai, moss)))
        assertEquals(listOf(true, true, false, false), listOf(sends(stood, moss), sends(stood, moss, "t"), sends(stood, ember), sends(stood, kai)).map { it.ok })
        // moss ended later and named ash; once that is reversed moss keeps it again
        assertEquals(kept(listOf(ash), listOf(kai), 0), state(model(chat(listOf(kai), ends(kai, moss), ends(moss, ash), here = ash))))
        assertEquals(kept(listOf(moss), listOf(kai), 0), state(model(chat(listOf(kai), ends(kai, moss), ends(moss, ash, reversed = true)))))
        // the remap that named moss is reversed while another still ends kai
        val back = model(chat(listOf(kai), ends(kai, moss, reversed = true), ends(kai)))
        assertEquals(closed(listOf(kai), 1), state(back))
        assertFalse(sends(back, moss).ok)
        assertEquals(ChatManage.PrivateChatState(null, null, listOf(kai)), state(model(chat(listOf(kai), ends(kai, moss, reversed = true)))))
    }

    @Test fun everyoneWhoEndedIsNamedAndEachMaintainerOnce() {
        assertEquals(kept(listOf(moss, ash), listOf(kai, ember), 0),
            state(model(chat(listOf(kai, ember, "theirs"), ends(kai, moss), ends(ember, ash)))))
        assertEquals(listOf(moss), state(model(chat(listOf(kai, ember), ends(kai, moss), ends(ember, moss)))).keptOpen?.by)
        // moss became ash and wren, and kit shares with wren: wren stands there through both
        val overlap = LineageFixture.Remap(LineageFixture.Change(listOf(moss), listOf(ash, f.wren), "replaced"),
            LineageFixture.Change(listOf(f.kit), listOf(f.wren), "shared"))
        val by = state(model(chat(listOf(kai, ember), ends(kai, moss), ends(ember, f.kit), overlap, here = f.wren))).keptOpen!!.by
        assertEquals(setOf(ash, f.wren, f.kit), by.toSet())
        assertEquals("$by", 3, by.size)
    }

    /** Their card can be in the same table as our members: it never counts as one of ours still being there. */
    @Test fun theOtherAccountsCardDoesNotKeepAClosedChatOpen() {
        for (acting in listOf(false, true)) {
            val m = model(chat(listOf(kai, "theirs"), *listOfNotNull(ends(kai), ends(ember, moss).takeIf { acting }).toTypedArray()))
            assertEquals(acting, m.acting)
            assertEquals(closed(listOf(kai), 0), state(m))
        }
    }

    @Test fun aListedMemberWhoIsThereLeavesTheMaintainerNoRoom() {
        val m = model(chat(listOf(kai, ember), ends(kai, moss)))
        assertEquals(ChatManage.PrivateChatState(null, null, listOf(ember)), state(m))
        assertFalse(sends(m, moss).ok)
        assertEquals(ChatManage.PrivateChatState(null, null, emptyList()), state(model(chat(emptyList(), ends(kai, moss)))))
    }

    @Test fun onlyWhoeverIsLeftOfTheMaintainerKeepsIt() {
        val split = LineageFixture.Remap(LineageFixture.Change(listOf(moss), listOf(ember, ash), "replaced"))
        assertEquals(listOf(ember, ash), state(model(chat(listOf(kai), ends(kai, moss), split, here = ash))).keptOpen?.by)
        val gone = chat(listOf(kai), ends(kai, moss), split, here = ash) {
            it.getJSONObject("member").getJSONObject(ember).getJSONObject("fields").put("deleted_at", 1)
        }
        assertEquals(listOf(ash), state(model(gone)).keptOpen?.by)
    }

    @Test fun someoneInsideTheMaintainerWritesThereButIsNotNamed() {
        val p = chat(listOf(kai), ends(kai, moss)) { rows ->
            rows.put("member_group", JSONObject().put("g", row("id" to "g", "account_id" to f.ME, "kind" to "subsystem", "name" to "G")))
            rows.put("pref", JSONObject().put("${f.ME}||member_subsystem:$moss",
                row("account_id" to f.ME, "key" to "member_subsystem:$moss", "value" to "g")))
        }
        p.put("sets", JSONObject().put("group_membership", JSONObject().put("g|${JSONObject().put("member_id", ember)}", true)))
        val m = model(p)
        assertTrue(sends(m, ember).ok)
        assertEquals(kept(listOf(moss), listOf(kai), 0), state(m))
    }

    @Test fun theOtherSideSeesNothingOfIt() {
        val p = chat(listOf(kai, "theirs"), ends(kai, moss))
        assertEquals(listOf(moss), state(model(p)).keptOpen?.by)
        val them = Model.parse(p, "them", now = f.NOW)
        val c = them.channels.first { it.id == "c" }
        assertEquals(ChatManage.PrivateChatState(null, null, listOf("theirs")), ChatManage.privateChatState(c, them, setOf("theirs"), now = f.NOW))
    }

    /** The list of all chats names whoever has the chat on our side now, as the open chat does; the other side keeps its name. */
    @Test fun theChatListSaysWhoseItIsNow() {
        fun row(p: JSONObject) = chatListRows(model(p), null, f.ME, emptyMap(), emptyMap(), emptyMap()).single { it.channel.id == "c" }
        val both = listOf(kai, "theirs")
        val open = row(chat(both, here = kai))
        assertEquals(f.nameOf(kai), open.whose)
        val stood = row(chat(both, ends(kai, moss)))
        assertEquals(f.nameOf(moss), stood.whose)
        assertEquals(open.title, stood.title)
        val became = LineageFixture.Remap(LineageFixture.Change(listOf(kai), listOf(ash), "replaced"))
        assertEquals(f.nameOf(ash), row(chat(both, became, here = ash)).whose)
    }

    @Test fun chatInfoSaysWhoKeepsItOpenAfterWhom() {
        assertEquals("Kept open by Moss after Kai's remap.", Lineage.keptOpenLine(listOf(moss), listOf(kai), f::nameOf))
        assertEquals("Kept open by Moss and Ember after Wren and Kai's remap.",
            Lineage.keptOpenLine(listOf(moss, ember), listOf(f.wren, kai), f::nameOf))
    }

    // ── the sheet ──
    private val people = listOf("wren" to false, "kai" to false, "moss" to false, "ember" to false, "old" to true).map { (id, archived) ->
        Member(id, id, null, null, "", emptyList(), null, archived)
    }
    private val home = Model(people, emptyList(), emptyMap(), emptyList(), null, emptyList())
    private fun change(id: String, from: String, mode: ChangeMode, vararg to: String) = RemapChange(id, listOf(from), mode, to.toList())
    private val wrenEnds = change("e1", "wren", ChangeMode.ended)
    private fun draft(vararg changes: RemapChange, maintainer: String? = null) =
        RemapDraft("r", changes = changes.toList(), start = 1, maintainer = maintainer)

    @Test fun offeredOnlyBesideAnEndedChangeAndOnlyActiveMembersItDoesNotMove() {
        fun offered(vararg changes: RemapChange) = draft(*changes).maintainerChoices(home).map { it.id }
        assertEquals(emptyList<String>(), offered())
        assertEquals(emptyList<String>(), offered(change("e1", "wren", ChangeMode.dormant)))
        assertEquals(listOf("kai", "moss", "ember"), offered(wrenEnds))
        assertEquals("someone who takes over is offered", listOf("ember"),
            offered(wrenEnds, change("e2", "kai", ChangeMode.replaced, "ember"), change("e3", "moss", ChangeMode.shared, "ember")))
    }

    @Test fun theChoiceGoesWithTheLastEndedChangeOrWhenTheyAreMovedAndStaysAway() {
        val chosen = draft(wrenEnds, maintainer = "moss")
        val kaiEnds = change("e2", "kai", ChangeMode.ended)
        assertEquals("moss", chosen.withChanges(listOf(wrenEnds, kaiEnds)).maintainer)
        assertEquals("moss", chosen.withChanges(listOf(wrenEnds, change("e2", "kai", ChangeMode.replaced, "moss"))).maintainer)
        for (changes in listOf(emptyList(), listOf(wrenEnds.withMode(ChangeMode.dormant)), listOf(wrenEnds, change("e2", "moss", ChangeMode.dormant)))) {
            val without = chosen.withChanges(changes)
            assertNull(without.maintainer)
            assertNull("it doesn't come back by itself", without.withChanges(listOf(wrenEnds)).maintainer)
        }
    }

    @Test fun nothingIsWrittenWithoutTheCapabilityOrForSomeoneWhoLeft() {
        val chosen = draft(wrenEnds, maintainer = "moss")
        assertEquals("moss", chosen.asWritten(home, true).payload(emptyList()).getString("maintainer"))
        assertFalse(chosen.asWritten(home, false).payload(emptyList()).has("maintainer"))
        for (who in listOf("old", "gone", "wren", null))
            assertFalse("$who", draft(wrenEnds, maintainer = who).asWritten(home, true).payload(emptyList()).has("maintainer"))
        // the rest of the draft stays as it was
        assertEquals(chosen.copy(maintainer = null), chosen.asWritten(home, false))
    }

    @Test fun thePreviewAsksCoreWithTheSameKeyAndSaysWhoKeepsWhat() {
        val m = Model(people, emptyList(), emptyMap(), emptyList(), null, emptyList(),
            spaces = listOf(ChatSpace("dm", "dm", "Sam")),
            channels = listOf(ChatChannel("c", "dm", "member_dm", "Sam", null, listOf("wren"))))
        fun lines(d: RemapDraft) = nobodyLeft(RemapContext(f.ME, JSONObject()).preview(m, d, 5).result.rowsOf("dangling"))
            .map { nobodyLeftLine(it, "Sam") { ids -> namesOf(ids.map { id -> id.replaceFirstChar(Char::uppercase) }) } }
        assertEquals(listOf("“Sam”: Wren is no longer present. The temporary maintainer keeps this chat open."), lines(draft(wrenEnds, maintainer = "moss")))
        assertEquals(listOf("“Sam”: Wren is no longer present. Nobody here will see this chat."), lines(draft(wrenEnds)))
        assertEquals("beside no ended change", emptyList<String>(), lines(draft(change("e1", "wren", ChangeMode.dormant), maintainer = "moss")))
    }

    @Test fun everySharedPreviewWithAMaintainerReadsInWords() {
        val cases = JSONObject(File(System.getProperty("chorus.fixtures"), "identity/remap_preview/maintainer.json").readText()).rowsOf("cases")
        val said = cases.flatMap { c ->
            nobodyLeft(JSONObject(uniffi.chorus_ffi.remapPreview(c.getJSONObject("input").toString())).rowsOf("dangling"))
                .map { nobodyLeftLine(it, "Sam") { ids -> namesOf(ids) } }
        }
        assertEquals(listOf("“Sam”: kai is no longer present. The temporary maintainer keeps this chat open.",
            "“Sam”: mox is no longer present. The temporary maintainer keeps this chat open.",
            "“Sam”: mox is no longer present. Nobody here will see this chat."), said)
        val two = JSONObject().put("fate", "maintainer").put("members", JSONArray(listOf("Wren", "Kai")))
        assertEquals("“Sam”: Wren and Kai are no longer present. The temporary maintainer keeps this chat open.", nobodyLeftLine(two, "Sam", ::namesOf))
        assertEquals(emptyList<JSONObject>(), nobodyLeft(listOf(JSONObject().put("fate", "inactive"))))
    }

    @Test fun beforeSavingItNamesTheDevicesThatWouldHaveToUpdate() {
        val ended = RemapDraft(f.remapId(0), changes = listOf(RemapChange(f.remapId(9), listOf(kai), ChangeMode.ended)), start = f.DEC1)
        fun lines(d: RemapDraft): String {
            val input = JSONObject("""{"me":{"account":{"id":"${f.ME}"},"needs":["ident1","ident4"],"devices":[
                {"id":"here","name":"Here"},{"id":"old","name":"Old phone","caps":["ident1","ident4"]}]},
                "device":"here","snapshot":"sheet","enabled":["ident1","ident4","ident4m"],"now":${f.NOW}}""")
                .put("ops", JSONArray(d.warningOps(f.recordId(1)).map { it.json(f.ME) }))
            return uniffi.chorus_ffi.CoreReplica("here", 1u).use { it.relationshipWarnings(input.toString()) }
        }
        assertEquals("""["Old phone will be read-only until it updates Chorus."]""", lines(ended.copy(maintainer = moss)))
        assertEquals("[]", lines(ended))
    }

    // D-443: one function says whether a private chat closed for us, or who keeps it open.
    @Test fun oneFunctionSaysWhetherAPrivateChatClosed() {
        val src = requireNotNull(File(requireNotNull(System.getProperty("chorus.manifest"))).parentFile).resolve("kotlin/garden/vayne/chorus")
        val asks = Regex("""\bclosedFor\(|\bclosed_for_us\b|\bmaintainersIn\(""")
        val files = src.walkTopDown().filter { it.extension == "kt" }
            .associate { it.relativeTo(src).invariantSeparatorsPath to it.readText().replace(Regex("""/\*[\s\S]*?\*/|//.*"""), "") }
        assertEquals(setOf("data/ChatManage.kt", "data/Lineage.kt"), files.filterValues(asks::containsMatchIn).keys)
        assertEquals("stated in one place, asked in the sheet", setOf("data/CapabilityAck.kt", "data/RelationMore.kt", "ui/RemapSheet.kt"),
            files.filterValues { it.contains("\"ident4m\"") }.keys)
    }
}
