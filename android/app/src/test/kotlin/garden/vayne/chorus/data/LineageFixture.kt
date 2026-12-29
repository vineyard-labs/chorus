package garden.vayne.chorus.data

import java.time.Instant
import org.json.JSONArray
import org.json.JSONObject

/** An account whose members changed, projected by the real core from real ops (web: lineage-fixture.ts). */
object LineageFixture {
    const val DAY = 86_400_000L
    const val HOUR = 3_600_000L
    private fun id(n: Int) = "0192f8c2-0000-7000-8000-${n.toString(16).padStart(12, '0')}"
    val ME = id(0xacc)
    /** Noon UTC: when the fixture's remaps start unless they say otherwise. */
    val DEC1 = Instant.parse("2026-12-01T12:00:00Z").toEpochMilli()
    val NOW = Instant.parse("2026-12-12T12:00:00Z").toEpochMilli()
    val BEFORE = DEC1 - DAY
    val AFTER = DEC1 + DAY
    val wren = id(0xb1); val ember = id(0xb2); val ash = id(0xb3); val kit = id(0xb4); val moss = id(0xb5); val kai = id(0xb6)
    private val names = linkedMapOf(wren to "Wren", ember to "Ember", ash to "Ash", kit to "Kit", moss to "Moss", kai to "Kai")
    fun nameOf(id: String) = names[id] ?: "Someone"

    class Change(val from: List<String>, val to: List<String>, val mode: String, val past: String? = null)
    class Remap(vararg val changes: Change, val at: Long = DEC1, val until: Long? = null, val reversed: Boolean = false,
        val maintainer: String? = null)
    class Op(val at: Long, val kind: String, val entity: String, val payload: JSONObject, val scope: String = "account:$ME")

    fun remap(mode: String, from: String, vararg to: String, past: String? = null, at: Long = DEC1, until: Long? = null) =
        Remap(Change(listOf(from), to.toList(), mode, past), at = at, until = until)
    fun remapId(n: Int) = id(0xc00 + n)
    fun recordId(n: Int) = id(0xf000 + n)

    fun projected(remaps: List<Remap>, more: List<Op> = emptyList()): JSONObject = JSONObject(uniffi.chorus_ffi.project(ops(remaps, more)))

    /** The fixture's ops as a device stores them; a §3.2 patch (a type with no name, a row with a form) is v2. */
    fun ops(remaps: List<Remap>, more: List<Op> = emptyList()): String {
        val ops = ArrayList<Op>()
        names.entries.forEachIndexed { i, (id, name) -> ops += Op(DEC1 - 30 * DAY + i, "member.create", id, JSONObject().put("name", name).put("color", "#C0694E")) }
        remaps.forEachIndexed { i, r ->
            val entries = JSONArray(r.changes.mapIndexed { k, c ->
                JSONObject().put("id", id(0xd00 + i * 16 + k)).put("from", JSONArray(c.from)).put("to", JSONArray(c.to)).put("mode", c.mode)
                    .put("past", c.past ?: if (c.to.isEmpty()) "keep" else "heirs").put("counts", "merged").put("handles", "keep")
            })
            ops += Op(NOW - DAY + i, "remap.create", remapId(i), JSONObject().put("effective_at", r.at).put("until_at", r.until ?: JSONObject.NULL)
                .put("scope", "partial").put("entries", entries).apply { r.maintainer?.let { put("maintainer", it) } })
            if (r.reversed) ops += Op(NOW - DAY / 2, "remap.reverse", remapId(i), JSONObject().put("reversed", true))
        }
        val rows = JSONArray((ops + more).mapIndexed { i, o ->
            JSONObject().put("id", id(i + 1)).put("scope", o.scope).put("kind", o.kind).put("entity_id", o.entity).put("payload", o.payload)
                .put("v", if (o.kind == "reltype.set" && !o.payload.has("name") || o.kind == "relationship.set" && o.payload.has("form")) 2 else 1).put("device_at", o.at).put("tz_offset_min", 0).put("hlc", "${o.at.toString(16).padStart(12, '0')}-0000-00000001")
        })
        return rows.toString()
    }

    fun model(vararg remaps: Remap, more: List<Op> = emptyList(), now: Long = NOW): Model = Model.parse(projected(remaps.toList(), more), ME, now = now)
    fun lineage(vararg remaps: Remap, now: Long = NOW): Lineage = model(*remaps, now = now).lineage!!
}
