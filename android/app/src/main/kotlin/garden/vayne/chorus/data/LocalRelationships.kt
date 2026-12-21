package garden.vayne.chorus.data

import org.json.JSONObject

data class RelationshipType(val id: String, val name: String, val inverseName: String?, val symmetric: Boolean)
data class MemberRelationship(val id: String, val fromMemberId: String, val toKind: String,
    val toId: String?, val toLabel: String?, val typeId: String, val note: String?, val visibility: String = "{\"mode\":\"private\"}")
data class ProfileLink(val id: String, val type: String, val target: String, val note: String?)
/** One line of F6.5: who is on the other end of [memberId]'s link, and how. [inside] is one of our own members. */
data class RelationshipRow(val id: String, val otherId: String?, val name: String, val inside: Boolean, val type: String, val note: String?, val outgoing: Boolean)

/** Account-local relationship rows and their profile labels. */
object LocalRelationships {
    /** How many stored rows use type [typeId] (the type editor's Delete guard). Per type, never per member. */
    fun usesOfType(rows: List<MemberRelationship>, typeId: String): Int = rows.count { it.typeId == typeId }

    fun typePayload(name: String, inverseName: String?, symmetric: Boolean): JSONObject = JSONObject()
        .put("name", name).put("inverse_name", if (symmetric) name else inverseName ?: JSONObject.NULL)
        .put("is_symmetric", symmetric)

    fun linkPayload(fromMemberId: String, typeId: String, toMemberId: String?, toLabel: String?, note: String?, audience: Audience = Audience.PRIVATE): JSONObject =
        JSONObject().put("from_member_id", fromMemberId)
            .put("to_kind", if (toMemberId != null) "member" else "external")
            .put("to_id", toMemberId ?: JSONObject.NULL).put("to_label", toLabel ?: JSONObject.NULL)
            .put("type_id", typeId).put("note", note ?: JSONObject.NULL)
            .put("visibility", audience.toJson())

    fun types(p: JSONObject): List<RelationshipType> = rows(p, "relationship_type").mapNotNull { (id, f) ->
        val name = f.optString("name").takeIf { it.isNotBlank() } ?: return@mapNotNull null
        RelationshipType(id, name, f.string("inverse_name"), f.optBoolean("is_symmetric") || f.optInt("is_symmetric") == 1)
    }.sortedWith(compareBy<RelationshipType> { it.name.lowercase() }.thenBy { it.id })

    fun links(p: JSONObject): List<MemberRelationship> = rows(p, "relationship").mapNotNull { (id, f) ->
        val type = f.string("type_id") ?: return@mapNotNull null
        // Count the type without inventing an outgoing or incoming profile link.
        if (f.string("form") == "v2" || f.optJSONArray("ends") != null) {
            return@mapNotNull MemberRelationship(id, "", "group", null, null, type, f.string("note"),
                f.optJSONObject("visibility")?.toString() ?: "{\"mode\":\"private\"}")
        }
        val from = f.string("from_member_id") ?: return@mapNotNull null
        val kind = f.string("to_kind") ?: return@mapNotNull null
        val toId = f.string("to_id")
        val toLabel = f.string("to_label")
        if (toId == null && toLabel == null) return@mapNotNull null
        MemberRelationship(id, from, kind, toId, toLabel, type, f.string("note"), f.optJSONObject("visibility")?.toString() ?: "{\"mode\":\"private\"}")
    }

    internal data class View(val rows: List<RelationshipRow>, val pairs: List<RelationMore.PairRow>)

    /** Resolve membership once for the profile, the ordinary editor and Advanced. Only direct ends appear here. */
    internal fun view(model: Model, memberId: String, now: Long, others: Map<String, String> = emptyMap()): View {
        val types = model.relationshipTypes.associateBy { it.id }
        val fields = model.relationships.associate { it.id to RelationMore.fields(model.identityProjection, it.id) }
        val replaced = fields.values.mapNotNullTo(hashSetOf()) { it?.string("supersedes") }
        val pairs = mutableListOf<RelationMore.PairRow>()
        val plain = mutableListOf<RelationshipRow>()
        fun current(id: String): List<String> = model.lineage?.current(id) ?: listOf(id)
        for (link in model.relationships) {
            val f = fields[link.id]
            val ends = f?.optJSONArray("ends")
            val first: String
            val second: String?
            if (ends != null && (ends.length() > 2 || f.has("from_member_id") || (0 until ends.length()).any { ends.optJSONObject(it)?.optString("kind") == "group" })) {
                if (RelationMore.fields(model.identityProjection, link.typeId, "relationship_type")?.optString("template") == "dual") continue
                val direct = (0 until ends.length()).mapNotNull { ends.optJSONObject(it) }
                // a merged or replaced member reads as who they are now, as pairs do below
                val here = direct.find { end ->
                    val id = end.optString("id")
                    if (end.optString("kind") == "group") id == memberId else memberId in current(id)
                } ?: continue
                val type = types[link.typeId]
                val outgoing = here.optString("role") != "to"
                val label = if (outgoing) type?.name ?: "Relationship" else type?.inverseName ?: "${type?.name ?: "Relationship"} (incoming)"
                fun name(end: JSONObject): String {
                    val id = end.optString("id")
                    return if (end.optString("kind") == "group") model.groups.find { it.id == id }?.name ?: "Group"
                        else Lineage.andNames(current(id).map(model::memberName))
                }
                val until = f.optLong("until_at").takeUnless { f.isNull("until_at") }
                val ended = link.id in replaced || (until != null && until <= now)
                val author = direct.firstOrNull { it.optString("kind") == "member" }?.optString("id").orEmpty()
                val sides = direct.groupBy { it.optString("role") }
                val names = if ("from" in sides && "to" in sides)
                    listOf("from", "to").map { Lineage.andNames(sides.getValue(it).map(::name)) }
                    else direct.map(::name)
                pairs += RelationMore.PairRow(link.id, names, type?.name ?: "Relationship", author,
                    f.optLong("since_at").takeUnless { f.isNull("since_at") }, until, ended, false, !f.optBoolean("certain", true))
                if (!ended) plain += RelationshipRow(link.id, null, Lineage.andNames(direct.filter { it !== here }.map(::name)),
                    true, label, link.note, outgoing)
                continue
            }
            if (ends != null) {
                if (ends.length() != 2 || (0..1).any { ends.optJSONObject(it)?.optString("kind") != "member" }) continue
                first = ends.getJSONObject(0).getString("id")
                second = ends.getJSONObject(1).getString("id")
            } else {
                first = link.fromMemberId
                second = link.toId.takeIf { link.toKind == "member" }
            }
            val from = current(first)
            val to = second?.let(::current).orEmpty()
            val outgoing = memberId in from
            if (!outgoing && memberId !in to) continue
            val type = types[link.typeId]
            val until = f?.optLong("until_at")?.takeUnless { f.isNull("until_at") }
            val ended = link.id in replaced || (until != null && until <= now)
            if (f != null && first in model.ownMemberIds && second != null && second in model.ownMemberIds) {
                pairs += RelationMore.PairRow(link.id, listOf(from, to).map { Lineage.andNames(it.map(model::memberName)) },
                    type?.name ?: "Relationship", first, f.optLong("since_at").takeUnless { f.isNull("since_at") },
                    until, ended, ends != null, !f.optBoolean("certain", true))
            }
            if (ended || ends != null) continue
            val typeName = if (outgoing || type?.symmetric == true) type?.name ?: "Relationship"
                else type?.inverseName ?: "${type?.name ?: "Relationship"} (incoming)"
            val other = if (outgoing) to else from
            val local = other.mapNotNull(model::member)
            val name = if (local.isNotEmpty()) Lineage.andNames(local.map { it.shownName })
                else other.firstOrNull()?.let { others[it] } ?: link.toLabel ?: "Someone"
            plain += RelationshipRow(link.id, other.singleOrNull(), name, local.isNotEmpty(), typeName, link.note, outgoing)
        }
        return View(plain.sortedWith(compareByDescending<RelationshipRow> { it.inside }
            .thenBy { it.name.lowercase() }.thenBy { it.id }), pairs)
    }

    fun rows(model: Model, memberId: String, others: Map<String, String> = emptyMap()): List<RelationshipRow> =
        view(model, memberId, System.currentTimeMillis(), others).rows

    fun forMember(model: Model, memberId: String): List<ProfileLink> =
        rows(model, memberId).map { ProfileLink(it.id, it.type, it.name, it.note) }

    private fun JSONObject.string(key: String): String? =
        optString(key).takeIf { has(key) && !isNull(key) && it.isNotBlank() && it != "null" }

    private fun rows(p: JSONObject, table: String): List<Pair<String, JSONObject>> {
        val all = p.optJSONObject("rows")?.optJSONObject(table) ?: return emptyList()
        return all.keys().asSequence().mapNotNull { id ->
            val row = all.optJSONObject(id)?.takeIf { it.optBoolean("exists") }?.optJSONObject("fields")
                ?: return@mapNotNull null
            if (row.has("deleted_at") && !row.isNull("deleted_at")) return@mapNotNull null
            id to row
        }.toList()
    }
}
