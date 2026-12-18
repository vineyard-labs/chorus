package garden.vayne.chorus.data

import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.atomic.AtomicLong
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.ensureActive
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

/** The compact projection core's device config and the chat input need; never other tables. */
internal fun identitySnapshot(p: JSONObject, accountId: String): JSONObject {
    val rows = JSONObject()
    val source = p.optJSONObject("rows")
    // Full rows for the tables core's device_config and lineage read.
    val tables = listOf(
        "system", "member", "member_group", "pref",
        "relationship_type", "relation" + "ship",
    )
    for (table in tables) source?.optJSONObject(table)?.let { rows.put(table, JSONObject(it.toString())) }
    // Guard-only tables: keep the fields the raw channel/member checks and thread chain read, never
    // message bodies or unrelated channel metadata.
    fun pruned(table: String, keep: Set<String>, ids: Set<String>? = null) {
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
                    kept.put(key, if (value is JSONArray) JSONArray(value.toString()) else value)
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
        ?.let { sets.put("group_membership", JSONObject(it.toString())) }
    val copied = JSONObject().put("rows", rows).put("sets", sets)
    val remaps = Lineage.remapRows(p, JSONObject().put("rows", JSONObject())).getJSONObject("rows")
    for (key in remaps.keys()) rows.put(key, JSONObject(remaps.getJSONObject(key).toString()))
    val snapshot = JSONObject().put("rows", copied.getJSONObject("rows")).put("sets", copied.getJSONObject("sets"))
    val fronts = JSONObject()
    p.optJSONObject("fronts")?.optJSONObject(accountId)?.let { fronts.put(accountId, JSONObject(it.toString())) }
    snapshot.put("fronts", fronts)
    val named = JSONObject()
    p.optJSONObject("front_systems")?.optJSONObject(accountId)?.let { named.put(accountId, JSONObject(it.toString())) }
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
    private data class Cached(val value: JSONObject, val expiresAt: Long)
    private val cache = ConcurrentHashMap<String, Cached>()

    /** Ask the §5.7 device view for one channel and optionally one member's composer. */
    fun resolution(channel: String, member: String? = null, now: Long): JSONObject =
        ask(now, "$channel\u0000${member.orEmpty()}", channel, member)

    /** The full counted answer (for inseparable notes), cached too. */
    fun counted(now: Long): JSONObject = ask(now, "\u0000counted", null, null)

    /** Earliest cached nextExpiryMs still ahead of [now], for rendered-state invalidation. */
    fun nextExpiry(now: Long): Long? = cache.values.asSequence()
        .map { it.expiresAt }
        .filter { it != Long.MAX_VALUE && it > now }
        .minOrNull()

    private fun ask(now: Long, key: String, channel: String?, member: String?): JSONObject {
        val hit = cache[key]
        if (hit != null && now < hit.expiresAt) return hit.value
        val moment = JSONObject()
            .put("at", now)
            .put("presence", presence)
            .put("reader", reader ?: JSONObject.NULL)
            .put("chats", chats)
        if (channel != null) {
            val query = JSONObject().put("deviceView", true).put("channel", channel)
            if (member != null) query.put("member", member)
            moment.put("query", query)
        }
        val raw = try { resolver(cfgJson, moment.toString()) } catch (_: Exception) { return JSONObject() }
        val value = try { JSONObject(raw) } catch (_: Exception) { return JSONObject() }
        val expiry = value.opt("nextExpiryMs")
        val expiresAt = if (expiry is Number) expiry.toLong() else Long.MAX_VALUE
        cache[key] = Cached(value, expiresAt)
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
): DeviceIdentity? {
    val snapshot = model.identityProjection ?: return null
    val ancestorKey = if (ancestors.isEmpty()) "" else ancestors.entries.sortedBy { it.key }
        .joinToString("\u0001") { "${it.key}:${it.value.channelId.orEmpty()}" }
    val resolverKey = if (resolver === defaultIdentityResolver) "" else "\u0000r${System.identityHashCode(resolver)}"
    val epoch = DeviceChatRefresh.epoch()
    val key = "$accountId\u0000${reader.orEmpty()}\u0000$ancestorKey$resolverKey\u0000e$epoch"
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
    val projection = JSONObject().put("rows", coreRows).put("sets", snapshot.getJSONObject("sets"))
    val created = DeviceIdentity(
        cfgJson = JSONObject().put("projection", projection).put("account", accountId).toString(),
        presence = devicePresence(snapshot, accountId),
        reader = reader,
        chats = deviceChats(snapshot, ancestors),
        resolver = resolver,
        publish = { at ->
            synchronized(model.identityCache) {
                if (model.identityEpoch == epoch)
                    model.identityDeadline.update { current -> minOf(current ?: Long.MAX_VALUE, at) }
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

/** One raw member row is ours (and not deleted): the same ownership rule `device_config` uses. */
private fun ownMemberIds(snapshot: JSONObject?, model: Model, accountId: String): Set<String> {
    val out = HashSet<String>()
    if (snapshot != null) {
        val rows = snapshot.optJSONObject("rows")?.optJSONObject("member")
        if (rows != null) {
            for (id in rows.keys()) {
                val row = rows.optJSONObject(id) ?: continue
                if (!row.optBoolean("exists")) continue
                val f = row.optJSONObject("fields") ?: continue
                if (rawPresent(f, "deleted_at")) continue
                val owner = rawString(f, "account_id")
                val by = rawString(f, "created_by_account_id")
                if ((owner == null || owner == accountId) && (by == null || by == accountId)) out.add(id)
            }
        }
    } else {
        for (m in model.members) if (ownMember(m.createdByAccountId, accountId)) out.add(m.id)
    }
    return out
}

/** The one client adapter for §5.7 list/composer visibility. Without any active exclusion it never
 * asks core, preserving today's behavior; otherwise core's `identityResolve` `deviceView` answers.
 * Malformed membership, unknown channels and non-own/unknown members fail closed on every path,
 * including unaffected channels and the no-exclusion fast path. */
internal class DeviceChatGuard(
    private val affected: Set<String>,
    private val snapshot: JSONObject?,
    private val identity: DeviceIdentity?,
    private val modelChannels: Map<String, ChatChannel>,
    private val ownIds: Set<String>,
    private val now: Long?,
    private val ancestors: Map<String, ChatMessage>,
) {
    val hasExclusions: Boolean get() = affected.isNotEmpty()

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
        val access = id.resolution(info.id, null, at()).optJSONObject("chatAccess")
        return access?.optBoolean("visible", false) == true
    }

    fun maySpeak(channel: ChatChannel?, member: String?): Boolean {
        if (channel == null || member.isNullOrEmpty()) return false
        val info = info(channel) ?: return false
        if (member !in ownIds) return false
        if (!hasExclusions) return true
        if (!mayBeAffected(info)) return true
        val id = identity ?: return false
        return id.resolution(info.id, member, at()).optBoolean("maySpeak", false)
    }

    /** Resolve the picker once for both compose and react. Stop between native calls on a model change. */
    suspend fun speakers(channel: ChatChannel, candidates: List<Member>,
        onPartial: (List<Member>) -> Unit = {}): List<Member> {
        if (!hasExclusions) return candidates
        val allowed = ArrayList<Member>()
        for (batch in candidates.chunked(16)) {
            val next = withContext(Dispatchers.Default) {
                if (!visible(channel)) return@withContext null
                batch.filter {
                    ensureActive()
                    maySpeak(channel, it.id)
                }
            } ?: return emptyList()
            allowed.addAll(next)
            if (next.isNotEmpty()) onPartial(allowed.toList())
        }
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
): DeviceChatGuard {
    val affected = model.accountPrefs.chatExclusions.entries
        .filter { !it.value.isNullOrEmpty() }.mapTo(LinkedHashSet()) { it.key }
    val snapshot = model.identityProjection
    val identity = if (affected.isNotEmpty() && snapshot != null) {
        deviceIdentity(model, accountId, viewingAs, ancestors, resolver)
    } else null
    val channels = if (snapshot != null) emptyMap() else model.channels.associateBy { it.id }
    return DeviceChatGuard(affected, snapshot, identity, channels,
        ownMemberIds(snapshot, model, accountId), now, ancestors)
}
