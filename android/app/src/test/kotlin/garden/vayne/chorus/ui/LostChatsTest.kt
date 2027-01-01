package garden.vayne.chorus.ui

import garden.vayne.chorus.data.ChatExclusions
import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.ChatOrganize
import garden.vayne.chorus.data.ChatPresentation
import garden.vayne.chorus.data.Inbox
import garden.vayne.chorus.data.InboxItem
import garden.vayne.chorus.data.InboxRead
import garden.vayne.chorus.data.LostChats
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.Push
import garden.vayne.chorus.widget.UnreadWidget
import org.json.JSONArray
import org.json.JSONObject
import java.io.File
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** A chat this account can't view any more (D-453, D-568): its row, the chat opened, and what no longer tells of it.
 * Web's `LostChat.test.ts` has the same cases. */
class LostChatsTest {
    private val me = "me"
    private val since = System.currentTimeMillis() - 2 * 86_400_000L
    private val line = "No longer available since ${ChatPresentation.listTimeLabel(since)}"

    private fun row(vararg fields: Pair<String, Any?>) = JSONObject().put("exists", true)
        .put("fields", JSONObject().apply { for ((k, v) in fields) put(k, v ?: JSONObject.NULL) })
    private fun table(vararg rows: Pair<String, JSONObject>) = JSONObject().apply { for ((id, r) in rows) put(id, r) }
    private fun chat(name: String, space: String = "home", vararg more: Pair<String, Any?>) =
        name to row("space_id" to space, "kind" to "text", "name" to name, *more)
    private fun words(chat: String, at: Long) =
        "m-$chat" to row("channel_id" to chat, "account_id" to "them", "authors" to JSONArray(), "text" to "words in $chat", "occurred_at" to at)
    private fun pref(key: String, value: Any) = "$me||$key" to row("value" to value)

    /** What the core says while [chats] are lost. */
    private fun said(vararg chats: Pair<String, JSONObject>, spaces: JSONObject = JSONObject()): String = JSONObject()
        .put("since", JSONObject(chats.associate { it.first to since })).put("last", JSONObject(chats.associate { it.first to 100L }))
        .put("rows", JSONObject().put("channel", table(*chats)).put("space", spaces)).toString()

    /** Our space and a shared one; the core has taken the rows and words of what is lost out of the projection. */
    private fun model(chats: List<Pair<String, JSONObject>>, lost: String = "{}", removed: Map<String, Long> = emptyMap(),
        prefs: List<Pair<String, JSONObject>> = emptyList(), front: String? = null, previous: Model? = null): Model {
        val p = JSONObject().put("sets", JSONObject()).put("rows", JSONObject()
            .put("system", table(me to row("name" to "Test System")))
            .put("member", table("kai" to row("name" to "Kai", "created_by_account_id" to me), "ash" to row("name" to "Ash", "created_by_account_id" to me)))
            .put("space", table("home" to row("kind" to "internal", "name" to "Home"), "club" to row("kind" to "shared", "name" to "Club")))
            .put("channel", table(*chats.toTypedArray()))
            .put("message", table(*chats.mapIndexed { i, c -> words(c.first, if (c.first == "den") 100L else 50L - i) }.toTypedArray()))
            .put("pref", table(*prefs.toTypedArray())))
        p.put("fronts", JSONObject().put(me, JSONObject().put("current", JSONArray().apply {
            if (front != null) put(JSONObject().put("subject_type", "member").put("subject_id", front).put("level", "front").put("is_primary", true))
        })))
        return Model.parse(p, me, lost = LostChats.parse(lost, removed), previous = previous)
    }
    private fun rows(m: Model, withLost: Boolean = true) =
        chatListRows(m, null, me, emptyMap(), emptyMap(), emptyMap(), withLost = withLost)
    private fun List<ChatListRow>.ids() = map { it.channel.id }

    @Test fun itsRowStaysWithItsNameAndPlaceAndOnlySaysSinceWhen() {
        val held = rows(model(listOf(chat("hall"), chat("den"))))
        assertEquals(listOf("den", "hall"), held.ids())
        assertEquals(listOf(1, 1), held.map { it.unread })

        val m = model(listOf(chat("hall")), said(chat("den")))
        val den = rows(m).first()
        assertEquals(listOf("den", "hall"), rows(m).ids())
        assertEquals("den", den.title)
        assertEquals(line, LostChats.line(den.lost!!))
        assertEquals(0, den.unread)
        assertNull(den.latest); assertNull(den.sender); assertNull(den.tick)
        // the other chat is as it was
        assertEquals(1, rows(m).last().unread)
        assertNull(rows(m).last().lost)
    }

    @Test fun nothingButTheListHasIt() {
        val m = model(listOf(chat("hall")), said(chat("den")))
        assertEquals(listOf("hall"), rows(m, withLost = false).ids()) // Home, search, forwarding, replying elsewhere
        assertEquals(listOf("hall"), m.channels.map { it.id })
        assertFalse(ChatOrganize.shown(m, null, me)("den"))
        assertFalse(ChatOrganize.openable(m, null, me)("den"))
        assertNull(m.chatMessages["den"])
    }

    @Test fun openedItSaysSinceWhenAndThereIsNoChatToWriteIn() {
        val m = model(listOf(chat("hall")), said(chat("den")))
        val open = LostChats.opened(m, "home", "den", null)!!
        assertEquals("den" to since, open.id to open.since)
        // the composer, its speaker and every send ask for a chat of the model's: there is none
        assertFalse(ChatManage.canSendNow(m, "den", me, listOf("kai")).ok)
        assertNull(LostChats.opened(m, "home", "hall", open))
        assertEquals(LostHead("den", removable = true), lostHead(open, m, null, me, rows(m)))
    }

    /** The only composer of the chat screen is in the branch a lost chat never reaches. */
    @Test fun theScreenDrawsItInsteadOfTheConversation() {
        val chat = java.io.File("src/main/kotlin/garden/vayne/chorus/ui/Chat.kt").readText()
        assertTrue("val space = if (lostChat != null) null else" in chat)
        val lost = chat.indexOf("if (snapshot.lost != null && (expanded || pane == \"conversation\")) {")
        val conversation = chat.indexOf("} else if (expanded || pane == \"conversation\") Column(")
        assertTrue(lost in 1 until conversation)
        assertTrue(chat.indexOf("else if (pane == \"info\"", lost) in lost until conversation)
        assertEquals(-1, chat.substring(0, conversation).indexOf("Send message"))
        val pane = java.io.File("src/main/kotlin/garden/vayne/chorus/ui/LostChat.kt").readText()
        for (field in listOf("TextField", "ChatComposer", "RichEditorField")) assertFalse(field, field in pane)
    }

    @Test fun givenBackItIsHeldUntilItIsHereAndNeverGivesWayToAnotherChat() {
        val open = LostChats.opened(model(listOf(chat("hall")), said(chat("den"))), "home", "den", null)
        // told it is back, not yet gone through again
        val gap = model(listOf(chat("hall")))
        val held = LostChats.opened(gap, "home", "den", open)!!
        assertTrue(held.back)
        assertEquals(LostHead("Chat", removable = false), lostHead(held, gap, null, me, rows(gap)))
        assertEquals(held, LostChats.opened(gap, "home", "den", held))
        val back = model(listOf(chat("hall"), chat("den")))
        assertNull(LostChats.opened(back, "home", "den", held))
        assertEquals(listOf(null, null), rows(back).map { it.lost })
        assertEquals(1, rows(back).first().unread)
    }

    /** A link can name a chat whose row never came here: nothing else opens in its place, and it is held as any other. */
    @Test fun oneThisPhoneCannotNameIsAsLost() {
        val said = JSONObject(said(chat("den"))).put("rows", JSONObject()).toString()
        val m = model(listOf(chat("hall")), said)
        val open = LostChats.opened(m, "home", "den", null)!!
        assertEquals(Triple("den", null, since), Triple(open.id, open.channel, open.since))
        assertEquals(LostHead("Chat", removable = false), lostHead(open, m, null, me, rows(m)))
        val gap = model(listOf(chat("hall")))
        val held = LostChats.opened(gap, "home", "den", open)!!
        assertEquals(open.copy(back = true), held)
        assertEquals(LostHead("Chat", removable = false), lostHead(held, gap, null, me, rows(gap)))
        assertEquals(held, LostChats.opened(gap, "", "den", held))
        assertNull(LostChats.opened(gap, "home", "hall", held))
        assertNull(LostChats.opened(model(listOf(chat("hall"), chat("den"))), "home", "den", held))
    }

    @Test fun aSpacesEntryHasTheTimeOfTheChatItTellsOf() {
        val m = model(listOf(chat("hall"), chat("two", "club")), said(chat("one", "club")))
        val club = rows(m).filter { it.space.id == "club" }
        @Suppress("UNCHECKED_CAST")
        val entry = ChatOrganize.withSpaces(club, emptyList(), { it.channel.id }, { it.at }, { it.title }, { it.unread }, { it.muted },
            { it.space.id to it.space.name }).single() as ChatOrganize.SpaceEntry<ChatListRow>
        assertEquals("its place is by the newest of all", 100L, entry.at)
        assertEquals("two" to 49L, spaceFace(entry.rows).let { it.channel.id to it.latest?.occurredAt })
        // all of it lost: no time at all
        val whole = rows(model(listOf(chat("hall")), said(chat("one", "club")))).filter { it.space.id == "club" }
        assertEquals("one" to null, spaceFace(whole).let { it.channel.id to it.latest })
    }

    /** The options of a notification are of the row as the list has it now (`without`), never of one kept from before. */
    @Test fun theOptionsOfANotificationGoWithItsRow() {
        val page = java.io.File("src/main/kotlin/garden/vayne/chorus/ui/Notifications.kt").readText()
        assertTrue("val items = model.lost.without(" in page)
        assertTrue("val held = items.firstOrNull { it.id == heldId }" in page)
        assertTrue("if (held == null) heldId = null" in page)
        assertFalse("var held " in page)
    }

    @Test fun aSpaceOpenedWithoutAChatIsItsLostOneNeverAnotherSpaces() {
        val club = table("club" to row("kind" to "shared", "name" to "Club"))
        val whole = model(listOf(chat("hall")), said(chat("one", "club"), spaces = club))
        val open = LostChats.opened(whole, "club", "", null)!!
        assertEquals("one", open.id)
        assertEquals(open.copy(back = true), LostChats.opened(model(listOf(chat("hall"))), "club", "", open))
        val part = model(listOf(chat("hall"), chat("two", "club")), said(chat("one", "club")))
        assertNull(LostChats.opened(part, "club", "", null)) // it opens the chat that is left
        assertNull(LostChats.opened(whole, "", "", null))
    }

    @Test fun takenOffTheListItIsGoneHereUntilItIsBackOrLostAgain() {
        val lost = said(chat("den"))
        val before = model(listOf(chat("hall")), lost)
        // as `Chorus.removeLostChats` keeps it in the device's settings, and reads it at the next start
        val stored = JSONObject(before.lost.removing(listOf("den", "hall"))).toString()
        assertEquals(mapOf("den" to since), LostChats.removed(stored))
        val after = model(listOf(chat("hall")), lost, LostChats.removed(stored))
        assertEquals(listOf("hall"), rows(after).ids())
        assertTrue(after.lost.offList("den"))
        // opened from a link it still says so, with nothing to take off
        assertEquals(LostHead("den", removable = false), lostHead(LostChats.opened(after, "home", "den", null)!!, after, null, me, rows(after)))
        // back: the chat as it was. Lost another time: greyed again
        assertEquals(listOf("den", "hall"), rows(model(listOf(chat("hall"), chat("den")), removed = LostChats.removed(stored))).ids())
        val again = JSONObject(lost).put("since", JSONObject().put("den", since + 5)).toString()
        val second = model(listOf(chat("hall")), again, LostChats.removed(stored))
        assertEquals(listOf("den", "hall"), rows(second).ids())
        assertEquals("what is listed again is not kept as removed", emptyMap<String, Long>(), second.lost.removing(emptyList()))
        assertEquals(emptyMap<String, Long>(), LostChats.removed("not json"))
    }

    @Test fun whoseItIsStillDecidesWhoSeesIt() {
        val lost = said(chat("den", "home", "member_ids" to JSONArray(listOf("kai"))))
        assertEquals(listOf("hall"), rows(model(listOf(chat("hall")), lost, front = "ash")).ids())
        val here = model(listOf(chat("hall")), lost, front = "kai")
        assertEquals(listOf("den", "hall"), rows(here).ids())
        assertTrue(rows(here).first().private)
        val away = model(listOf(chat("hall")), lost, front = "ash")
        val head = lostHead(LostChats.opened(away, "home", "den", null)!!, away, null, me, rows(away))
        assertEquals(LostHead("Private chat", removable = false), head)
        // one of us kept out of it doesn't see it either, lost or not
        val out = listOf(pref("${ChatExclusions.KEY}den", JSONArray(listOf("ash"))))
        assertEquals(listOf("hall"), rows(model(listOf(chat("hall")), said(chat("den")), prefs = out, front = "ash")).ids())
        assertEquals(listOf("den", "hall"), rows(model(listOf(chat("hall")), said(chat("den")), prefs = out, front = "kai")).ids())
    }

    @Test fun clearedAndArchivedStayClearedAndArchived() {
        assertEquals(listOf("hall"), rows(model(listOf(chat("hall")), said(chat("den")), prefs = listOf(pref("${ChatOrganize.HIDDEN}den", 100)))).ids())
        val archived = rows(model(listOf(chat("hall")), said(chat("den")), prefs = listOf(pref("${ChatOrganize.ARCHIVED}den", 100)))).first()
        assertEquals("den" to true, archived.channel.id to archived.archived)
        // pinned it keeps its pin
        assertTrue(rows(model(listOf(chat("hall")), said(chat("den")), prefs = listOf(pref(ChatOrganize.PINS, JSONArray(listOf("den")))))).first().pinned)
    }

    @Test fun whatTellsOfItElsewhereStops() {
        val m = model(listOf(chat("hall")), said(chat("den")))
        fun item(id: String, chat: String?) = InboxItem(id, "mention", "mentions", "mentions", 10, "Robin", "Robin mentioned you", channelId = chat)
        val items = listOf(item("1", "den"), item("2", "hall"), item("3", null))
        assertEquals(listOf("2", "3"), m.lost.without(items).map { it.id })
        assertEquals(2, Inbox.unread(m.lost.without(items), InboxRead(), null))
        assertEquals(items, model(listOf(chat("hall"), chat("den"))).lost.without(items))
        // a push about what was there stays quiet; one from after it, or about another chat, rings
        assertTrue(m.lost.quiet("den", since - 1))
        assertTrue(m.lost.quiet("den", null))
        assertFalse(m.lost.quiet("den", since + 1))
        assertFalse(m.lost.quiet("hall", since - 1))
        // the widget, drawn again from what was read of the inbox before
        assertEquals(2, UnreadWidget.count(m, items).first)
        assertEquals(3, UnreadWidget.count(model(listOf(chat("hall"), chat("den"))), items).first)
    }

    /** A push may have been sent before this phone was signed out, and come after (D-569). */
    @Test fun aSignedOutPhoneTellsNothingWhateverThePushIsAbout() {
        fun push(t: String, vararg more: Pair<String, String>) = JSONObject().put("t", t).put("title", "Robin").put("text", "the words")
            .apply { more.forEach { (k, v) -> put(k, v) } }
        val kinds = listOf(push("message", "channel_id" to "hall"), push("switch", "account_id" to "a"), push("own_switch"),
            push("post", "post_id" to "p"), push("alert", "account_id" to "a"), push("poll", "post_id" to "p"), push("test"))
        for (p in kinds) {
            val said = Push.tellable(p, null)!!
            assertEquals(setOf("t", "title", "text"), said.keySet())
            assertEquals(listOf("Chorus", "Something new is waiting in Chorus."), listOf(said.getString("title"), said.getString("text")))
            assertEquals(p, Push.tellable(p, LostChats.NONE))
        }
        // one place shows a push, it asks for every kind, and a signed-out phone gives no answer
        val push = File("src/main/kotlin/garden/vayne/chorus/data/Push.kt").readText()
        assertEquals(1, push.split("val p = tellable(pushed, within(UNTIL_READ_MS) { Chorus.get(ctx).lostChats() }) ?: return").size - 1)
        assertEquals(1, push.split(".notify(").size - 1)
        val app = File("src/main/kotlin/garden/vayne/chorus/data/Chorus.kt").readText()
        assertTrue(Regex("""suspend fun lostChats\(\): LostChats\? = withContext\(dispatcher\) \{\s+if \(signedOut \|\|""").containsMatchIn(app))
        // and its unread widget counts nothing of the inbox it read before
        val item = InboxItem("1", "mention", "mentions", "mentions", 10, "Robin", "Robin mentioned you")
        assertEquals(0 to null, UnreadWidget.count(Model.Empty, listOf(item)))
    }

    @Test fun anAccountWithNothingLostPaysNothing() {
        val m = model(listOf(chat("hall")))
        assertNull(m.lost.names)
        assertTrue(m.lost === LostChats.NONE)
        assertNotNull(model(listOf(chat("hall")), said(chat("den"))).lost.names)
    }
}
