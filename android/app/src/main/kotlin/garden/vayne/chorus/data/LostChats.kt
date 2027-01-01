package garden.vayne.chorus.data

import org.json.JSONObject
import uniffi.chorus_ffi.CoreReplica

/**
 * THE way [Chorus] makes the model of what the replica holds (D-443): [p], its projection, has nothing of a lost chat,
 * so what the core says of them comes with it. A model without that lists and counts what was told of them before.
 */
internal fun replicaModel(r: CoreReplica, accountId: String, typing: TypingNames, removed: Map<String, Long>,
    p: JSONObject = JSONObject(r.projection()), previous: Model? = null): Model =
    Model.parse(p, accountId, typing, previous?.lineage, duals = previous?.duals, previous = previous, lost = LostChats.of(r, removed))

/**
 * The chats this account can't view any more (D-453, SYNC §6.5 "A lost chat"), as the screens read them: a lost chat
 * stays in the chat list, greyed, until it is back or somebody takes it off this device's list (D-568). Nothing of it
 * is in the projection, so no reader, count or search finds it anywhere else. Web's `lost-chats.ts` agrees.
 */
class LostChats private constructor(
    /** Every lost chat, with when it was lost. */
    val since: Map<String, Long>,
    /** When something last happened in each: its place in the list. */
    val last: Map<String, Long>,
    /** What was taken off this device's list, and for which loss of it. */
    private val removed: Map<String, Long>,
    private val rows: JSONObject,
    /** The account with the rows of the lost chats and their spaces beside the others, so the same rules list and name
     * them (whose private chat it is and who is here: D-097, D-098). Only for showing them: it holds no messages. */
    val names: Model? = null,
) {
    fun offList(id: String): Boolean = removed[id] != null && removed[id] == since[id]

    /** What the app would tell about a chat, without the lost ones: a mention there is neither listed nor counted. */
    fun without(items: List<InboxItem>): List<InboxItem> = if (since.isEmpty()) items else items.filter { it.channelId !in since }

    /** Whether a push about [chat] stays quiet: it is lost, and nothing says this came after (given back, a chat rings
     * again before this phone has heard of it). */
    fun quiet(chat: String, at: Long?): Boolean = since[chat]?.let { at == null || at <= it } == true

    /** What to keep as taken off the list once [ids] are: only what is still lost the same way. */
    fun removing(ids: Collection<String>): Map<String, Long> = since.filter { (id, _) -> id in ids || offList(id) }

    internal fun with(model: (JSONObject) -> Model, p: JSONObject): LostChats {
        val lostChannels = rows.optJSONObject("channel")?.takeIf { it.length() > 0 } ?: return this
        val out = JSONObject()
        for (key in p.keys()) out.put(key, p.get(key))
        val tables = JSONObject()
        p.optJSONObject("rows")?.let { all -> for (t in all.keys()) if (t !in CONTENT) tables.put(t, all.get(t)) }
        fun beside(table: String, lost: JSONObject?) {
            val merged = JSONObject()
            for (from in listOf(lost, tables.optJSONObject(table))) if (from != null) for (id in from.keys()) merged.put(id, from.get(id))
            tables.put(table, merged)
        }
        beside("channel", lostChannels)
        beside("space", rows.optJSONObject("space"))
        return LostChats(since, last, removed, rows, model(out.put("rows", tables)))
    }

    /** A lost chat, opened; [channel] and [space] are null for one this device can't name. [back]: it was given back, and
     * is here once the server has gone through it again. */
    data class Opened(val id: String, val channel: ChatChannel?, val space: ChatSpace?, val since: Long, val back: Boolean = false)

    companion object {
        val NONE = LostChats(emptyMap(), emptyMap(), emptyMap(), JSONObject())
        private val CONTENT = setOf("message", "attachment", "post")

        /** The device setting that holds what was taken off the list. */
        const val REMOVED = "setting:lost_chats_removed"

        fun of(r: CoreReplica, removed: Map<String, Long>): LostChats = parse(r.lostChats(), removed)

        /** What the core says ([uniffi.chorus_ffi.CoreReplica.lostChats]), with what was [removed] here. */
        fun parse(said: String, removed: Map<String, Long>): LostChats {
            if (said == "{}") return NONE
            val o = JSONObject(said)
            return LostChats(times(o.optJSONObject("since")), times(o.optJSONObject("last")), removed, o.optJSONObject("rows") ?: JSONObject())
        }

        fun removed(stored: String?): Map<String, Long> = stored?.let { runCatching { times(JSONObject(it)) }.getOrNull() }.orEmpty()

        private fun times(o: JSONObject?): Map<String, Long> = o?.keys()?.asSequence()?.associateWith(o::getLong).orEmpty()

        /** What its row and the opened chat say. */
        fun line(since: Long): String = "No longer available since ${ChatPresentation.listTimeLabel(since)}"

        /**
         * The lost chat that [channelId] opens, or [spaceId] when no chat is named and it has none left: then nothing of
         * a chat is there, and it never gives way to another one (which would be marked read, and written in). [last]:
         * what was open before, which stays while a chat given back is not here yet.
         */
        fun opened(model: Model, spaceId: String, channelId: String, last: Opened?): Opened? {
            fun asked(id: String, c: ChatChannel?) = if (channelId.isNotEmpty()) id == channelId
                else c != null && c.spaceId == spaceId && c.kind != "thread" && model.channels.none { it.spaceId == spaceId }
            val names = model.lost.names?.channels.orEmpty().associateBy { it.id }
            for ((id, since) in model.lost.since) if (asked(id, names[id]))
                return Opened(id, names[id], model.lost.names?.spaces?.firstOrNull { it.id == names[id]?.spaceId }, since)
            return last?.takeIf { l -> asked(l.id, l.channel) && model.channels.none { it.id == l.id } }?.copy(back = true)
        }
    }
}
