package garden.vayne.chorus.ui

import androidx.compose.runtime.*
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.runtime.saveable.rememberSaveable
import garden.vayne.chorus.data.*
import org.json.JSONObject

private fun <T> Set<T>.tick(item: T, on: Boolean) = if (on) this + item else this - item

internal fun chatGains(rows: List<JSONObject>) = rows.groupBy { it.getString("heir") }
    .mapValues { (_, gains) -> gains.distinctBy { it.getString("id") } }

/** Chats nobody they list is left in: closed for us, or kept open by the maintainer (§4.5). Who that is stands under
 * "Chats they join". */
internal fun nobodyLeft(rows: List<JSONObject>) = rows.filter { it.optString("fate") in listOf("no_longer_present", "maintainer") }

internal fun nobodyLeftLine(row: JSONObject, chat: String, names: (List<String>) -> String): String {
    val ids = row.idsOf("members")
    return "“$chat”: ${names(ids)} ${if (ids.size == 1) "is" else "are"} no longer present. " +
        if (row.optString("fate") == "maintainer") "The temporary maintainer keeps this chat open." else "Nobody here will see this chat."
}

private fun LazyListScope.heading(text: String) = item { SectionLabel(text) }

internal fun LazyListScope.remapReview(model: Model, d: RemapDraft, p: RemapPreview, shown: (String?) -> Boolean,
    update: (RemapDraft) -> Unit) {
    val r = p.result
    fun name(id: String) = d.name(model, id)
    fun names(ids: List<String>) = d.names(model, ids)
    if (!r.getBoolean("settled")) {
        block {
            RemapText("This remap can't be recorded", true)
            FormNote("Chorus can't work out who is who after it. Nothing was changed.", warning = true)
            for (round in r.rowsOf("rounds")) {
                val stage = if (round.getInt("stage") == 2) "Fronts" else "Subsystems and relationships"
                val n = round.getInt("rounds")
                RemapText(if (round.getBoolean("settled")) "$stage: settled." else
                    "$stage: still changing after $n ${if (n == 1) "round" else "rounds"}.")
                val cycles = round.getJSONArray("closed")
                for (i in 0 until cycles.length()) {
                    val ids = cycles.getJSONArray(i)
                    RemapText("These go round in a circle: " + List(ids.length()) { name(ids.getString(it)) }.joinToString() + ".")
                }
            }
        }
        return
    }
    // [shown] is keyed on the device-chat revision by the caller so expiry/resume refresh it.
    val channels by lazy { model.channels.associateBy { it.id } }
    fun chat(id: String): String {
        val c = channels[id] ?: return id
        return if (shown(id)) c.name else "A chat with ${names(c.memberIds.filter { model.member(it) != null })}"
    }
    fun chatRows(key: String) = r.rowsOf(key).filter { it.getString("what") in listOf("chat", "private_chat") }
        .sortedBy { it.getString("what") != "private_chat" }
    item { FormNote("Nothing is changed yet.") }
    heading("Who changes")
    remapRows(d.changes) { RemapText(it.line(::name)) }
    remapRows(p.created) { RemapText("${name(it)} is new and starts visible to only us.") }
    if (d.start > System.currentTimeMillis()) item { FormNote("This date is in the future. New members and archiving happen as soon as you confirm; the rest starts on ${remapDate(d.start)}.") }
    val losses = chatRows("losses").groupBy { it.getString("member") }
    val joins = chatRows("gains")
    if (joins.isNotEmpty()) heading("Chats they join")
    remapRows(chatGains(joins).entries.toList(), { "joins:${it.key}" }) { (id, rows) ->
        RemapText("${name(id)} will see:", true)
        var all by rememberSaveable(id) { mutableStateOf(false) }
        val short = rows.size > 6 && !all
        rows.take(if (short) 5 else rows.size).forEach { gain ->
            val via = gain.getString("via")
            val type = if (gain.getString("what") == "private_chat") "Private chat" else "Members' chat"
            val channel = gain.getString("id")
            val detail = when {
                via == id -> ""
                losses[via].orEmpty().any { it.getString("id") == channel } -> " · was ${name(via)}'s"
                else -> " · ${name(via)}'s"
            }
            FormNote(type + detail, title = chat(channel))
        }
        if (short) DrawerButton("Show all ${rows.size}", { all = true }, ButtonKind.Quiet)
    }
    val dangling = nobodyLeft(chatRows("dangling"))
    val dormant = d.changes.filter { it.mode == ChangeMode.dormant }.flatMap { it.from }.toSet()
    val leave = losses.filterKeys { it !in dormant }.mapValues { (_, rows) ->
        rows.filterNot { loss -> dangling.any { it.getString("id") == loss.getString("id") } }
    }.filterValues { it.isNotEmpty() }
    if (leave.isNotEmpty() || dangling.isNotEmpty()) heading("Chats they leave")
    remapRows(leave.entries.toList()) { (id, rows) ->
        RemapText("${name(id)} will stop seeing: " + rows.joinToString { "“${chat(it.getString("id"))}”" } + ".")
    }
    remapRows(dangling) { RemapText(nobodyLeftLine(it, chat(it.getString("id")), ::names)) }
    if (p.archives.isNotEmpty()) heading("Archive")
    remapRows(p.archives) { tick ->
        val id = tick.getString("member")
        val who = name(id)
        ToggleRow("Archive $who", id in p.archived) { update(d.copy(archive = d.archive + (id to it))) }
        if (tick.getBoolean("beyond_us")) FormNote("Friends who can see $who will see $who archived as soon as you confirm.", warning = true)
        val lost = losses[id].orEmpty()
        if (id in dormant && id in p.archived && lost.isNotEmpty())
            FormNote("Archiving takes $who out of: " + lost.joinToString { "“${chat(it.getString("id"))}”" } + ".")
    }
    val swaps = r.idsOf("swapped")
    if (swaps.isNotEmpty()) {
        block {
            RemapText(names(swaps) + if (swaps.size == 2) " swap places, so each goes on as the other." else " trade places, so each goes on as another.")
            RemapText("Archive the swapped members?", true)
            RemapChoices(listOf("false" to "Keep them", "true" to "Archive them"), d.swapped.toString()) {
                update(d.copy(swapped = it.toBoolean(), archive = d.archive - swaps.toSet()))
            }
        }
    }
    if (p.past.isNotEmpty()) heading("Switches after the date")
    remapRows(p.past.groupBy { it.getString("member") }.entries.toList()) { (member, rows) ->
        rows.forEach { row ->
            val n = row.getInt("count")
            val who = name(member)
            val date = remapDate(d.start)
            val line = if (n == 1) "1 switch after $date names $who." else "$n switches after $date name $who."
            val heirs = row.idsOf("heirs")
            RemapText(line + when {
                rows.size <= 1 -> ""
                heirs.isEmpty() -> " They stay as recorded."
                else -> " They read as ${names(heirs)}."
            })
        }
        val heirs = rows.first().idsOf("heirs")
        val read = when {
            rows.size > 1 -> "Read them as shown above"
            heirs.isEmpty() -> "Keep them as recorded"
            else -> "Read them as ${names(heirs)}"
        }
        RemapChoices(listOf("false" to read, "true" to "Move them to Trash"), (member in d.trash).toString()) {
            update(d.copy(trash = d.trash.tick(member, it.toBoolean())))
        }
        if (member in d.trash) FormNote("You can bring them back in Front history, under Saved entries. A switch that names several people moves as a whole.")
    }
    if (r.rowsOf("converging").isNotEmpty()) heading("Counting")
    remapRows(r.rowsOf("converging")) {
        val from = it.idsOf("from")
        val heir = it.getString("heir")
        RemapText("${names(from)} ${if (from.size == 2) "both" else "all"} read as ${name(heir)} now.")
        ToggleRow("Count as one in polls and reactions?", it.getString("counts") == "merged") { on ->
            update(d.withCounting(heir, on))
        }
        if (it.getString("counts") == "merged")
            FormNote("Reactions count as one on your devices. Polls still count each vote, and friends see separate counts.")
    }
    r.optJSONObject("bounded")?.let { b ->
        if (b.rowsOf("expires").isNotEmpty()) heading("When it ends")
        val end = remapDate(b.getLong("until_at"))
        remapRows(b.rowsOf("expires")) { e ->
            val during = e.idsOf("during")
            val after = e.idsOf("after")
            val kept = b.rowsOf("kept").firstOrNull { it.getString("member") == e.getString("member") }?.idsOf("heirs") ?: during
            if (during != after) RemapText("After $end, history written between ${remapDate(d.start)} and $end still reads as ${names(kept).ifEmpty { "nobody" }}; access goes back to ${names(after).ifEmpty { "nobody" }}.")
        }
    }
    val front = r.idsOf("fronting")
    if (front.isNotEmpty() || r.rowsOf("conflicts").any { it.optString("kind") in listOf("overlap", "also_inside") })
        heading("Good to know")
    if (front.isNotEmpty()) item { RemapText("${names(front)} ${if (front.size == 1) "is" else "are"} fronting now. Friends see no change in the front.") }
    remapRows(r.rowsOf("conflicts")) { c ->
        when (c.getString("kind")) {
            "overlap" -> p.history.firstOrNull { it.getString("id") == c.getString("remap") }?.let { other ->
                val ids = c.idsOf("members")
                val start = other.getLong("effective_at")
                val end = other.optLong("until_at", Long.MAX_VALUE)
                val dates = "from ${remapDate(start)}" + if (end == Long.MAX_VALUE) "" else " until ${remapDate(end)}"
                if (end <= d.start || (d.until ?: Long.MAX_VALUE) <= start) {
                    val verb = if (end <= d.start) (if (ids.size == 1) "was" else "were") else (if (ids.size == 1) "is" else "are")
                    RemapText("${names(ids)} $verb also in a remap $dates. The dates don't overlap.")
                } else RemapText("Another remap also changes ${names(ids)}, from ${remapDate(start)}. Both apply, in date order.")
            }
            "also_inside" -> RemapText("${name(c.getString("member"))} is also inside ${name(c.getString("container"))}.")
            "missing" -> FormNote("Still to name: ${names(c.idsOf("members"))}.", warning = true)
        }
    }
    item { FormNote("Friends keep seeing the names as they were recorded.") }
    if (RemapShare.isOneToOnePreview(p)) item { FormNote(RemapShare.PREVIEW_NOTE) }
    item(key = "more") { MoreRemap { OtherChanges(model, d, p, ::chat, update) } }
}

@Composable
private fun OtherChanges(model: Model, d: RemapDraft, preview: RemapPreview, chat: (String) -> String, update: (RemapDraft) -> Unit) {
    fun name(id: String) = d.name(model, id)
    val r = preview.result
    val types = model.relationshipTypes.associate { it.id to it.name }
    val links = model.relationships.associateBy { it.id }
    // a Dual row has its own words (IDENTITY §5.4.1)
    val duals = model.duals?.live.orEmpty().flatMap { it.rows }.associateBy { it.id }
    fun names(ids: List<String>) = d.names(model, ids)
    val groups = linkedSetOf<Pair<String, String>>()
    for (key in listOf("gains", "losses")) {
        val gain = key == "gains"
        for (row in r.rowsOf(key)) {
            val id = row.getString("id")
            val member = row.getString(if (gain) "heir" else "member")
            val who = name(member)
            val via = if (gain) row.getString("via") else member
            when (row.getString("what")) {
                "contains" -> {
                    val holder = preview.holders[id] ?: continue
                    val label = name(holder)
                    RemapText(when {
                        gain && via == holder -> "$who holds $label's subsystem."
                        gain -> "$who counts as inside $label."
                        member == holder -> "$who no longer holds the subsystem."
                        else -> "$who no longer counts as inside $label."
                    })
                }
                "group" -> {
                    val label = model.group(id)?.name ?: continue
                    RemapText(if (gain) "$who counts as in “$label”." else "$who no longer counts as in “$label”.")
                    if (gain) groups.add(id to member)
                }
                "relation" -> duals[id]?.let { dual ->
                    val other = names(dual.ends.filter { it != via })
                    RemapText(if (gain) DualEdit.gainText(who, other, name(via).takeIf { via != member }) else DualEdit.lossText(who, other))
                } ?: links[id]?.let { link ->
                    val other = name(if (link.fromMemberId == via) link.toId.orEmpty() else link.fromMemberId)
                    val label = types[link.typeId].orEmpty()
                    RemapText(if (gain) "$who has ${name(via)}'s relationship “$label” with $other."
                        else "$who no longer has the relationship “$label” with $other.")
                }
                "list" -> {
                    val label = model.memberLists.firstOrNull { it.id == id }?.name ?: continue
                    RemapText(if (gain) "$who is in the list “$label”." else "$who leaves the list “$label”.")
                }
                "sticky" -> {
                    val label = chat(id.removePrefix("autoproxy:"))
                    RemapText(if (gain) "$who speaks by default in “$label”." else "$who no longer speaks by default in “$label”.")
                }
                "notify_rule" -> if (gain) RemapText("$who follows ${name(id)}'s notification rules.")
            }
        }
    }
    if (groups.isNotEmpty()) FormNote("Counting as in a group doesn't change the group's own list. Tick to add them there too.")
    groups.forEach { pair ->
        ToggleRow("Add ${name(pair.second)} to “${model.group(pair.first)?.name}” too", pair in d.groups) {
            update(d.copy(groups = d.groups.tick(pair, it)))
        }
    }
    for (row in r.rowsOf("dangling") + r.rowsOf("conflicts")) {
        val reason = when (row.optString("kind", row.optString("fate"))) {
            "inactive" -> "one side has nobody left."
            "degenerate" -> "both sides are the same member now."
            "set_aside" -> "another one takes its place."
            else -> continue
        }
        val rowId = row.optString("relation", row.optString("id"))
        val link = links[rowId]
        val dual = duals[rowId]
        if (dual != null) RemapText(DualEdit.restsText(names(dual.ends), reason))
        else if (link == null) RemapText("A subsystem link rests: $reason")
        else RemapText("The relationship “${types[link.typeId]}” between ${name(link.fromMemberId)} and ${name(link.toId.orEmpty())} rests: $reason")
    }
    d.changes.forEach { c ->
        c.pass?.let { heir ->
            c.from.forEach { id -> model.member(id)?.handles?.forEach { RemapText("@$it passes from ${name(id)} to ${name(heir)}.") } }
        }
    }
}
