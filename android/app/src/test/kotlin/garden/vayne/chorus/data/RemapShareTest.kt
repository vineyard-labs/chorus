package garden.vayne.chorus.data

import java.io.File
import java.io.IOException
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.runBlocking
import org.json.JSONArray
import org.json.JSONObject
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

/** I3x Round 7: conformance against `fixtures/remap_share_copy.json` and client behavior (A13, M4, M6). */
class RemapShareTest {
    private fun loadFixture(): JSONObject {
        val candidates = listOf(
            File("../fixtures/remap_share_copy.json"),
            File("fixtures/remap_share_copy.json"),
            File("../../fixtures/remap_share_copy.json"),
        )
        val file = candidates.firstOrNull { it.isFile }
            ?: error("Could not locate fixtures/remap_share_copy.json from ${File(".").absolutePath}")
        return JSONObject(file.readText(Charsets.UTF_8))
    }

    @Test fun copyMatchesSharedFixtureIdentically() {
        val f = loadFixture()

        val list = f.getJSONObject("list")
        assertEquals(list.getString("share_button"), RemapShare.SHARE_BUTTON)
        assertEquals(list.getString("sharing_button"), RemapShare.SHARING_BUTTON)
        assertEquals(list.getString("shared_with"), RemapShare.SHARED_WITH)
        assertEquals(list.getString("other_heading"), RemapShare.OTHER_HEADING)
        assertEquals(list.getString("stop_button"), RemapShare.STOP_BUTTON)

        val sheet = f.getJSONObject("sheet")
        assertEquals(sheet.getString("title"), RemapShare.SHEET_TITLE)
        val five = sheet.getJSONArray("five_lines")
        assertEquals(5, five.length())
        assertEquals((0 until five.length()).map { five.getString(it) }, RemapShare.FIVE_LINES)
        assertEquals(sheet.getString("audience_label"), RemapShare.AUDIENCE_LABEL)
        assertEquals(sheet.getString("save_button"), RemapShare.SAVE_BUTTON)
        assertEquals(sheet.getString("saved"), RemapShare.SAVED)
        assertEquals(sheet.getString("readers_none"), RemapShare.READERS_NONE)

        val stop = f.getJSONObject("stop")
        assertEquals(stop.getString("title"), RemapShare.STOP_TITLE)
        assertEquals(stop.getString("body"), RemapShare.STOP_BODY)
        assertEquals(stop.getString("confirm"), RemapShare.STOP_CONFIRM)
        assertEquals(stop.getString("cancel"), RemapShare.STOP_CANCEL)
        assertEquals(stop.getString("stopped"), RemapShare.STOPPED)

        val errors = f.getJSONObject("errors")
        assertEquals(errors.getString("offline_share"), RemapShare.OFFLINE_SHARE)
        assertEquals(errors.getString("offline_stop"), RemapShare.OFFLINE_STOP)
        assertEquals(errors.getString("no_answer"), RemapShare.NO_ANSWER)
        assertEquals(errors.getString("still_unsure"), RemapShare.STILL_UNSURE)
        assertEquals(errors.getString("check_again"), RemapShare.CHECK_AGAIN)

        val companions = f.getJSONObject("companions")
        assertEquals(companions.getString("archive_note"), RemapShare.ARCHIVE_NOTE)
        assertEquals(companions.getString("reverse_note"), RemapShare.REVERSE_NOTE)
        assertEquals(companions.getString("apply_again_note"), RemapShare.APPLY_AGAIN_NOTE)
        assertEquals(companions.getString("preview_note"), RemapShare.PREVIEW_NOTE)
    }

    @Test fun templatesFillNamesAndAudience() {
        val lines = RemapShare.shareFiveLines("Wren", "Ember")
        assertEquals(5, lines.size)
        assertTrue(lines[0].contains("Ember instead of Wren"))
        assertTrue(lines[4].contains("Archiving Wren or Ember"))
        assertEquals("Shared with Friends", RemapShare.sharedWithLine(Audience("friends")))
        assertEquals("Shared with Close", RemapShare.sharedWithLine(Audience("buckets", listOf("b1")), mapOf("b1" to "Close")))
        assertEquals(
            "Nobody you chose can see it yet. Check who can open Wren’s and Ember’s profiles.",
            RemapShare.readersNoneNote("Wren", "Ember"),
        )
        assertEquals(
            "You’re offline. They keep seeing Ember until you connect and stop sharing.",
            RemapShare.offlineStopNote("Ember"),
        )
        assertEquals(
            "If you share Wren’s remap with friends, that stops. Unarchiving Wren doesn’t start it again.",
            RemapShare.archiveShareNote("Wren"),
        )
    }

    @Test fun offlineAndNoAnswerMessagesMatch() = runBlocking {
        val offlinePut = RemapShare.put("r1", "none:b", Audience("friends"), online = false) { _, _, _ ->
            error("must not call server when offline")
        }
        assertTrue(offlinePut is ShareApiResult.Err)
        assertEquals(ShareApiErrorKind.Offline, (offlinePut as ShareApiResult.Err).kind)
        assertEquals(RemapShare.OFFLINE_SHARE, offlinePut.message)

        val offlineStop = RemapShare.delete("r1", "Ember", online = false) { _, _, _ ->
            error("must not call server when offline")
        }
        assertTrue(offlineStop is ShareApiResult.Err)
        assertEquals(ShareApiErrorKind.Offline, (offlineStop as ShareApiResult.Err).kind)
        assertEquals("You’re offline. They keep seeing Ember until you connect and stop sharing.", offlineStop.message)

        val noAnswerPut = RemapShare.put("r1", "none:b", Audience("friends"), online = true) { _, _, _ ->
            throw IOException("timeout")
        }
        assertTrue(noAnswerPut is ShareApiResult.Err)
        assertEquals(ShareApiErrorKind.NoAnswer, (noAnswerPut as ShareApiResult.Err).kind)
        assertEquals(RemapShare.NO_ANSWER, noAnswerPut.message)
    }

    @Test fun readersNoneAndConflictAreParsed() = runBlocking {
        val saved = RemapShare.put("r1", "none:b", Audience("buckets", listOf("b1")), online = true) { method, path, body ->
            assertEquals("PUT", method)
            assertEquals("/remaps/r1/sharing", path)
            assertEquals("none:b", body?.getString("expect"))
            assertEquals("buckets", body?.getJSONObject("audience")?.getString("mode"))
            assertEquals("b1", body?.getJSONObject("audience")?.getJSONArray("bucket_ids")?.getString(0))
            JSONObject(
                """{"remap_id":"r1","state":"on","expect":"rev2","audience":{"mode":"buckets","bucket_ids":["b1"]},"readers":"none","can_share":true,"reason":null}""",
            )
        }
        assertTrue(saved is ShareApiResult.Ok)
        val item = (saved as ShareApiResult.Ok).data
        assertEquals("on", item.state)
        assertEquals("none", item.readers)
        assertEquals(listOf("b1"), item.audience?.buckets)

        val conflict = RemapShare.put("r1", "rev1", Audience("friends"), online = true) { _, _, _ ->
            throw ApiException(
                "This was changed on another device. Here is how it is now.",
                "sharing_changed",
                JSONObject("""{"item":{"remap_id":"r1","state":"on","expect":"rev3","audience":{"mode":"friends"},"readers":"some","can_share":true,"reason":null}}"""),
                409,
            )
        }
        assertTrue(conflict is ShareApiResult.Err)
        val err = conflict as ShareApiResult.Err
        assertEquals(ShareApiErrorKind.Conflict, err.kind)
        assertNotNull(err.item)
        assertEquals("rev3", err.item?.expect)
        assertEquals("some", err.item?.readers)
    }

    @Test fun archiveAndPreviewGatingMatchOneToOneRule() {
        val now = 10_000L
        fun remap(
            reversed: Boolean = false,
            untilAt: Long? = null,
            effectiveAt: Long = 5_000L,
            mode: String = "recreated",
            past: String = "heirs",
            from: List<String> = listOf("wren"),
            to: List<String> = listOf("ember"),
        ): JSONObject = JSONObject()
            .put("id", "r1")
            .put("reversed", reversed)
            .put("effective_at", effectiveAt)
            .put("until_at", untilAt ?: JSONObject.NULL)
            .put(
                "entries",
                JSONArray().put(
                    JSONObject()
                        .put("mode", mode)
                        .put("past", past)
                        .put("from", JSONArray(from))
                        .put("to", JSONArray(to)),
                ),
            )

        assertNotNull(RemapShare.archiveRemapShareNote(listOf(remap()), "wren", "Wren", now))
        assertNotNull(RemapShare.archiveRemapShareNote(listOf(remap()), "ember", "Ember", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap()), "other", "Other", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(reversed = true)), "wren", "Wren", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(untilAt = 20_000L)), "wren", "Wren", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(effectiveAt = 20_000L)), "wren", "Wren", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(past = "keep")), "wren", "Wren", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(mode = "split")), "wren", "Wren", now))
        assertNull(RemapShare.archiveRemapShareNote(listOf(remap(from = listOf("wren", "ash"))), "wren", "Wren", now))

        fun preview(
            settled: Boolean = true,
            bounded: Boolean = false,
            mode: String = "replaced",
            past: String = "heirs",
            from: List<String> = listOf("wren"),
            to: List<String> = listOf("ember"),
        ): JSONObject = JSONObject()
            .put("settled", settled)
            .put("bounded", if (bounded) JSONObject() else JSONObject.NULL)
            .put(
                "members",
                JSONArray().put(
                    JSONObject()
                        .put("mode", mode)
                        .put("past", past)
                        .put("from", JSONArray(from))
                        .put("to", JSONArray(to)),
                ),
            )

        assertTrue(RemapShare.isOneToOnePreviewJson(preview()))
        assertFalse(RemapShare.isOneToOnePreviewJson(preview(settled = false)))
        assertFalse(RemapShare.isOneToOnePreviewJson(preview(bounded = true)))
        assertFalse(RemapShare.isOneToOnePreviewJson(preview(past = "keep")))
        assertFalse(RemapShare.isOneToOnePreviewJson(preview(mode = "merged")))
        assertFalse(RemapShare.isOneToOnePreviewJson(preview(to = listOf("ember", "ash"))))
    }

    @Test
    fun archivingDoesNotAskWhenTheRemapsCannotBeRead() = runBlocking {
        val remap = JSONObject("""{"reversed":false,"effective_at":1,"until_at":null,
            "entries":[{"mode":"replaced","past":"heirs","from":["rook"],"to":["vale"]}]}""")
        suspend fun press(id: String, remaps: suspend () -> List<JSONObject>): List<String> {
            val said = mutableListOf<String>()
            RemapShare.beforeArchive(remaps, id, "Rook", failed = { said += "failed: $it" }) { said += "asks: $it" }
            return said
        }
        assertEquals(listOf("asks: " + RemapShare.archiveShareNote("Rook")), press("rook") { listOf(remap) })
        assertEquals(listOf("asks: null"), press("kai") { listOf(remap) })
        assertEquals(listOf("failed: the log is locked"), press("rook") { throw IllegalStateException("the log is locked") })
        assertEquals("one without words still says something", listOf("failed: java.io.IOException"), press("rook") { throw IOException() })
        // the editor left meanwhile: neither
        assertTrue(runCatching { press("rook") { throw CancellationException() } }.exceptionOrNull() is CancellationException)
        // and the editor has no other way to the question
        val editor = File("src/main/kotlin/garden/vayne/chorus/ui/MemberEditor.kt").readText()
        val asking = editor.substringAfter("RemapShare.beforeArchive(").substringBefore("}.padding")
        assertTrue("confirmArchive = true" in asking)
        assertEquals(2, editor.split("confirmArchive = true").size)
    }
}
