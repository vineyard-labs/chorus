package garden.vayne.chorus.data

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.withContext
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.flow.update
import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.identityResolve

/**
 * The thin client bridge to core's R2r resolver (`identityResolve`) for this device's own data.
 * Core owns every exclusion rule; the device only builds the compact projection snapshot, chats
 * and presence its device view reads. Never use this view as server authorization (IDENTITY §11.5,
 * D-536).
 */
internal typealias IdentityResolveFn = (cfg: String, moment: String) -> String

internal val defaultIdentityResolver: IdentityResolveFn = { cfg, moment -> identityResolve(cfg, moment) }

private fun rowFields(table: JSONObject?, id: String): JSONObject? {
    val row = table?.optJSONObject(id) ?: return null
    if (!row.optBoolean("exists")) return null
    return row.optJSONObject("fields")
}

private fun rawString(fields: JSONObject?, key: String): String? {
    if (fields == null || !fields.has(key) || fields.isNull(key)) return null
    return fields.optString(key).takeIf { it.isNotEmpty() }
}

private fun rawPresent(fields: JSONObject, key: String): Boolean = fields.has(key) && !fields.isNull(key)

private fun malformedMembership(fields: JSONObject): Boolean {
    if (!rawPresent(fields, "member_ids")) return false
    val array = fields.optJSONArray("member_ids") ?: return true
    for (i in 0 until array.length()) if (array.opt(i) !is String) return true
    return false
}

private val configTables = listOf("system", "member", "member_group", "pref", "relationship_type", "relationship")

/** Existing data keeps acting even on releases that cannot write it. */
internal fun useResolver(p: JSONObject?, account: String?, lineage: Lineage?): Boolean {
    if (lineage?.hasMaintainer == true || FrontingLayers.stored(p, account) != null) return true
    val rows = p?.optJSONObject("rows") ?: return false
    return rows.optJSONObject("relationship") != null && rows.optJSONObject("relationship_type") != null
}

// applyDelta replaces these tables on write. Reference equality is their revision, independent
// of JSON key order. Message history stays mutable, so compare only the thread ancestry fields.
internal fun identityTable(section: String, table: String) =
    if (section == "sets") table == "group_membership"
    else table in configTables || table in Lineage.remapTables || table == "channel" || table == "space"

internal fun identityInputs(p: JSONObject, account: String, chats: Boolean): List<Any?> {
    val rows = p.optJSONObject("rows")
    return buildList {
        add(account)
        add(chats)
        for (name in configTables) add(rows?.optJSONObject(name))
        for (name in Lineage.remapTables) add(rows?.optJSONObject(name))
        add(p.optJSONObject("sets")?.optJSONObject("group_membership"))
        for (name in listOf("fronts", "front_systems")) add(p.optJSONObject(name)?.optJSONObject(account))
        if (chats) {
            add(rows?.optJSONObject("space"))
            add(rows?.optJSONObject("channel"))
        }
    }
}

internal fun sameParents(p: JSONObject, snapshot: JSONObject): Boolean {
    val rows = snapshot.getJSONObject("rows")
    val channels = rows.optJSONObject("channel") ?: return true
    val before = rows.optJSONObject("message")
    val after = p.optJSONObject("rows")?.optJSONObject("message")
    for (id in channels.keys()) {
        val parent = rawString(rowFields(channels, id), "parent_message_id") ?: continue
        val a = before?.optJSONObject(parent)
        val b = after?.optJSONObject(parent)
        if ((a == null) != (b == null) || a?.opt("exists") != b?.opt("exists") ||
            a?.optJSONObject("fields")?.opt("channel_id") != b?.optJSONObject("fields")?.opt("channel_id")) return false
    }
    return true
}

/** The compact projection core's device config and the chat input need; never other tables. */
internal fun identitySnapshot(p: JSONObject, accountId: String, chats: Boolean = true): JSONObject {
    val rows = JSONObject()
    val source = p.optJSONObject("rows")
    // Full rows for the tables core's device_config and lineage read.
    for (table in configTables) source?.optJSONObject(table)?.let { rows.put(table, it) }
    // Guard-only tables: keep the fields the raw channel/member checks and thread chain read, never
    // message bodies or unrelated channel metadata.
    fun pruned(table: String, keep: Set<String>, ids: Set<String>? = null) {
        if (!chats) return
        val tableRows = source?.optJSONObject(table) ?: return
        val out = JSONObject()
        for (id in ids?.iterator() ?: tableRows.keys()) {
            val row = tableRows.optJSONObject(id) ?: continue
            val copy = JSONObject()
            if (row.has("exists")) copy.put("exists", row.opt("exists"))
            val fields = row.optJSONObject("fields")
            if (fields != null) {
                val kept = JSONObject()
                for (key in keep) if (fields.has(key)) {
                    val value = fields.opt(key)
                    kept.put(key, value)
                }
                copy.put("fields", kept)
            }
            out.put(id, copy)
        }
        rows.put(table, out)
    }
    pruned("space", setOf("kind", "deleted_at"))
    pruned("channel", setOf("space_id", "kind", "name", "parent_message_id", "member_ids", "archived_at", "deleted_at"))
    val channels = rows.optJSONObject("channel")
    val parents = channels?.keys()?.asSequence().orEmpty().mapNotNull { id ->
        val fields = rowFields(channels, id)
        if (rawString(fields, "kind") == "thread") rawString(fields, "parent_message_id") else null
    }.toSet()
    // Keep an explicit tombstone so a stale history hint cannot resurrect its ancestry.
    pruned("message", setOf("channel_id"), parents)
    val sets = JSONObject()
    p.optJSONObject("sets")?.optJSONObject("group_membership")
        ?.let { sets.put("group_membership", it) }
    val copied = JSONObject().put("rows", rows).put("sets", sets)
    val remaps = Lineage.remapRows(p, JSONObject().put("rows", JSONObject())).getJSONObject("rows")
    for (key in remaps.keys()) rows.put(key, remaps.getJSONObject(key))
    val snapshot = JSONObject().put("rows", copied.getJSONObject("rows")).put("sets", copied.getJSONObject("sets"))
    val fronts = JSONObject()
    p.optJSONObject("fronts")?.optJSONObject(accountId)?.let { fronts.put(accountId, it) }
    snapshot.put("fronts", fronts)
    val named = JSONObject()
    p.optJSONObject("front_systems")?.optJSONObject(accountId)?.let { named.put(accountId, it) }
    snapshot.put("front_systems", named)
    return snapshot
}

/** The folded front system this device holds, in core's `front_system::System` shape; legacy Body
 * fronts still count as recorded presence. */
internal fun devicePresence(snapshot: JSONObject, accountId: String): JSONObject {
    val named = snapshot.optJSONObject("front_systems")?.optJSONObject(accountId)?.optJSONObject("system")
    if (named != null) return JSONObject(named.toString())
    val current = snapshot.optJSONObject("fronts")?.optJSONObject(accountId)?.optJSONArray("current")
    val own = JSONArray()
    if (current != null) for (i in 0 until current.length()) {
        val e = current.optJSONObject(i) ?: continue
        own.put(JSONObject()
            .put("subject_type", e.optString("subject_type"))
            .put("subject_id", e.optString("subject_id"))
            .put("layer_id", e.optString("level").ifEmpty { "front" })
            .put("is_primary", e.optBoolean("is_primary", false)))
    }
    if (own.length() == 0) return JSONObject().put("layers", JSONObject()).put("fronts", JSONObject())
    val body = JSONObject()
        .put("id", accountId)
        .put("name", "Body")
        .put("own", own)
        .put("authorship_layers", JSONObject.NULL)
        .put("notification_layers", JSONObject.NULL)
    return JSONObject().put("layers", JSONObject()).put("fronts", JSONObject().put(accountId, body))
}

/** Every existing channel (archived and deleted included) as core's `Chat` input. */
internal fun deviceChats(snapshot: JSONObject, ancestors: Map<String, ChatMessage> = emptyMap()): JSONObject {
    val rows = snapshot.optJSONObject("rows") ?: return JSONObject()
    val spaces = rows.optJSONObject("space")
    val channels = rows.optJSONObject("channel") ?: return JSONObject()
    val messages = rows.optJSONObject("message")
    val out = JSONObject()
    for (id in channels.keys().asSequence().sorted()) {
        val row = channels.optJSONObject(id) ?: continue
        if (!row.optBoolean("exists")) continue
        val f = row.optJSONObject("fields") ?: continue
        val spaceFields = rowFields(spaces, rawString(f, "space_id").orEmpty())
        val spaceKind = if (spaceFields != null && !rawPresent(spaceFields, "deleted_at")) rawString(spaceFields, "kind") else null
        val space = if (spaceKind == "internal" || spaceKind == "dm" || spaceKind == "shared") spaceKind else "other"
        val rawKind = rawString(f, "kind")
        val kind = if (rawKind == "thread" || rawKind == "member_dm") rawKind else "text"
        var parent: String? = null
        if (kind == "thread") {
            val parentMessage = rawString(f, "parent_message_id")
            if (parentMessage != null) {
                if (messages != null && messages.has(parentMessage)) {
                    val messageFields = rowFields(messages, parentMessage)
                    parent = rawString(messageFields, "channel_id")
                } else {
                    parent = ancestors[parentMessage]?.channelId?.takeIf { it.isNotEmpty() }
                }
            }
        }
        val listed: Any = if (malformedMembership(f)) JSONObject.NULL else {
            val array = f.optJSONArray("member_ids")
            if (array == null) JSONArray() else JSONArray(array.toString())
        }
        out.put(id, JSONObject()
            .put("id", id)
            .put("kind", kind)
            .put("space", space)
            .put("listed", listed)
            .put("thread_parent_channel", parent ?: JSONObject.NULL)
            .put("archived", rawPresent(f, "archived_at"))
            .put("deleted", rawPresent(f, "deleted_at")))
    }
    return out
}

/** Per projection snapshot, account, reader and ancestor set; a new Model invalidates it. */
internal class DeviceIdentity(
    private val cfgJson: String,
    private val presence: JSONObject,
    private val reader: String?,
    private val chats: JSONObject,
    private val resolver: IdentityResolveFn,
    private val publish: (Long) -> Unit,
) {
    private data class Cached(val value: JSONObject, val at: Long, val expiresAt: Long)
    private val cache = ConcurrentHashMap<String, Cached>()

    /** The full counted answer (for inseparable notes), cached too. */
    fun counted(now: Long): JSONObject = ask(now, "\u0000counted", null)

    /** Earliest cached nextExpiryMs still ahead of [now], for rendered-state invalidation. */
    fun nextExpiry(now: Long): Long? = cache.values.asSequence()
        .map { it.expiresAt }
        .filter { it != Long.MAX_VALUE && it > now }
        .minOrNull()

    fun query(query: JSONObject, now: Long = System.currentTimeMillis()): JSONObject =
        ask(now, query.toString(), query)

    fun composer(channel: String, now: Long) = query(JSONObject().put("channel", channel)
        .put("deviceView", true).put("deviceSpeakers", true), now)

    fun aligned(ids: Collection<String>) = query(JSONObject().put("speakers", JSONArray(ids.distinct()))).ids("side")

    /** Whether what these members recorded in the chat may be changed: the server's rule, each id as it reads now. */
    fun recorded(channel: String, members: Collection<String>, now: Long): Boolean = query(JSONObject().put("channel", channel)
        .put("deviceView", true).put("recorded", JSONArray(members)), now).optBoolean("recordedAllowed")

    /** Core's whole answer about one chat; null when it couldn't be asked. */
    fun access(channel: String, now: Long): JSONObject? = composer(channel, now).optJSONObject("chatAccess")

    fun privateSpeakers(channel: String) = access(channel, System.currentTimeMillis())?.ids("speakers").orEmpty().toList()

    private var lastComposer: JSONObject? = null
    private var allowed = emptySet<String>()

    @Synchronized
    fun speakers(channel: String, now: Long): Set<String> {
        val answer = composer(channel, now)
        if (lastComposer !== answer) {
            allowed = answer.ids("deviceSpeakers")
            lastComposer = answer
        }
        return allowed
    }

    private fun moment(now: Long) = JSONObject()
        .put("at", now)
        .put("presence", presence)
        .put("reader", reader ?: JSONObject.NULL)
        .put("chats", chats)

    fun previewType(draft: TypeDraft, names: JSONObject, terms: JSONObject): TypeImpact {
        val input = moment(System.currentTimeMillis()).put("names", names).put("terminology", terms)
        return TypeImpact(JSONObject(uniffi.chorus_ffi.identityPreviewType(cfgJson, input.toString(), draft.change().toString())))
    }

    @Synchronized
    private fun ask(now: Long, key: String, query: JSONObject?): JSONObject {
        val hit = cache[key]
        if (hit != null && now >= hit.at && now < hit.expiresAt) return hit.value
        val moment = moment(now)
        if (query != null) moment.put("query", query)
        val raw = try { resolver(cfgJson, moment.toString()) } catch (_: Exception) { return JSONObject() }
        val value = try { JSONObject(raw) } catch (_: Exception) { return JSONObject() }
        val expiry = value.opt("nextExpiryMs")
        val expiresAt = if (expiry is Number) expiry.toLong() else Long.MAX_VALUE
        cache[key] = Cached(value, now, expiresAt)
        if (expiresAt != Long.MAX_VALUE) publish(expiresAt)
        return value
    }
}

/**
 * Rendered device-chat answers must follow core's `nextExpiryMs` and refresh when the app resumes
 * even outside an expiry boundary. Compose readers key their remembered guards on [revision]; a
 * resume also advances [epoch] so cached DeviceIdentity answers are re-asked at the new moment.
 */
object DeviceChatRefresh {
    private val epoch = AtomicLong(0L)
    private val _revision = MutableStateFlow(0L)
    val revision: StateFlow<Long> = _revision

    internal suspend fun refreshRendered(current: () -> Model, render: (Model) -> Unit) {
        revision.collect { current().takeIf { it.acting }?.let(render) }
    }

    internal fun epoch(): Long = epoch.get()

    /** Resume: drop the old DeviceIdentity cache key and invalidate every rendered reader. */
    fun resume() {
        epoch.incrementAndGet()
        _revision.update { it + 1 }
    }

    /** A nextExpiryMs boundary passed: recompute the rendered readers against the same model. */
    fun expired() {
        _revision.update { it + 1 }
    }

    internal fun earliestExpiry(model: Model, now: Long): Long? {
        val active = "\u0000e${epoch()}"
        return model.identityCache.entries.asSequence().filter { it.key.endsWith(active) }
            .mapNotNull { it.value.nextExpiry(now) }.minOrNull()
    }

    // Keep a pending deadline even when composition outruns the clock. Only after consuming
    // that wake may we ignore elapsed entries and arm the next still-live answer.
    internal suspend fun watch(model: Model, nowMs: () -> Long = System::currentTimeMillis,
        wait: suspend (Long) -> Unit = { delay(it) }) {
        model.identityDeadline.collectLatest { at ->
            if (at != null) awaitDeviceChatWake(nowMs, { at }, wait) {
                synchronized(model.identityCache) {
                    if (model.identityDeadline.compareAndSet(at, earliestExpiry(model, nowMs()))) expired()
                }
            }
        }
    }

    /** Wake at the earliest pending expiry, in short steps (a delay stands still while asleep). */
    internal suspend fun awaitDeviceChatWake(
        nowMs: () -> Long = System::currentTimeMillis,
        nextExpiry: () -> Long?,
        wait: suspend (Long) -> Unit = { delay(it) },
        onWake: () -> Unit,
    ) {
        while (true) {
            val now = nowMs()
            val at = nextExpiry() ?: return
            val until = at - now
            if (until <= 0) break
            wait(until.coerceAtMost(10 * 60_000L))
            if (nowMs() >= at) break
        }
        onWake()
    }
}

internal fun deviceIdentity(
    model: Model,
    accountId: String,
    reader: String? = null,
    ancestors: Map<String, ChatMessage> = emptyMap(),
    resolver: IdentityResolveFn = defaultIdentityResolver,
    strict: Boolean = false,
): DeviceIdentity? {
    val snapshot = model.identityProjection ?: model.authorshipProjection ?: return null
    val ancestorKey = if (ancestors.isEmpty()) "" else ancestors.entries.sortedBy { it.key }
        .joinToString("\u0001") { "${it.key}:${it.value.channelId.orEmpty()}" }
    val resolverKey = if (resolver === defaultIdentityResolver) "" else "\u0000r${System.identityHashCode(resolver)}"
    val epoch = DeviceChatRefresh.epoch()
    val key = "$accountId\u0000${reader.orEmpty()}\u0000$ancestorKey$resolverKey:$strict\u0000e$epoch"
    synchronized(model.identityCache) {
        if (epoch != DeviceChatRefresh.epoch()) return null
        if (model.identityEpoch != epoch) {
            model.identityCache.clear()
            model.identityDeadline.value = null
            model.identityEpoch = epoch
        }
        model.identityCache[key]?.let { return it }
    }
    val rows = snapshot.getJSONObject("rows")
    val coreRows = JSONObject()
    for (table in rows.keys()) if (table !in setOf("message", "channel", "space"))
        coreRows.put(table, rows.get(table))
    if (strict) {
        val prefs = JSONObject(coreRows.optJSONObject("pref")?.toString() ?: "{}")
        prefs.put("||${ChatOrganize.HIDE_PRIVATE}", JSONObject().put("exists", true)
            .put("fields", JSONObject().put("value", true)))
        coreRows.put("pref", prefs)
    }
    val projection = JSONObject().put("rows", coreRows).put("sets", snapshot.getJSONObject("sets"))
    val answers = model.answers
    val created = DeviceIdentity(
        cfgJson = JSONObject().put("projection", projection).put("account", accountId).toString(),
        presence = devicePresence(snapshot, accountId),
        reader = reader,
        chats = deviceChats(snapshot, ancestors),
        resolver = resolver,
        publish = { at ->
            synchronized(answers.cache) {
                if (answers.epoch == epoch)
                    answers.deadline.update { current -> minOf(current ?: Long.MAX_VALUE, at) }
            }
        },
    )
    return synchronized(model.identityCache) {
        if (model.identityEpoch != epoch) null else model.identityCache.putIfAbsent(key, created) ?: created
    }
}

internal data class RawChannelInfo(
    val id: String,
    val kind: String,
    val spaceId: String,
    val name: String,
    val parentMessageId: String?,
    val malformed: Boolean,
)

internal fun rawChannelInfo(snapshot: JSONObject, id: String): RawChannelInfo? {
    val fields = rowFields(snapshot.optJSONObject("rows")?.optJSONObject("channel"), id) ?: return null
    return RawChannelInfo(
        id = id,
        kind = rawString(fields, "kind") ?: "text",
        spaceId = rawString(fields, "space_id").orEmpty(),
        name = rawString(fields, "name") ?: "Channel",
        parentMessageId = rawString(fields, "parent_message_id"),
        malformed = malformedMembership(fields),
    )
}

internal data class ChainChannel(val id: String, val kind: String, val spaceId: String, val name: String)

/** One thread's complete ancestry to its non-thread root from raw projection rows and ancestors. */
internal fun rawThreadChain(
    snapshot: JSONObject,
    channelId: String,
    ancestors: Map<String, ChatMessage> = emptyMap(),
): List<ChainChannel>? {
    val rows = snapshot.optJSONObject("rows")
    val messages = rows?.optJSONObject("message")
    val start = rawChannelInfo(snapshot, channelId) ?: return null
    if (start.malformed) return null
    val spaceId = start.spaceId
    val chain = ArrayList<ChainChannel>()
    val seen = HashSet<String>()
    var current = start
    while (true) {
        if (!seen.add(current.id)) return null
        if (current.spaceId != spaceId) return null
        chain.add(ChainChannel(current.id, current.kind, current.spaceId, current.name))
        if (current.kind != "thread") return chain
        val parentMessage = current.parentMessageId ?: return null
        val parentMessageChannel = if (messages != null && messages.has(parentMessage)) {
            rawString(rowFields(messages, parentMessage), "channel_id")
        } else {
            ancestors[parentMessage]?.channelId?.takeIf { it.isNotEmpty() }
        }
        val parentChannel = parentMessageChannel ?: return null
        current = rawChannelInfo(snapshot, parentChannel) ?: return null
        if (current.malformed) return null
    }
}

private fun modelThreadChain(model: Model, channelId: String, ancestors: Map<String, ChatMessage>): List<ChainChannel>? {
    val channels = model.channels.associateBy { it.id }
    val start = channels[channelId] ?: return null
    val spaceId = start.spaceId
    val parentOf = HashMap<String, String>()
    for (m in model.searchMessages) m.channelId?.let { parentOf[m.id] = it }
    for (list in model.chatMessages.values) for (m in list) parentOf[m.id] = m.channelId
    val chain = ArrayList<ChainChannel>()
    val seen = HashSet<String>()
    var current = start
    while (true) {
        if (!seen.add(current.id)) return null
        if (current.spaceId != spaceId) return null
        chain.add(ChainChannel(current.id, current.kind, current.spaceId, current.name))
        if (current.kind != "thread") return chain
        val parentMessage = current.parentMessageId ?: return null
        val parentChannel = parentOf[parentMessage] ?: ancestors[parentMessage]?.channelId?.takeIf { it.isNotEmpty() } ?: return null
        current = channels[parentChannel] ?: return null
    }
}

/** A thread's ancestry from the model's raw snapshot when present, else its parsed channels. */
internal fun threadChain(
    model: Model,
    channelId: String,
    ancestors: Map<String, ChatMessage> = emptyMap(),
): List<ChainChannel>? {
    val snapshot = model.identityProjection
    return if (snapshot != null) rawThreadChain(snapshot, channelId, ancestors) else modelThreadChain(model, channelId, ancestors)
}

/** Which raw member rows are ours, those in Trash too when [deleted]: the same ownership rule
 * `device_config` uses. A friend's card can be in the same table; somebody without a row is not ours. */
internal fun ownMemberIds(rows: JSONObject?, accountId: String, deleted: Boolean): Set<String> {
    val out = HashSet<String>()
    if (rows != null) for (id in rows.keys()) {
        val row = rows.optJSONObject(id) ?: continue
        if (!row.optBoolean("exists")) continue
        val f = row.optJSONObject("fields") ?: continue
        if (!deleted && rawPresent(f, "deleted_at")) continue
        val owner = rawString(f, "account_id")
        val by = rawString(f, "created_by_account_id")
        if ((owner == null || owner == accountId) && (by == null || by == accountId)) out.add(id)
    }
    return out
}

private fun ownMemberIds(snapshot: JSONObject?, model: Model, accountId: String, deleted: Boolean = false): Set<String> =
    if (snapshot != null) ownMemberIds(snapshot.optJSONObject("rows")?.optJSONObject("member"), accountId, deleted)
    else model.members.filter { ownMember(it.createdByAccountId, accountId) }.mapTo(HashSet()) { it.id }

/** The one client adapter for §5.7 list/composer visibility. Acting rows and saved exclusions
 * use core's batched answers. Other accounts retain the legacy membership fast path.
 * Malformed membership, unknown channels and non-own/unknown members fail closed on every path,
 * including unaffected channels and the no-exclusion fast path. */
internal class DeviceChatGuard(
    val acting: Boolean,
    private val affected: Set<String>,
    private val snapshot: JSONObject?,
    private val identity: DeviceIdentity?,
    private val modelChannels: Map<String, ChatChannel>,
    private val ownIds: Set<String>,
    private val now: Long?,
    private val ancestors: Map<String, ChatMessage>,
    ours: () -> Set<String>,
    /** Core, also where nothing else asks it. */
    private val records: () -> DeviceIdentity?,
) {
    /** Ours, those in Trash too: what they left may still be taken back. */
    private val everOurs by lazy(ours)
    val hasExclusions: Boolean get() = acting || affected.isNotEmpty()

    private fun at(): Long = now ?: System.currentTimeMillis()

    private fun info(channel: ChatChannel?): RawChannelInfo? {
        if (channel == null) return null
        val raw = snapshot
        if (raw != null) {
            val info = rawChannelInfo(raw, channel.id) ?: return null
            if (channel.invalidMembership || info.malformed) return null
            if (channel.kind != info.kind || channel.spaceId != info.spaceId || channel.parentMessageId != info.parentMessageId) return null
            return info
        }
        val c = modelChannels[channel.id] ?: return null
        if (c.invalidMembership || channel.invalidMembership) return null
        if (c.kind != channel.kind || c.spaceId != channel.spaceId || c.parentMessageId != channel.parentMessageId) return null
        return RawChannelInfo(c.id, c.kind, c.spaceId, c.name, c.parentMessageId, c.invalidMembership)
    }

    private fun mayBeAffected(info: RawChannelInfo): Boolean {
        if (acting) return true
        if (info.id in affected) return true
        if (info.kind != "thread") return false
        val raw = snapshot ?: return true
        val chain = rawThreadChain(raw, info.id, ancestors) ?: return true
        return chain.any { it.id in affected }
    }

    fun visible(channel: ChatChannel?): Boolean {
        if (channel == null) return false
        val info = info(channel) ?: return false
        if (!hasExclusions) return true
        if (!mayBeAffected(info)) return true
        val id = identity ?: return false
        return id.query(JSONObject().put("deviceList", true), at())
            .optJSONObject("deviceList")?.optBoolean(info.id, false) == true
    }

    fun maySpeak(channel: ChatChannel?, member: String?): Boolean {
        if (channel == null || member.isNullOrEmpty()) return false
        val info = info(channel) ?: return false
        if (member !in ownIds) return false
        if (!hasExclusions) return true
        if (!mayBeAffected(info)) return true
        val id = identity ?: return false
        return member in id.speakers(info.id, at())
    }

    /** Whose a private chat in a DM is on our side (D-098) decides who may take back what was recorded in it, or in
     * a thread of it: core is asked there whatever else is set. A chain that can't be read counts as private. */
    private fun kept(info: RawChannelInfo): Boolean {
        val raw = snapshot ?: return false // Model.parse keeps one wherever a DM has such a chat or a thread
        val rows = raw.optJSONObject("rows")
        if (rawString(rowFields(rows?.optJSONObject("space"), info.spaceId), "kind") != "dm") return false
        val root = rawThreadChain(raw, info.id, ancestors)?.last() ?: return true
        return rowFields(rows?.optJSONObject("channel"), root.id)?.ids("member_ids").orEmpty().any { it in everOurs }
    }

    /** What these members recorded here may be taken back: core's rule for records, not who may speak now. */
    fun mayTakeBack(channel: ChatChannel?, members: Collection<String>): Boolean {
        val info = info(channel) ?: return false
        if (members.isEmpty() || !members.all { it in everOurs }) return false
        if ((!hasExclusions || !mayBeAffected(info)) && !kept(info)) return true
        return (identity ?: records())?.recorded(info.id, members, at()) == true
    }

    fun readers(channel: ChatChannel, candidates: List<String>): List<String> {
        val answer = identity?.composer(info(channel)?.id ?: return emptyList(), at()) ?: return emptyList()
        val access = answer.optJSONObject("chatAccess") ?: return emptyList()
        if (!access.optBoolean("visible")) return emptyList()
        val kept = access.ids("kept")
        val excluded = answer.ids("deviceExcluded")
        return candidates.filter { it in ownIds && (kept.isEmpty() || it in kept) && it !in excluded }
    }

    /** Resolve the picker once for both compose and react. */
    suspend fun speakers(channel: ChatChannel, candidates: List<Member>,
        onPartial: (List<Member>) -> Unit = {}): List<Member> {
        if (!hasExclusions) return candidates
        val raw = info(channel) ?: return emptyList()
        if (!mayBeAffected(raw)) return candidates.filter { it.id in ownIds }
        val allowed = withContext(Dispatchers.Default) {
            val id = identity ?: return@withContext emptyList<Member>()
            val now = at()
            val answer = id.composer(raw.id, now)
            if (answer.optJSONObject("chatAccess")?.optBoolean("visible") != true) return@withContext emptyList()
            val speakers = id.speakers(raw.id, now)
            candidates.filter { it.id in ownIds && it.id in speakers }
        }
        if (allowed.isNotEmpty()) onPartial(allowed)
        return allowed
    }

    /** Visibility and every listed actor's right to speak, through this one guard. */
    fun canSpeak(channel: ChatChannel?, member: String?): Boolean = visible(channel) && maySpeak(channel, member)

    fun canSpeak(channel: ChatChannel?, members: Collection<String>): Boolean =
        channel != null && members.isNotEmpty() && members.none { it.isBlank() } &&
            visible(channel) && members.all { it in ownIds && maySpeak(channel, it) }
}

internal fun deviceChatGuard(
    model: Model,
    accountId: String,
    viewingAs: String? = null,
    now: Long? = null,
    ancestors: Map<String, ChatMessage> = emptyMap(),
    resolver: IdentityResolveFn = defaultIdentityResolver,
    strict: Boolean = false,
): DeviceChatGuard {
    val affected = model.accountPrefs.chatExclusions.entries
        .filter { !it.value.isNullOrEmpty() }.mapTo(LinkedHashSet()) { it.key }
    val snapshot = model.identityProjection
    val core = { deviceIdentity(model, accountId, viewingAs, ancestors, resolver, strict && !model.accountPrefs.hidePrivate) }
    val identity = if ((model.acting || affected.isNotEmpty()) && snapshot != null) core() else null
    val channels = if (snapshot != null) emptyMap() else model.channels.associateBy { it.id }
    return DeviceChatGuard(model.acting, affected, snapshot, identity, channels,
        ownMemberIds(snapshot, model, accountId), now, ancestors,
        { ownMemberIds(model.authorshipProjection ?: snapshot, model, accountId, deleted = true) }, core)
}

internal fun JSONObject.inseparableClasses() = optJSONObject("counted")?.optJSONObject("inseparable")

internal fun JSONObject.ids(key: String): Set<String> {
    val a = optJSONArray(key) ?: return emptySet()
    return (0 until a.length()).mapNotNull { a.opt(it) as? String }.toSet()
}

internal fun Model.countedAnswer() = if (acting) identity()?.counted(System.currentTimeMillis()) else null

private fun JSONArray?.objects() = (0 until (this?.length() ?: 0)).mapNotNull { this?.optJSONObject(it) }

internal fun Model.countedFronting(): Set<String> = if (acting) {
    countedAnswer()?.optJSONObject("counted")?.optJSONArray("fronting").objects()
        .mapTo(linkedSetOf()) { it.getString("member") }
} else current.filter { it.subjectType == "member" && it.level in FrontingLayers.defaults }
    .mapTo(linkedSetOf()) { it.subjectId }

internal fun Model.accessViewers() = pool(viewerAccountId.orEmpty(), "access").map { it.getString("member") }

internal fun Model.shownEntries(front: String, recorded: List<Entry>): List<Entry> {
    val answer = countedAnswer() ?: return recorded
    val hidden = answer.optJSONObject("hiddenFronts")?.ids(front).orEmpty()
    val result = recorded.filterNot { it.subjectType == "member" && it.subjectId in hidden }.toMutableList()
    if (front == viewerAccountId) for (item in answer.optJSONArray("shown").objects()) {
        val member = item.optString("member")
        val reasons = item.optJSONArray("why").objects()
        if (member in hidden || reasons.none { it.has("edge") } ||
            recorded.any { it.subjectType == "member" && it.subjectId == member }) continue
        val layer = reasons.firstNotNullOfOrNull { it.optJSONObject("here")?.optJSONArray("layers")?.optString(0) }
        result.add(Entry("member", member, layer ?: "front", false))
    }
    return result
}

private fun Model.edgeLabel(edge: JSONObject): String {
    val name = identityProjection?.optJSONObject("rows")?.optJSONObject("relationship_type")
        ?.optJSONObject(edge.optString("reltype"))?.optJSONObject("fields")?.optString("name") ?: "Relationship"
    return "$name: ${member(edge.optString("from"))?.shownName ?: "Someone"}"
}

internal fun Model.listedBeside(id: String) = countedAnswer()?.optJSONArray("listed").objects()
    .filter { it.optString("to") == id }.map { edgeLabel(it) }

internal fun Model.messageReasons(listed: Set<String>, reader: String?): List<String> {
    if (!acting) return emptyList()
    val allowed = audience(listed)
    val readers = accessViewers() + listOfNotNull(reader)
    return countedAnswer()?.optJSONObject("counted")?.optJSONObject("edges")?.optJSONArray("see_messages").objects()
        .filter { it.optString("from") in readers && it.optString("from") !in listed &&
            it.optString("from") in allowed && it.optString("to") in allowed }
        .map { "${edgeLabel(it)} can read through ${member(it.optString("to"))?.shownName ?: "Someone"}." }
}

internal fun Model.identity() = viewerAccountId?.let { deviceIdentity(this, it) }

internal fun Model.audience(listed: Set<String>) = identity()?.query(JSONObject()
    .put("listed", JSONArray(listed.filter { it in knownMemberIds })))?.optJSONObject("audience")?.ids("only").orEmpty()

internal fun Model.pool(front: String, purpose: String): List<JSONObject> {
    val entries = identity()?.counted(System.currentTimeMillis())?.optJSONObject("counted")
        ?.optJSONObject("present")?.optJSONObject(front)?.optJSONArray(purpose) ?: return emptyList()
    return (0 until entries.length()).mapNotNull(entries::optJSONObject)
}
