package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

data class RelationshipType(val id: String, val name: String, val inverseName: String?, val symmetric: Boolean)
data class MemberRelationship(val id: String, val fromMemberId: String, val toKind: String,
    val toId: String?, val toLabel: String?, val typeId: String, val note: String?, val visibility: String = "{\"mode\":\"private\"}")
data class ProfileLink(val id: String, val type: String, val target: String, val note: String?)
/** One line of F6.5: who is on the other end of a link, and how. [inside] is one of our own members, or a group;
 *  [groups]: a group is an end; [needs]: a note or visibility edit needs ident4. */
data class RelationshipRow(val id: String, val otherId: String?, val name: String, val inside: Boolean, val type: String, val note: String?, val outgoing: Boolean,
    val groups: Boolean = false, val needs: Boolean = false)

/** Account-local relationship rows and their profile labels. */
object LocalRelationships {
    private val containsIds = java.util.concurrent.ConcurrentHashMap<String, String>()
    private fun containsType(account: String?) = account?.let {
        containsIds.getOrPut(it) { typeTemplates(it).getValue("contains").id }
    }

    internal fun pickerTypes(types: List<RelationshipType>, account: String?): List<RelationshipType> {
        val dual = DualEdit.typeId(account)
        val contains = containsType(account)
        return types.filter { it.id != dual && it.id != contains }
    }

    private fun stableLink(account: String?, link: MemberRelationship, ends: JSONArray?): Boolean {
        if (account == null || ends == null || link.typeId != containsType(account)) return false
        return (0 until ends.length()).any {
            val end = ends.optJSONObject(it)
            end?.optString("kind") == "member" && link.id == uniffi.chorus_ffi.containsRowId(account, end.optString("id"))
        }
    }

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

    /** A type as projected; before the identity rows load, what the type list knows of it. */
    private fun typeFields(model: Model, id: String): JSONObject = RelationMore.fields(model.identityProjection, id, "relationship_type")
        ?: model.relationshipTypes.find { it.id == id }?.let { typePayload(it.name, it.inverseName, it.symmetric) } ?: JSONObject()

    /** Core's `needs` is a list of capabilities; what waits for the server's grant today is `ident4`. */
    internal fun needsIdent4(answer: JSONObject): Boolean =
        answer.optJSONArray("needs")?.let { a -> (0 until a.length()).any { a.getString(it) == "ident4" } } ?: false

    internal data class View(val rows: List<RelationshipRow>, val pairs: List<RelationMore.PairRow>)

    private val ROW = listOf("type_id", "form", "ends", "from_member_id", "to_kind", "to_id", "to_label")

    /** Every row [id] is an end of, as core reads it from there (D-443, `relationship_view`): who is on
     *  the other side, in which words, and whether changing it needs ident4. */
    private fun described(model: Model, id: String, stored: Map<String, JSONObject?>, others: Map<String, String>,
                          links: List<MemberRelationship> = model.relationships): Map<String, JSONObject> {
        val rows = JSONObject()
        val types = JSONObject()
        val current = JSONObject()
        val names = JSONObject()
        fun member(id: String) {
            if (current.has(id)) return
            val now = model.lineage?.current(id) ?: listOf(id)
            current.put(id, JSONArray(now))
            for (m in now + id) (model.member(m)?.shownName ?: others[m] ?: model.goneNames[m])?.let { names.put(m, it) }
        }
        for (link in links) {
            val f = stored[link.id]
            // a group row says nothing until its ends are here
            if (f == null && link.toKind == "group") continue
            val row = JSONObject()
            if (f != null) for (key in ROW) f.opt(key)?.let { row.put(key, it) }
            else row.put("type_id", link.typeId).put("from_member_id", link.fromMemberId).put("to_kind", link.toKind)
                .put("to_id", link.toId ?: JSONObject.NULL).put("to_label", link.toLabel ?: JSONObject.NULL)
            row.optJSONArray("ends")?.let { ends ->
                for (i in 0 until ends.length()) ends.optJSONObject(i)?.let { e ->
                    val end = e.optString("id")
                    if (e.optString("kind") == "group") model.group(end)?.let { names.put(end, it.name) } else member(end)
                }
            }
            row.string("from_member_id")?.let(::member)
            if (row.optString("to_kind") == "member") row.string("to_id")?.let(::member)
            rows.put(link.id, row)
            if (!types.has(link.typeId)) types.put(link.typeId, typeFields(model, link.typeId))
        }
        if (rows.length() == 0) return emptyMap()
        val input = JSONObject().put("account", model.viewerAccountId.orEmpty()).put("types", types).put("rows", rows)
            .put("current", current).put("names", names)
            .put("self", JSONObject().put("kind", if (model.group(id) != null) "group" else "member").put("id", id))
        val out = JSONArray(uniffi.chorus_ffi.relationshipRows(input.toString()))
        return (0 until out.length()).map(out::getJSONObject).associateBy { it.getString("id") }
    }

    /** The relationship that decides [member]'s subsystem link, also when the lists leave it out: the link's own row, one
     *  that is over, or one between others. Read from [member]'s side when they are in it. */
    internal fun deciding(model: Model, link: SubsystemSwitches.Link.Relationship, member: String): RelationshipRow? {
        val f = JSONObject((SubsystemSwitches.raw(model.identityProjection ?: return null, "relationship", link.id) ?: return null).toString())
        link.ends?.let { f.put("ends", it) }
        val type = f.string("type_id") ?: return null
        val row = MemberRelationship(link.id, "", "group", null, null, type, f.string("note"))
        val sides = listOf(member) + (link.ends?.let { a -> List(a.length()) { a.getJSONObject(it).getString("id") } }
            ?: listOfNotNull(f.string("from_member_id"), f.string("to_id")))
        val v = sides.firstNotNullOfOrNull { described(model, it, mapOf(link.id to f), emptyMap(), listOf(row))[link.id] } ?: return null
        val inIt = v.getJSONArray("members").let { a -> (0 until a.length()).any { a.getString(it) == member } }
        // somebody else's relationship is named by everyone in it
        val name = link.group ?: v.getString(if (inIt) "name" else "everyone")
        return RelationshipRow(link.id, v.string("other_id"), name, true, v.getString("label"), row.note,
            v.getBoolean("outgoing"), v.getBoolean("groups"), needsIdent4(v))
    }

    /** Resolve membership once for the profile, the ordinary editor and Advanced. Only direct ends appear here. */
    internal fun view(model: Model, memberId: String, now: Long, others: Map<String, String> = emptyMap()): View {
        val types = model.relationshipTypes.associateBy { it.id }
        val fields = model.relationships.associate { it.id to RelationMore.fields(model.identityProjection, it.id) }
        val replaced = fields.values.mapNotNullTo(hashSetOf()) { it?.string("supersedes") }
        val pairs = mutableListOf<RelationMore.PairRow>()
        val plain = mutableListOf<RelationshipRow>()
        val views = described(model, memberId, fields, others)
        for (link in model.relationships) {
            val v = views[link.id] ?: continue
            val f = fields[link.id]
            val people = v.getJSONArray("members").let { a -> List(a.length(), a::getString) }
            val opposite = v.getJSONArray("others").let { a -> List(a.length(), a::getJSONObject) }
            val groups = v.getBoolean("groups")
            val written = f?.optJSONArray("ends")
            if (stableLink(model.viewerAccountId, link, written)) continue
            // a dual has its own sheet; only one of two members is edited here too, under Advanced
            val dual = written != null &&
                RelationMore.fields(model.identityProjection, link.typeId, "relationship_type")?.optString("template") == "dual"
            if (dual && (groups || written!!.length() > 2)) continue
            val until = f?.optLong("until_at")?.takeUnless { f.isNull("until_at") }
            val ended = link.id in replaced || (until != null && until <= now)
            if (f != null && people.all { it in model.ownMemberIds } && opposite.all { it.getString("kind") in setOf("member", "group") }) {
                val sides = v.optJSONArray("sides")?.let { a -> List(a.length(), a::getString) }
                pairs += RelationMore.PairRow(link.id, v.getString("title"), v.getString("everyone"), sides,
                    types[link.typeId]?.name ?: "Relationship", people.firstOrNull().orEmpty(),
                    f.optLong("since_at").takeUnless { f.isNull("since_at") }, until, ended, dual, !f.optBoolean("certain", true))
            }
            if (ended || dual) continue
            plain += RelationshipRow(link.id, v.string("other_id"), v.getString("name"),
                opposite.all { it.getString("kind") == "group" || model.member(it.getString("id")) != null },
                v.getString("label"), link.note, v.getBoolean("outgoing"), groups, needsIdent4(v))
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
