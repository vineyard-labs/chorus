package garden.vayne.chorus.data

import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ChannelPermissionsTest {
    private val channel = ChatChannel("c", "s", "text", "plans", null)
    private fun state(rows: String, sets: String = "{}") = ChannelPermissions.snapshot(JSONObject("""{"rows":$rows,"sets":$sets}"""))
    // as the core projects them: joins are a set, `space.set_role` a row that never "exists"
    private val joins = """{"space_member":{"s|{\"account_id\":\"a\"}":true,"s|{\"account_id\":\"m\"}":true,"s|{\"account_id\":\"x\"}":false}}"""

    @Test fun onlyManagersSeeTheControlsAndTheOwnerComesFromTheDirectory() {
        val s = state("""{"space":{"s":{"exists":true,"fields":{"kind":"shared"}}},
            "space_member":{"s|a":{"exists":false,"fields":{"role":"admin"}},"s|x":{"exists":false,"fields":{"role":"admin"}}}}""", joins)
        assertTrue(ChannelPermissions.canManage(s, channel, "a"))
        assertFalse(ChannelPermissions.canManage(s, channel, "m"))
        assertTrue(ChannelPermissions.canManage(s, channel, "o", owner = "o"))
        assertFalse(ChannelPermissions.canManage(s, channel.copy(kind = "thread"), "a"))
        // someone who left keeps a role row but not the role
        assertFalse(ChannelPermissions.canManage(s, channel, "x"))
    }

    @Test fun membersSeeChatsAndTheCreatorOwnsTheSpace() {
        val s = state("""{"space":{"s":{"exists":true,"fields":{"kind":"shared","created_by_account_id":"o"}}},
            "channel_permission":{"c|role|everyone":{"exists":true,"fields":{"allow":[],"deny":["view"]}}}}""", joins)
        assertFalse(ChannelPermissions.canView(s, channel, "m"))
        assertTrue(ChannelPermissions.canView(s, channel, "o"))
        assertTrue(ChannelPermissions.canView(s, channel.copy(id = "open"), "m"))
        assertFalse(ChannelPermissions.canView(s, channel.copy(id = "open"), "stranger"))
        assertFalse(ChannelPermissions.canView(s, channel.copy(id = "open"), "x"))
    }

    @Test fun savingRebasesOnlyTheEditedPermissions() {
        val target = ChannelPermissions.Target("role", "member", "Members")
        val latest = JSONObject("""{"allow":["view","x_future"],"deny":["pin"]}""")
        val baseline = ChannelPermissions.choices(JSONObject("""{"allow":["view"]}"""))
        assertNull(ChannelPermissions.patch(latest, target, baseline, baseline))
        val patch = ChannelPermissions.patch(latest, target, baseline, baseline + ("send" to ChannelPermissions.Choice.Deny))!!
        assertEquals("""["view","x_future"]""", patch.getJSONArray("allow").toString())
        assertEquals("""["pin","send"]""", patch.getJSONArray("deny").toString())
        assertEquals(30, ChannelPermissions.seconds("30"))
        assertNull(ChannelPermissions.seconds("99999"))
    }

    @Test fun theSpacesOwnOverridesKnowTheNewNamesAndKeepWhatTheFormDoesNotDraw() {
        val target = ChannelPermissions.Target("account", "m", "Mo")
        val latest = JSONObject("""{"allow":["invite","x_future"],"deny":["poll"]}""")
        val keys = ChannelPermissions.spaceLabels.keys
        assertTrue(keys.containsAll(listOf("attach", "poll", "aside", "invite", "history")))
        assertFalse("invite" in ChannelPermissions.labels.keys)
        val baseline = ChannelPermissions.choices(latest, keys)
        assertEquals(ChannelPermissions.Choice.Allow, baseline["invite"])
        assertEquals(ChannelPermissions.Choice.Deny, baseline["poll"])
        val patch = ChannelPermissions.patch(latest, target,
            baseline, baseline + ("poll" to ChannelPermissions.Choice.Allow) + ("history" to ChannelPermissions.Choice.Deny))!!
        assertEquals("""["invite","x_future","poll"]""", patch.getJSONArray("allow").toString())
        assertEquals("""["history"]""", patch.getJSONArray("deny").toString())
    }

    @Test fun theSpaceEditorListsPeopleAndExistingTargetsOfThatSpaceOnly() {
        val s = state("""{"space":{"s":{"exists":true,"fields":{"kind":"shared","roles":[{"id":"mod","name":"Mods"}]}}},
            "space_permission":{"s|account|z":{"exists":true,"fields":{"allow":[],"deny":["pin"]}},"t|account|y":{"exists":true,"fields":{"allow":[],"deny":[]}}}}""")
        val ids = ChannelPermissions.targets(s, "s", "s", "space_permission", listOf(SpaceAccount("m", null, "Mo"))).map { "${it.type}|${it.id}" }
        assertEquals(listOf("role|everyone", "role|member", "role|read_only", "role|mod", "account|m", "account|z"), ids)
    }

    @Test fun managingTheWholeSpaceIsTheOwnerAnAdminOrADmParticipant() {
        val s = state("""{"space":{"s":{"exists":true,"fields":{"kind":"shared"}}},
            "space_member":{"s|a":{"exists":false,"fields":{"role":"admin"}}}}""", joins)
        assertTrue(ChannelPermissions.manages(s, "s", "a"))
        assertFalse(ChannelPermissions.manages(s, "s", "m"))
        assertTrue(ChannelPermissions.manages(s, "s", "o", owner = "o"))
        assertFalse(ChannelPermissions.manages(s, "s", ""))
    }

    private val allow = ChannelPermissions.Choice.Allow
    private val inherit = ChannelPermissions.Choice.Inherit
    private val bo = ChannelPermissions.Target("account", "b", "Bo")
    private fun directory(vararg accounts: String, guest: Boolean = false) =
        SpaceInfo("s", "shared", "a", accounts.map { SpaceAccount(it, null, it) }, guest)
    private fun row(vararg allow: String) = JSONObject().put("allow", org.json.JSONArray(allow.toList())).put("deny", org.json.JSONArray())
    private fun allowed(row: JSONObject, draft: ChannelPermissions.Draft) =
        ChannelPermissions.patch(row, bo, draft.baseline, draft.choices)?.getJSONArray("allow")?.let { a -> (0 until a.length()).map { a.getString(it) }.sorted() }
    private fun draft(row: JSONObject, info: SpaceInfo?) =
        ChannelPermissions.Draft.of(row, ChannelPermissions.labels.keys, ChannelPermissions.guest(bo, info))
    private fun ChannelPermissions.Draft.on(row: JSONObject, info: SpaceInfo?) =
        on(row, ChannelPermissions.labels.keys, ChannelPermissions.guest(bo, info))

    @Test fun nobodyIsAGuestBeforeTheMemberListIsKnown() {
        assertTrue(ChannelPermissions.guest(bo, directory("m")))
        assertFalse(ChannelPermissions.guest(bo, directory("b")))
        assertFalse(ChannelPermissions.guest(ChannelPermissions.Target("role", "member", "Members"), directory()))
        assertFalse("no list yet", ChannelPermissions.guest(bo, null))
        assertFalse("we are a guest ourselves: the list is not for us", ChannelPermissions.guest(bo, directory(guest = true)))
    }

    @Test fun aGuestSeesOlderMessagesOnlyWhenAllowed() {
        val guest = directory("m")
        val letIn = draft(JSONObject(), guest).choose("view", allow)
        assertEquals(listOf("view"), allowed(JSONObject(), letIn))
        assertEquals(listOf("history", "view"), allowed(JSONObject(), letIn.choose(ChannelPermissions.OLDER, allow)))
        // out again: the next time they are let in starts without them
        val saved = row("view", "history")
        assertEquals(emptyList<String>(), allowed(saved, draft(saved, guest).choose("view", inherit)))
        assertEquals("only an edit takes it away", listOf("history", "react"), allowed(row("history"), draft(row("history"), guest).choose("react", allow)))
    }

    @Test fun nothingHiddenIsChanged() {
        val saved = row("view", "history")
        for (info in listOf(null, directory("b"))) {
            assertEquals(listOf("history"), allowed(saved, draft(saved, info).choose("view", inherit)))
            assertEquals("use inherited settings", listOf("history"), allowed(saved, draft(saved, info).inherited()))
            assertFalse("nothing shown is set", draft(row("history"), info).anySet)
        }
        assertEquals(emptyList<String>(), allowed(saved, draft(saved, directory("m")).inherited()))
        // a guest who may not see the chat has the switch hidden too
        assertFalse(draft(row("history"), directory("m")).anySet)
        assertEquals(listOf("history"), allowed(row("send", "history"), draft(row("send", "history"), directory("m")).inherited()))
    }

    @Test fun aListThatArrivesDuringAnEditLeavesNothingStale() {
        val saved = row("view", "history")
        // unknown, then a guest: the edit stays and the switch shows what is saved
        val early = draft(saved, null).choose("send", allow).on(saved, directory("m"))
        assertEquals(allow, early.choices[ChannelPermissions.OLDER])
        assertEquals(listOf("history", "send", "view"), allowed(saved, early))
        assertEquals("taken out before the list came", emptyList<String>(),
            allowed(saved, draft(saved, null).choose("view", inherit).on(saved, directory("m"))))
        // a guest, then a member: what was set for a guest is gone, also if they leave again
        val set = draft(row("view"), directory("m")).choose(ChannelPermissions.OLDER, allow)
        val joined = set.on(row("view"), directory("b"))
        assertNull(allowed(row("view"), joined))
        assertNull(allowed(row("view"), joined.on(row("view"), directory("m"))))
        // unrelated updates never erase an edit, and an untouched form follows what is saved
        assertEquals(listOf("send", "view"), allowed(row("view"), draft(row(), null).choose("send", allow).on(row("view"), null)))
        assertEquals(allow, draft(row(), null).on(row("view"), null).choices["view"])
    }
}
