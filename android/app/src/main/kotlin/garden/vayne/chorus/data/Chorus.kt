package garden.vayne.chorus.data

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.Handler
import android.os.Looper
import android.os.SystemClock
import android.provider.Settings
import android.util.Log
import java.security.SecureRandom
import java.io.File
import java.util.TimeZone
import java.util.concurrent.Executors
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.Deferred
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.asCoroutineDispatcher
import kotlinx.coroutines.async
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.Job
import kotlinx.coroutines.flow.collectLatest
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.combine
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import kotlinx.coroutines.withTimeout
import kotlinx.coroutines.yield
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.json.JSONArray
import org.json.JSONObject
import uniffi.chorus_ffi.CoreReplica
import uniffi.chorus_ffi.newId

/** [SignedOut]: the server refused this device (signed out from another one, or its key no longer
 * matches; D-148, D-153). The app shows onboarding; what it still holds is hidden, kept until the
 * server's `wipe_at` and then erased (D-152), or picked back up by a device link of its account. */
enum class Status { Loading, NoDevice, Offline, Connecting, Live, SignedOut, StorageError }

data class RecheckProgress(val checked: Int, val total: Int)

/** A permanently refused local op; core keeps the payload until the owner dismisses it. */
data class SyncIssue(val id: String, val kind: String, val at: Long, val code: String,
    val message: String, val text: String, val scope: String = "", val entityId: String? = null,
    val memberId: String? = null, val payload: JSONObject = JSONObject(), val held: String? = null)

data class MessageRevision(val rev: Int, val at: Long, val original: Boolean, val text: String,
    val contentWarning: String?)

/**
 * The app's one sync client (CLIENTS.md §2.3): owns the core replica, the sync socket and the
 * on-disk store. Durable protocol logic is in chorus-core; ephemeral typing is decoded here —
 * the Android twin of web/src/lib/sync/client.ts.
 *
 * Threading: the replica is internally locked; persistence and model rebuilds run on one
 * background thread, in order. The socket's lifecycle (status, socket, backoff, renewal) is one
 * [SyncLink.State], changed only through [transition] under [linkLock], from either thread.
 */
class Chorus private constructor(private val ctx: Context) {
    // replaced by a fresh one after an erase (D-152); store thread
    @Volatile private var store = Store(ctx)
    val editorDrafts = EditorDraftStore({ store.editorDraft(it) }, { k, v -> store.put(k, v) }, { store.remove(it) })
    val editorOwner: String get() = device?.let { "${it.base}|${it.accountId}" }.orEmpty()
    private val worker = Executors.newSingleThreadExecutor { Thread(it, "chorus-store") }
    private val dispatcher = worker.asCoroutineDispatcher()
    private val scope = CoroutineScope(SupervisorJob() + dispatcher)
    private val main = Handler(Looper.getMainLooper())
    private val random = SecureRandom()

    private val _status = MutableStateFlow(Status.Loading)
    val status: StateFlow<Status> = _status
    private val capabilityAck = CapabilityAck()
    private val scheduleGate = ScheduleGate()
    private val schedule = Schedule({ store.get(it) }, { key, value -> store.put(key, value) }, { store.remove(it) })
    private var scheduleTimer: Job? = null
    private val _capabilities = MutableStateFlow(CapabilityAck.Snapshot())
    /** Reactive capability snapshot (D-536): exact server ack, writable state, stated caps. */
    val capabilities: StateFlow<CapabilityAck.Snapshot> = _capabilities
    private val _enabledCaps = MutableStateFlow<List<String>>(emptyList())
    /** Exact server-acknowledged names for the active server/account (support-only; `needsForOps`). */
    val enabledCaps: StateFlow<List<String>> = _enabledCaps
    // the connection banner (F2.5, F10.3): sockets lost or refused since the last welcome, and
    // whether Android has a network at all
    private val _connectFailures = MutableStateFlow(0)
    val connectFailures: StateFlow<Int> = _connectFailures
    private val _network = MutableStateFlow(true)
    val network: StateFlow<Boolean> = _network
    private val _model = MutableStateFlow(Model.Empty)
    val model: StateFlow<Model> = _model
    private val _frontHistoryRevision = MutableStateFlow(0L)
    val frontHistoryRevision: StateFlow<Long> = _frontHistoryRevision
    private val _typing = MutableStateFlow<Map<String, List<TypingEntry>>>(emptyMap())
    val typing: StateFlow<Map<String, List<TypingEntry>>> = _typing
    /** Other accounts' reads of our messages (D-131): memory only, like typing. */
    private val _receipts = MutableStateFlow<Map<String, List<ReadMark>>>(emptyMap())
    val receipts: StateFlow<Map<String, List<ReadMark>>> = _receipts
    private var typingExpiry: Job? = null
    private var typingOffset = 0L
    private val typingThrottle = TypingThrottle()
    private var typingNames = TypingNames()
    private var frontHistories = NamedHistoryCache() // store thread only
    private val _keepEverything = MutableStateFlow(true)
    val keepEverything: StateFlow<Boolean> = _keepEverything
    private val _fileProgress = MutableStateFlow<OfflineFiles.Progress?>(null)
    val fileProgress: StateFlow<OfflineFiles.Progress?> = _fileProgress
    private val _syncIssues = MutableStateFlow<List<SyncIssue>>(emptyList())
    val syncIssues: StateFlow<List<SyncIssue>> = _syncIssues
    private val _fixedIssues = MutableStateFlow<List<SyncIssues.Fixed>>(emptyList())
    val fixedIssues: StateFlow<List<SyncIssues.Fixed>> = _fixedIssues
    // when this device last caught up with every scope (F9.6 "Last synced 2 min ago")
    private val _lastSynced = MutableStateFlow<Long?>(null)
    val lastSynced: StateFlow<Long?> = _lastSynced
    private val _heldMessages = MutableStateFlow<Map<String, HeldMessage>>(emptyMap())
    val heldMessages: StateFlow<Map<String, HeldMessage>> = _heldMessages
    private var heldTimer: Job? = null // store thread only
    private val _recheckProgress = MutableStateFlow<RecheckProgress?>(null)
    val recheckProgress: StateFlow<RecheckProgress?> = _recheckProgress
    private val fillMutex = Mutex()
    private var fillStarted = false // once per process session
    private var recheckWatch: ((String) -> Unit)? = null // store thread only
    private var recheckDone: CompletableDeferred<Unit>? = null // store thread only

    @Volatile var device: DeviceRecord? = null
        private set
    // while signed out: when, and when what is kept here is erased (D-152)
    private val _signedOut = MutableStateFlow<SignedOutRecord?>(null)
    val signedOutRecord: StateFlow<SignedOutRecord?> = _signedOut
    @Volatile private var replica: CoreReplica? = null
    @Volatile private var ws: WebSocket? = null // written under linkLock
    private val linkLock = Any()
    private var link = SyncLink.State() // guarded by linkLock
    private var wsNumber = 0L // guarded by linkLock: which of link's sockets [ws] is
    // before init: the store thread may start transitions while the constructor runs
    private val retry = Runnable { transition(SyncLink.Event.RetryDue) }
    private val rebuildPending = AtomicBoolean(false)
    /** Core is settled and only held messages are left (D-467): what a background lease waits for. */
    private val syncReady = MutableStateFlow(false)
    @Volatile private var foreground = false // written on the main thread only
    private var workLeases = 0 // main thread only

    val accountScope: String get() = "account:${device?.accountId.orEmpty()}"

    /** Exact server support acknowledgement (D-536): for `needsForOps`; independent of read_only
     * and signed-out state. Never itself a writer enablement. */
    fun acknowledges(cap: String): Boolean {
        val dev = device ?: return false
        return capabilityAck.acknowledges(cap, dev.base, dev.accountId)
    }

    /** Editor-facing writer gate (D-536): acknowledged name, writable current welcome, stated by this
     * build, active server/account and not signed out. False for ident4 until the writer-complete build. */
    fun mayWriteCapability(cap: String): Boolean {
        if (capabilitySignedOut()) return false
        val dev = device ?: return false
        return capabilityAck.mayWrite(cap, dev.base, dev.accountId)
    }

    private fun capabilitySignedOut(): Boolean = signedOut || _status.value == Status.SignedOut || _signedOut.value != null

    /** Live and caught up with every scope. */
    val upToDate: StateFlow<Boolean> get() = syncReady

    /** Signed out from another device (D-153): onboarding shows, nothing syncs, the copy is hidden. */
    val signedOut: Boolean get() = _status.value == Status.SignedOut

    /** The account of the copy a signed-out phone still holds (D-153), or null. */
    val keptAccount: String? get() = if (signedOut) device?.accountId else null

    init {
        scope.launch {
            _model.collectLatest { model -> if (model.acting) DeviceChatRefresh.watch(model) }
        }
        scope.launch {
            DeviceChatRefresh.refreshRendered({ _model.value }) { rebuild() }
        }
        scope.launch {
            try { start() } catch (e: Exception) { storageFailed(e) }
        }
        scope.launch {
            syncReady.collect { ready ->
                if (!ready) return@collect
                val now = System.currentTimeMillis()
                _lastSynced.value = now
                runCatching { store.put(LAST_SYNCED, now.toString()) }
            }
        }
        val cm = ctx.getSystemService(ConnectivityManager::class.java)
        _network.value = cm?.activeNetwork != null
        cm?.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) { _network.value = true; main.post { reconnectNow() } }
            override fun onLost(network: Network) { _network.value = false }
        })
    }

    private fun start() {
        clearCapabilities() // a fresh start has no welcome for this session yet
        // an erase cut short goes on first; a kept copy whose time is up goes now (D-152)
        if (Erase.pending(ctx)) erase(Erase.Reason.Resumed)
        val kept = store.get(SIGNED_OUT)?.let(SignedOutRecord::fromJson)
        if (kept != null && kept.due(System.currentTimeMillis())) erase(Erase.Reason.WipeAtPassed)
        frontHistories = NamedHistoryCache()
        clearTyping()
        typingNames = TypingNames()
        heldTimer?.cancel()
        heldTimer = null
        _heldMessages.value = emptyMap()
        _keepEverything.value = store.get("setting:keep_everything") != "false"
        lostRemoved = LostChats.removed(store.get(LostChats.REMOVED))
        _lastSynced.value = store.get(LAST_SYNCED)?.toLongOrNull()
        _fixedIssues.value = SyncIssues.parseFixed(store.get(SyncIssues.KEY))
        val dev = store.get("device")?.let { runCatching { DeviceRecord.fromJson(it) }.getOrNull() }
        device = dev
        publishCapabilities()
        typingNames = TypingNames(dev?.accountId.orEmpty())
        Pins.trust(dev?.pin)
        if (dev == null) {
            transition(SyncLink.Event.Loaded(device = false, signedOut = false))
            return
        }
        // the record-aware contract (D-488 phase 2C): rows and metadata are the core's text, read as stored
        replica = CoreReplica.restoreRecords(dev.deviceId, dev.node, store.get("meta").orEmpty(), store.opsJson(), store.get("hlc").orEmpty())
        refreshIssues(replica!!)
        refreshHeld(replica!!)
        val record = store.get(SIGNED_OUT)?.let(SignedOutRecord::fromJson)
        _signedOut.value = record
        // the deadline survives a reboot or a cleared job queue: book it again
        record?.delay(System.currentTimeMillis())?.let { WipeWork.schedule(ctx, it, androidx.work.ExistingWorkPolicy.KEEP) }
        transition(SyncLink.Event.Loaded(device = true, signedOut = record != null))
        rebuild()
    }

    /** After enrolment. */
    fun adopt(dev: DeviceRecord) {
        scope.launch {
            try {
                store.put("device", dev.toJson())
                // linked to the kept copy's account again (D-153): it carries on, and what was
                // written here and never sent goes out under the new device
                store.remove(SIGNED_OUT)
                WipeWork.cancel(ctx)
                start()
                // app start registered nothing while signed out: do it now, not at the next launch
                Push.ensure(ctx)
            } catch (e: Exception) { storageFailed(e) }
        }
    }

    fun newId(): String = newId(System.currentTimeMillis().toULong(), bytes())

    /** Same serial worker as create: cancellation of withContext may lose its return AFTER
     * SQLite committed. Inspect durable ops, including tombstoned posts, never just live Model. */
    suspend fun journalPostCommitted(accountId: String, postId: String): Boolean =
        withContext(dispatcher) { store.hasCreatedPost(accountId, postId) }

    private fun bytes(): ByteArray = ByteArray(10).also { random.nextBytes(it) }

    private fun deviceNow(): String = JSONObject()
        .put("now", System.currentTimeMillis())
        .put("tz_offset_min", TimeZone.getDefault().getOffset(System.currentTimeMillis()) / 60_000)
        .put("mono", SystemClock.elapsedRealtime())
        .put("boot_id", bootId())
        .toString()

    private fun bootId(): String =
        runCatching { Settings.Global.getInt(ctx.contentResolver, Settings.Global.BOOT_COUNT).toString() }.getOrDefault("")

    /**
     * Create a local op; it is shown at once and synced when connected. Returns the op id.
     * Throws [uniffi.chorus_ffi.CoreException] when the core rejects it.
     */
    /**
     * Save our account's exclusion list for [channelId]; an empty list writes the null reset. The
     * writer permission and captured account are rechecked on the store dispatcher inside the same
     * synchronous turn as the enqueue, so a stale UI check or account switch cannot write.
     */
    suspend fun saveChatExclusions(channelId: String, selected: Collection<String>, expectedEditorOwner: String? = null): String {
        val owner = editorOwner
        return withContext(dispatcher) {
            check(expectedEditorOwner == null || editorOwner == expectedEditorOwner) { "The account changed. Reopen the exclusions in its account." }
            check(ChatExclusions.canSaveNow(mayWriteCapability("ident4"), owner, editorOwner)) { "Chat exclusions are not available." }
            check(channelId.isNotBlank()) { "This chat is no longer available." }
            createOnDispatcher("pref.set", null, ChatExclusions.exclusionPayload(channelId, selected), accountScope,
                null, null, owner)
        }
    }

    suspend fun create(kind: String, entityId: String?, payload: JSONObject, scope: String = accountScope, userTime: Long? = null,
        memberId: String? = null, expectedEditorOwner: String? = null): String =
        withContext(dispatcher) {
            createOnDispatcher(kind, entityId, payload, scope, userTime, memberId, expectedEditorOwner)
        }

    /** The body of [create], already on the store thread: one synchronous turn, no suspension gap. */
    private fun createOnDispatcher(kind: String, entityId: String?, payload: JSONObject, scope: String, userTime: Long?,
        memberId: String?, expectedEditorOwner: String?): String {
        check(expectedEditorOwner == null || editorOwner == expectedEditorOwner) { "The account changed. Reopen this draft in its account." }
        check(_status.value != Status.StorageError) { "The local replica could not be saved." }
        val r = replica ?: error("not set up")
        // a delete names who is here, for Trash's "Deleted by" (F9.5)
        val acting = memberId ?: Trash.actingMember(kind, _model.value)
        val n = JSONObject().put("kind", kind).put("scope", scope).put("entity_id", entityId ?: JSONObject.NULL)
            .put("payload", payload).put("member_id", acting ?: JSONObject.NULL).put("user_time", userTime ?: JSONObject.NULL)
        val out = JSONObject(r.createRecords(n.toString(), deviceNow(), bytes()))
        try {
            store.save(r.takeRecordChanges())
        } catch (e: Exception) {
            storageFailed(e)
            throw e
        }
        rebuild()
        refreshHeld(r)
        sendAll(out.getJSONArray("frames"))
        syncReady.value = false
        SyncWork.enqueue(ctx)
        if (kind == "post.create" && (payload.optJSONArray("attachments")?.length() ?: 0) > 0) UploadWork.enqueue(ctx)
        return out.getJSONObject("op").getString("id")
    }

    /**
     * Validate [validateAndBuild] against the live store-thread model and commit all produced ops in
     * one synchronous store-dispatcher turn with no suspension gap in between. The turn
     * ([ChatManage.SendTurn]) also answers a thread's live ancestry. [unit]: the ops are one change
     * (SYNC §6.5), saved and sent together and refused together.
     */
    internal suspend fun <T> sendValidated(
        expectedEditorOwner: String? = null,
        unit: Boolean = false,
        validateAndBuild: ChatManage.SendTurn.(Model, String) -> Pair<List<ChatManage.QueuedOp>, T>,
    ): T {
        var turn: ChatManage.SendTurn? = null
        return ChatManage.runValidatedSend(
            dispatcher = dispatcher,
            readLatest = {
                check(expectedEditorOwner == null || editorOwner == expectedEditorOwner) { "The account changed. Reopen this draft in its account." }
                check(_status.value != Status.StorageError) { "The local replica could not be saved." }
                val r = replica ?: error("not set up")
                val account = device?.accountId.orEmpty()
                val read = readForSend(signedOut, rebuildPending.get(), _model.value, projectionCache, { r.projection() }, account,
                    System.currentTimeMillis())
                turn = read
                read.sendModel to account
            },
            validateAndBuild = { latest, account -> checkNotNull(turn).validateAndBuild(latest, account) },
            commit = commit@{ ops ->
                if (unit && ops.size > 1) return@commit commitBatch(ops.map { it.json(newId()) }, unit = true)
                val r = replica ?: error("not set up")
                val now = deviceNow()
                val frames = mutableListOf<JSONArray>()
                for (spec in ops) {
                    val acting = Trash.actingMember(spec.kind, _model.value)
                    val n = JSONObject().put("kind", spec.kind).put("scope", spec.scope)
                        .put("entity_id", spec.entityId ?: JSONObject.NULL)
                        .put("payload", spec.payload).put("member_id", acting ?: JSONObject.NULL)
                        .put("user_time", JSONObject.NULL)
                    val out = JSONObject(r.createRecords(n.toString(), now, bytes()))
                    frames += out.getJSONArray("frames")
                }
                try {
                    store.save(r.takeRecordChanges())
                } catch (e: Exception) {
                    storageFailed(e)
                    throw e
                }
                rebuild()
                refreshHeld(r)
                for (f in frames) sendAll(f)
                syncReady.value = false
                SyncWork.enqueue(ctx)
            },
        )
    }

    /** [change] to who reacted to a post, on the latest model. [together]: one tap, so one unit;
     * several members at once stay one op each (D-142). Throws [ReactionRefused]. */
    internal suspend fun reactToPost(owner: String, postId: String, emoji: String, change: ManyMembers.Change, together: Boolean) =
        sendValidated(expectedEditorOwner = owner, unit = together) { latest, account ->
            (PostReactions.opsNow(latest, account, postId, emoji, change) ?: throw ReactionRefused()) to Unit
        }

    internal suspend fun remapContext(includeHistory: Boolean = false) = withContext(dispatcher) {
        val account = checkNotNull(device).accountId
        val r = checkNotNull(replica)
        val lineage = JSONObject(r.remaps(account))
        if (!includeHistory) return@withContext RemapContext(account, lineage,
            goneNames = projectionCache?.let { goneNames(it, account) }.orEmpty())
        val histories = if (_model.value.namedFronts == null) emptyMap() else {
            val own = JSONObject(r.frontSystemHistory(account))
            own.getJSONObject("histories").keys().asSequence().associateWith { front ->
                NamedHistory.parse(front, own, JSONObject()).saved
            }
        }
        RemapContext(account, lineage, histories, remapExtras(checkNotNull(projectionCache), account))
    }

    /** The record-aware batch validates before mutation. Save once, before sending any frame. */
    internal suspend fun saveRemap(owner: String, snapshot: Model, plan: (nextId: () -> String) -> List<RemapOp>) =
        saveEditorBatch(owner, snapshot, RemapDraft.CHANGED, plan = plan)

    /** An answer to a held change, checked as a remap is. [unit]: the server takes all of it or none (D-547). */
    internal suspend fun saveHeld(owner: String, snapshot: Model, unit: Boolean, plan: (nextId: () -> String) -> List<RemapOp>) =
        saveEditorBatch(owner, snapshot, RemapDraft.CHANGED, unit, plan)

    /** Plan Save and Apply in the same store turn as the batch, including a queued rebuild. */
    internal suspend fun saveRelationshipType(owner: String, draft: TypeDraft, delete: Boolean,
        reviewed: TypeImpact?, advanced: Boolean): TypePlan = withContext(dispatcher) {
        check(!signedOut && owner == editorOwner && _status.value != Status.StorageError)
        val account = checkNotNull(device).accountId
        val pending = rebuildPending.get()
        val p = projectionCache.takeUnless { pending } ?: JSONObject(checkNotNull(replica).projection())
        val model = (if (pending) Model.parse(p, account) else _model.value).forExclusionEditor(p, account)
        val current = model.typeFields(draft.id)
        if (delete) {
            check(current.has("name") && draft.canDelete(LocalRelationships.usesOfType(model.relationships, draft.id)))
            commitEditorBatch(listOf(RemapOp(newId(), "reltype.delete", draft.id)))
            return@withContext TypePlan.Write(emptyList())
        }
        val plan = draft.plan(current, mayWriteCapability("ident4"), reviewed, advanced) { model.previewType(account, it) }
        if (plan is TypePlan.Write && plan.patches.isNotEmpty()) {
            if (plan.needsIdent4 && !mayWriteCapability("ident4")) return@withContext TypePlan.Refused
            commitEditorBatch(plan.patches.map { RemapOp(newId(), "reltype.set", draft.id, it) })
        }
        plan
    }

    private suspend fun saveEditorBatch(owner: String, snapshot: Model, changed: String, unit: Boolean = false,
        plan: (nextId: () -> String) -> List<RemapOp>) =
        withContext(dispatcher) {
            check(!signedOut && owner == editorOwner && _status.value != Status.StorageError) { changed }
            check(!rebuildPending.get() && snapshot === _model.value) { changed }
            commitEditorBatch(plan(::newId), unit)
        }

    /** All the held-changes screens show, from core (IDENTITY §8; slice I2b); null before the replica is open. */
    suspend fun heldView(): JSONObject? = withContext(dispatcher) { replica?.let { JSONObject(it.heldView()) } }

    /** Whether the held item may be deleted for good, as this device can tell; ask at the press, the server decides. */
    suspend fun canEraseHeld(itemId: String): Boolean = withContext(dispatcher) { replica?.canEraseHeld(itemId) == true }

    /** How many unsent ops wait for a later time or another connection. */
    suspend fun deferredCount(): Long = withContext(dispatcher) { replica?.deferredCount()?.toLong() ?: 0L }

    /** Ops that must also arrive together (SYNC §6.5, D-547): the server takes all of them or none. */
    internal suspend fun createUnit(ops: List<RemapOp>) = withContext(dispatcher) {
        check(!signedOut && _status.value != Status.StorageError) { "The local replica could not be saved." }
        commitEditorBatch(ops, unit = true)
    }

    private fun commitEditorBatch(ops: List<RemapOp>, unit: Boolean = false) {
        val account = checkNotNull(device).accountId
        commitBatch(ops.map { it.json(account) }, unit)
    }

    private fun commitBatch(ops: List<JSONObject>, unit: Boolean) {
        val live = checkNotNull(replica)
        val json = JSONArray(ops).toString()
        val out = JSONObject(if (unit) live.createUnit(json, deviceNow()) else live.createBatch(json, deviceNow()))
        try {
            store.save(live.takeRecordChanges())
        } catch (e: Exception) {
            storageFailed(e)
            throw e
        }
        rebuild()
        refreshHeld(live)
        sendAll(out.getJSONArray("frames"))
        syncReady.value = false
        SyncWork.enqueue(ctx)
    }

    /** A dual's batch (IDENTITY §5.4.1): [problem] is asked of the latest model on the store thread, right
     * before writing, so rows that changed on another device are never written over. Throws with its
     * words; nothing is written then. */
    internal fun dualWriter(p: JSONObject?, account: String): DualEdit.Writer {
        val template = DualEdit.Template.parse(uniffi.chorus_ffi.dualTemplate(account))
        val hasType = p?.optJSONObject("rows")?.optJSONObject("relationship_type")?.optJSONObject(template.id)?.optBoolean("exists") == true
        return DualEdit.Writer(account, template, hasType, ::newId)
    }

    internal suspend fun saveDual(problem: (Duals?) -> String?, plan: (DualEdit.Writer) -> List<DualOp>) =
        saveRelationshipBatch { p, account, now ->
            val latest = Duals.of(p, account, now, Lineage.of(p, account, now, _model.value.lineage), _model.value.duals)
            problem(latest)?.let { throw IllegalStateException(it) }
            plan(dualWriter(p, account))
        }

    /**
     * Turn subsystem switches (IDENTITY §5.6), each one unit planned on the store as the one before left it. Runs in
     * this object's own scope and in order, so quick taps all arrive and closing the sheet drops none. Unless
     * [accepted], device warnings come back instead and nothing is written.
     */
    internal fun turnSubsystemSwitches(owner: String, member: String, group: String, flips: List<SubsystemSwitches.Flip>,
        me: JSONObject, snapshot: String, accepted: Boolean): Deferred<Result<List<String>>> = scope.async {
        try {
            var warnings = emptyList<String>()
            for (flip in flips) {
                saveRelationshipBatch(unit = true) { p, account, now ->
                    check(mayWriteCapability("ident1") && mayWriteCapability("ident4")) { SubsystemSwitches.CHANGED }
                    check(account == owner) { SubsystemSwitches.CHANGED }
                    val ops = SubsystemSwitches.plan(p, account, member, group, flip, now, ::newId)
                    if (!accepted) warnings = try { reviewOps(me, snapshot, ops) } catch (_: Exception) { emptyList() }
                    if (warnings.isEmpty()) ops else emptyList()
                }
                if (warnings.isNotEmpty()) break
            }
            // let the rebuild these writes queued go first: whoever waits then reads the new state
            yield()
            Result.success(warnings)
        } catch (e: CancellationException) { throw e }
        catch (e: Exception) { Result.failure(e) }
    }

    internal suspend fun saveRelationshipBatch(unit: Boolean = false, plan: (JSONObject, String, Long) -> List<DualOp>) =
        withContext(dispatcher) {
            check(!signedOut && _status.value != Status.StorageError) { "The local replica could not be saved." }
            val dev = checkNotNull(device)
            val account = dev.accountId
            val live = checkNotNull(replica)
            // the rows as they are this moment, also when the model has not caught up yet
            val p = projectionCache.takeUnless { rebuildPending.get() } ?: JSONObject(live.projection())
            val at = System.currentTimeMillis()
            val planned = plan(p, account, at)
            if (planned.isEmpty()) return@withContext
            val system = p.optJSONObject("rows")?.optJSONObject("system")?.optJSONObject(account)?.optJSONObject("fields")
            val ops = schedule.forRelationships("${dev.base}|$account", account, scheduleReady(), system, at, planned, p, ::newId)
            if (RelationMore.replaces(ops)) check(mayWriteCapability("ident4")) { RelationMore.OFFLINE }
            val out = JSONObject(RelationMore.write(live, ops, account, deviceNow(), unit))
            try {
                store.save(live.takeRecordChanges())
            } catch (e: Exception) {
                storageFailed(e)
                throw e
            }
            rebuild()
            refreshHeld(live)
            sendAll(out.getJSONArray("frames"))
            syncReady.value = false
            SyncWork.enqueue(ctx)
        }

    /** Import a `pk;export` file (D-005), safe to repeat → how many new items, and PluralKit
     * member id → our member id so avatars can follow. */
    suspend fun importPluralkit(exportJson: String): Pair<Int, Map<String, String>> =
        withContext(dispatcher) {
            check(_status.value != Status.StorageError) { "The local replica could not be saved." }
            val r = replica ?: error("not set up")
            val out = JSONObject(r.importPluralkitRecords(exportJson, accountScope, deviceNow()))
            try {
                store.save(r.takeRecordChanges())
            } catch (e: Exception) {
                storageFailed(e)
                throw e
            }
            rebuild()
            refreshHeld(r)
            sendAll(out.getJSONArray("frames"))
            syncReady.value = false
            SyncWork.enqueue(ctx)
            val rows = JSONObject(r.projection()).optJSONObject("rows")?.optJSONObject("member") ?: JSONObject()
            out.getInt("added") to rows.keys().asSequence().mapNotNull { id ->
                rows.optJSONObject(id)?.optJSONObject("fields")?.optString("pk_id")?.takeIf { it.isNotEmpty() }?.let { it to id }
            }.toMap()
        }

    /** Plan against the live replica and apply on its serial worker, without a sync gap. */
    suspend fun saveMemberProfile(id: String, existed: Boolean, patch: JSONObject, fields: JSONArray, values: List<String>, expectedEditorOwner: String? = null) =
        withContext(dispatcher) {
            check(expectedEditorOwner == null || editorOwner == expectedEditorOwner) { "The account changed. Reopen this draft in its account." }
            val account = device?.accountId ?: error("not set up")
            val plan = MemberProfileSave.plan(id, existed, patch, fields, values, awaitModel(), account)
            for (op in plan) create(op.kind, op.entityId, op.payload)
        }

    // ─── persistence + model ─────────────────────────────────────────────────

    private fun changed(r: CoreReplica) {
        try { store.save(r.takeRecordChanges()) } catch (e: Exception) { storageFailed(e); return }
        refreshIssues(r)
        refreshHeld(r)
        rebuild()
    }

    private fun refreshIssues(r: CoreReplica) {
        val rows = JSONArray(r.syncIssues())
        _syncIssues.value = (0 until rows.length()).map { n ->
            val row = rows.getJSONObject(n)
            val payload = row.optJSONObject("payload") ?: JSONObject()
            fun opt(key: String) = row.optString(key).takeIf { !row.isNull(key) && it.isNotEmpty() }
            SyncIssue(row.getString("id"), row.getString("kind"), row.getLong("at"),
                row.getString("code"), row.getString("message"), payload.optString("text"),
                row.optString("scope"), opt("entity_id"), opt("member_id"), payload, opt("held"))
        }
    }

    private fun refreshHeld(r: CoreReplica) {
        val held = r.held()
        _heldMessages.value = HeldMessages.parse(held).associateBy { it.messageId }
        heldTimer?.cancel()
        heldTimer = null
        val next = HeldMessages.nextWakeAt(held, foreground) ?: return
        heldTimer = scope.launch {
            delay((next - System.currentTimeMillis()).coerceAtLeast(0L) + 50L)
            heldTimer = null
            if (_status.value == Status.Live) {
                val frames = JSONArray(r.tickRecords(System.currentTimeMillis()))
                changed(r) // keep the new queue state on disk before sending
                if (_status.value != Status.StorageError) sendAll(frames)
                syncReady.value = false
            } else if (HeldMessages.nextWakeAt(held, foreground) == next) {
                // A background socket lease may have ended; WorkManager reconnects when due.
                SyncWork.enqueue(ctx)
            } else {
                refreshHeld(r) // the app was closed meanwhile (or opened): what is worth a wake is another now
            }
        }
    }

    /** Call on draft changes; stop on send, clear, channel/speaker/audience change and disposal.
     * audience is "system" for system-only or chosen-member drafts. Offline frames are dropped. */
    fun sendTyping(channelId: String, member: String?, audience: String, start: Boolean) {
        require(audience == "all" || audience == "system")
        val socket = ws ?: return
        if (_status.value != Status.Live) return
        scope.launch {
            if (ws !== socket || _status.value != Status.Live || !typingThrottle.allow(channelId, start, SystemClock.elapsedRealtime())) return@launch
            socket.send(JSONObject().put("t", "typing").put("channel", channelId)
                .put("member", member ?: JSONObject.NULL).put("audience", audience)
                .put("state", if (start) "start" else "stop").toString())
        }
    }

    /** Ask the server what other accounts have read here: when a shared or direct chat opens. A chat the
     * server won't talk about shows nothing, and a failed fetch keeps what is held. */
    suspend fun fetchReceipts(channelId: String) {
        try {
            val reads = authedCall("GET", "/channels/$channelId/reads").optJSONArray("reads")
            _receipts.value = ReadReceipts.replace(_receipts.value, channelId, reads)
        } catch (e: CancellationException) {
            throw e
        } catch (e: ApiException) {
            if (e.code == "not_found") _receipts.value = ReadReceipts.replace(_receipts.value, channelId, null)
        } catch (e: Exception) {
            Log.d(TAG, "read receipts not fetched", e)
        }
    }

    private fun clearTyping() {
        typingExpiry?.cancel()
        typingExpiry = null
        typingThrottle.clear()
        _typing.value = emptyMap()
    }

    private fun receiveTyping(frame: JSONObject) {
        val entry = typingEntry(frame) ?: return
        val channel = frame.optString("channel").takeIf { it.isNotEmpty() } ?: return
        _typing.value = TypingExpiry.receive(_typing.value, channel, entry,
            frame.optString("state") == "start", System.currentTimeMillis() + typingOffset)
        typingExpiry?.cancel()
        typingExpiry = scope.launch {
            while (true) {
                val next = _typing.value.values.flatten().minOfOrNull { it.until } ?: break
                delay((next - System.currentTimeMillis() - typingOffset).coerceAtLeast(1))
                _typing.value = TypingExpiry.expire(_typing.value, System.currentTimeMillis() + typingOffset)
            }
        }
    }

    /** Name lookups use the same authorized directory/author-card reads as chat, never a typing member ID. */
    private fun refreshTypingNames() {
        val dev = device ?: return
        scope.launch {
            val names = withContext(Dispatchers.IO) {
                runCatching {
                    val spaces = Spaces.list(dev)
                    val accounts = spaces.values.flatMap { it.accounts }.associate { it.id to it.shownName }
                    val authors = spaces.keys.flatMap { space ->
                        runCatching { Spaces.authorCards(dev, space).values.toList() }.getOrDefault(emptyList())
                    }.associateBy { it.id }
                    TypingNames(dev.accountId, accounts, authors)
                }.getOrNull()
            } ?: return@launch
            if (device?.deviceId != dev.deviceId) return@launch
            typingNames = names
            rebuild()
        }
    }

    /** Cancel a locally held send while the server has not accepted it. */
    suspend fun cancelHeld(messageId: String): Boolean = withContext(dispatcher) {
        val held = _heldMessages.value[messageId] ?: return@withContext false
        val r = replica ?: return@withContext false
        if (!r.cancelHeld(held.opId)) return@withContext false
        // the cancel may free what waited behind it, or close a restore window: pump now
        val frames = JSONArray(r.tickRecords(System.currentTimeMillis()))
        changed(r)
        if (_status.value != Status.StorageError) sendAll(frames)
        setSyncReady(null, HeldMessages.caughtUp(r.settled(), r.pendingCount(), r.deferredCount()))
        true
    }

    /** Dismiss only after core and the encrypted replica both forget the refused op. */
    suspend fun dismissIssue(id: String) = withContext(dispatcher) {
        val r = replica ?: return@withContext
        if (!r.dismissIssue(id)) return@withContext
        try { store.save(r.takeRecordChanges()) } catch (e: Exception) { storageFailed(e); throw e }
        refreshIssues(r)
        rebuild() // the held card may have lost its deletion refusal
        // a retry refused again and then discarded was never fixed
        if (_fixedIssues.value.any { it.opId == id }) {
            _fixedIssues.value = _fixedIssues.value.filter { it.opId != id }
            store.put(SyncIssues.KEY, SyncIssues.encodeFixed(_fixedIssues.value))
        }
    }

    /**
     * Send a refused op again under a new id (F10.4 Retry): written first, then the refused one is
     * let go, so nothing is lost if either step fails. It joins the Fixed list as [title].
     */
    suspend fun retryIssue(issue: SyncIssue, title: String) {
        val op = create(issue.kind, issue.entityId, issue.payload, scope = issue.scope.ifEmpty { accountScope }, memberId = issue.memberId)
        withContext(dispatcher) {
            val now = System.currentTimeMillis()
            val fixed = SyncIssues.withFixed(SyncIssues.parseFixed(store.get(SyncIssues.KEY)), SyncIssues.Fixed(title, op, now), now)
            store.put(SyncIssues.KEY, SyncIssues.encodeFixed(fixed))
            _fixedIssues.value = fixed
        }
        dismissIssue(issue.id)
    }

    /** `confirmed`, `pending`, `refused` or `unknown` (F10.4's Fixed list). */
    suspend fun opStatus(id: String): String = withContext(dispatcher) { replica?.opStatus(id) ?: "unknown" }

    /** Core's locally replicated versions, including the original and each accepted edit. */
    suspend fun revisions(entityId: String): List<MessageRevision> = withContext(dispatcher) {
        val rows = JSONArray(replica?.revisions(entityId) ?: "[]")
        (0 until rows.length()).map { n ->
            val row = rows.getJSONObject(n)
            val fields = row.getJSONObject("fields")
            MessageRevision(row.getInt("rev"), row.getLong("at"), row.getBoolean("original"),
                fields.optString("text"),
                if (fields.has("cw") && !fields.isNull("cw")) fields.optString("cw").ifEmpty { null } else null)
        }
    }

    /** Explicit offline history read, coalesced by the front dependency revision. */
    suspend fun frontHistory(frontId: String? = null): NamedHistory? = withContext(dispatcher) {
        val r = replica ?: return@withContext null
        val account = device?.accountId ?: return@withContext null
        val front = frontId ?: account
        if (_model.value.namedFronts?.fronts?.containsKey(front) != true) return@withContext null
        frontHistories.read(account, _frontHistoryRevision.value, front,
            { r.frontSystemHistory(account) }, { r.effectiveFrontHistory(account, it) })
    }

    /** When each member last stopped fronting, over all of this account's named fronts (a deleted one too: its
     * history still says when they left it), for "clear when they stop fronting" (D-527). Null when there are
     * no named fronts. One core pass that builds no history, once per front change. */
    suspend fun lastLeaves(): Map<String, Long>? = withContext(dispatcher) {
        val r = replica ?: return@withContext null
        val account = device?.accountId ?: return@withContext null
        if (_model.value.namedFronts == null) return@withContext null
        frontHistories.lastLeaves(account, _frontHistoryRevision.value) { r.lastLeaves(account) }
    }

    private fun scheduleReady(): Boolean {
        val socket = scheduleGate.socket ?: return false
        return current(socket) && scheduleGate.ready(socket, mayWriteCapability("ident4"))
    }

    private fun maintainSchedule() {
        scheduleTimer?.cancel()
        if (scheduleGate.socket == null) return
        val dev = device ?: return
        val p = projectionCache ?: return
        if (rebuildPending.get()) return
        val fields = p.optJSONObject("rows")?.optJSONObject("system")?.optJSONObject(dev.accountId)?.optJSONObject("fields")
        val wait = schedule.check("${dev.base}|${dev.accountId}", scheduleReady(), fields, System.currentTimeMillis()) {
            check(scheduleReady())
            createOnDispatcher("system.set", dev.accountId, it, accountScope, null, null, null)
        }
        scheduleTimer = scope.launch {
            delay(wait.coerceIn(1L, 86_400_000L))
            maintainSchedule()
        }
    }

    /** At most one pending rebuild of the typed model. */
    private fun rebuild() {
        if (!rebuildPending.compareAndSet(false, true)) return
        scope.launch {
            rebuildPending.set(false)
            // a signed-out phone shows nothing of what it keeps (D-153), widgets included
            if (signedOut) {
                if (_model.value != Model.Empty) { _model.value = Model.Empty; onModel?.invoke(Model.Empty) }
                return@launch
            }
            val r = replica ?: return@launch
            val dev = device ?: return@launch
            // only what changed crosses the FFI; the first time, the whole projection
            val d = JSONObject(r.projectionDelta())
            val cached = projectionCache
            val p = if (cached == null || d.optBoolean("full")) {
                JSONObject(r.projection()).also { r.projectionDelta() }
            } else {
                cached.also { Model.applyDelta(it, d) }
            }
            projectionCache = p
            val next = replicaModel(r, dev.accountId, typingNames, lostRemoved, p, _model.value)
            _model.value = next
            wakeAt(next)
            maintainSchedule()
            if (cached == null || d.optBoolean("full") ||
                d.optJSONObject("front_systems")?.has(dev.accountId) == true ||
                d.optJSONObject("fronts")?.has(dev.accountId) == true) {
                _frontHistoryRevision.value += 1
            }
            onModel?.invoke(next)
        }
    }

    /** Chats taken off this device's list (store thread only). */
    private var lostRemoved: Map<String, Long> = emptyMap()

    /** Take lost chats off this device's list (D-568). Nothing held of them goes, and a chat that is back is listed
     * again. Other devices keep theirs until it is removed there. */
    suspend fun removeLostChats(ids: Collection<String>) = withContext(dispatcher) {
        lostRemoved = _model.value.lost.removing(ids)
        store.put(LostChats.REMOVED, JSONObject(lostRemoved).toString())
        rebuild()
    }

    private var lineageTimer: Job? = null // store thread only

    /** When a remap or a dual starts or ends with no op to say so. */
    private fun until(model: Model): Long = minOf(model.lineage?.until ?: Long.MAX_VALUE, model.duals?.until ?: Long.MAX_VALUE)

    /** Reads everyone again then. */
    private fun wakeAt(model: Model) {
        lineageTimer?.cancel()
        val at = until(model).takeIf { it != Long.MAX_VALUE }
        lineageTimer = if (at == null) null else scope.launch {
            awaitWakeUntil(at, onWake = { rebuild() })
        }
    }

    /** The projection as last applied (store thread only). */
    private var projectionCache: JSONObject? = null

    // Snapshot on the store dispatcher. applyDelta mutates projectionCache in place.
    internal suspend fun typeEditorModel(shown: Model, account: String): Model? = withContext(dispatcher) {
        val current = _model.value
        if (signedOut || device?.accountId != account || shown.typeEditorKey !== current.typeEditorKey) null
        else projectionCache?.let { current.forExclusionEditor(it, account) }
    }

    internal suspend fun exclusionEditorModel(shown: Model, account: String): Model? = withContext(dispatcher) {
        if (signedOut || device?.accountId != account || _model.value !== shown) null
        else projectionCache?.let { shown.forExclusionEditor(it, account) }
    }

    suspend fun searchCards(ids: Set<String>): Map<String, ChatMessage> = withContext(dispatcher) {
        projectionCache?.let { Model.messageCards(it, ids) }.orEmpty()
    }

    suspend fun searchWindow(channel:String, target:String, view:SearchVisibility):List<ChatMessage> = withContext(dispatcher) {
        projectionCache?.let {Model.channelWindow(it,channel,100,target,view::message).messages}.orEmpty()
    }

    /** Older Stage rows come from the same local projection as Chat, on the store thread. */
    suspend fun stageWindow(channelId: String, limit: Int, spaceKind: String, front: List<Entry>,
        viewingAs: String?): ChannelWindow = withContext(dispatcher) {
        val p = projectionCache ?: replica?.projection()?.let(::JSONObject)
            ?: return@withContext ChannelWindow(emptyList(), false)
        val accountId = device?.accountId.orEmpty()
        val currentModel = _model.value
        Model.channelWindow(p, channelId, limit) { message ->
            memberVisible(message, spaceKind, front, viewingAs, currentModel.lineage, currentModel.knownMemberIds, currentModel) && accountVisible(message, spaceKind, accountId)
        }
    }

    /** Resolve a thread's parent channel and visible parent message from the replica projection. */
    suspend fun threadParentInfo(thread: ChatChannel, spaceKind: String, front: List<Entry>,
        viewingAs: String?): Pair<ChatChannel?, ChatMessage?> = withContext(dispatcher) {
        val p = projectionCache ?: replica?.projection()?.let(::JSONObject)
            ?: return@withContext null to null
        val currentModel = _model.value
        val home = ChatThreads.parentChannel(currentModel, thread)
            ?: ChatThreads.parentChannelFromProjection(p, currentModel, thread)
            ?: return@withContext null to null
        val accountId = device?.accountId.orEmpty()
        val parentMsg = currentModel.chatMessages[home.id].orEmpty().find {
            it.id == thread.parentMessageId &&
                memberVisible(it, spaceKind, front, viewingAs, currentModel.lineage, currentModel.knownMemberIds, currentModel) &&
                accountVisible(it, spaceKind, accountId)
        } ?: Model.channelWindow(p, home.id, 10_000) { message ->
            memberVisible(message, spaceKind, front, viewingAs, currentModel.lineage, currentModel.knownMemberIds, currentModel) &&
                accountVisible(message, spaceKind, accountId)
        }.messages.find { it.id == thread.parentMessageId }
        home to parentMsg
    }

    /** Called on the store thread after each model rebuild (the widget refreshes itself here). */
    @Volatile var onModel: ((Model) -> Unit)? = null

    /** A small private setting in the encrypted store (push keys and similar). */
    suspend fun setting(key: String): String? = withContext(dispatcher) { store.get(key) }

    suspend fun putSetting(key: String, value: String) = withContext(dispatcher) { store.put(key, value) }

    /** Device-only preference: Android is installed, so file retention starts enabled. */
    suspend fun setKeepEverything(on: Boolean) = withContext(dispatcher) {
        store.put("setting:keep_everything", on.toString())
        _keepEverything.value = on
        if (on && _status.value == Status.Live) scheduleFileFill()
    }

    private fun scheduleFileFill() {
        if (fillStarted || !_keepEverything.value) return
        scope.launch {
            delay(5_000)
            if (fillStarted || !_keepEverything.value || _status.value != Status.Live) return@launch
            fillStarted = true
            runCatching { fillFiles() }.onFailure { Log.w(TAG, "offline file fill failed", it) }
        }
    }

    /** A snapshot of the projection's file catalogue, then at most three IO downloads. */
    suspend fun fillFiles(): OfflineFiles.Progress = fillMutex.withLock {
        val (dev, hashes) = withContext(dispatcher) {
            val d = device ?: error("Not signed in.")
            d to OfflineFiles.filesOf(projectionCache ?: JSONObject(replica?.projection() ?: "{}"))
        }
        OfflineFiles.fill(ctx, dev, hashes) { _fileProgress.value = it }
    }

    /** Re-pull every scope and wait for digest repair before filling files. */
    suspend fun recheckAll() {
        val done = CompletableDeferred<Unit>()
        val watch = withContext(dispatcher) {
            check(_status.value == Status.Live && ws != null) { "Not connected to the server right now." }
            check(recheckWatch == null) { "A full sync is already running." }
            val r = replica ?: error("Not set up.")
            val frames = JSONArray(r.recheckRecords())
            val waiting = mutableSetOf<String>()
            // a copy read for its scope; the frame goes out as the core wrote it
            for (i in 0 until frames.length()) waiting.add(JSONObject(frames.getString(i)).getString("scope"))
            val total = waiting.size
            val callback: (String) -> Unit = { name ->
                waiting.remove(name)
                val repairing = JSONArray(r.repairing()).length()
                _recheckProgress.value = RecheckProgress((total - waiting.size - repairing).coerceAtLeast(0), total)
                if (waiting.isEmpty() && repairing == 0) done.complete(Unit)
            }
            recheckWatch = callback
            recheckDone = done
            callback("")
            sendAll(frames)
            callback
        }
        try {
            withTimeout(120_000) { done.await() }
            if (_keepEverything.value) fillFiles()
        } finally {
            withContext(dispatcher) {
                if (recheckWatch === watch) { recheckWatch = null; recheckDone = null }
            }
        }
    }

    /** F9.6's usage bar: the replica, downloaded files, the rest. */
    suspend fun spaceUsage(): DeviceSpace.Usage = withContext(Dispatchers.IO) {
        DeviceSpace.measure(ctx.filesDir, ctx.cacheDir, ctx.getDatabasePath("unused").parentFile!!)
    }

    /**
     * Clear downloaded files (F9.6), keeping every message and anything not yet uploaded. Keep
     * everything turns off with it, or the next fill would fetch them all again.
     */
    suspend fun clearDownloaded(): Long = fillMutex.withLock {
        if (_keepEverything.value) setKeepEverything(false)
        withContext(Dispatchers.IO) { DeviceSpace.clearDownloaded(ctx.filesDir, ctx.cacheDir) }
    }

    /** Replica, retained files, and evictable cache, including SQLite's WAL. */
    suspend fun spaceUsedBytes(): Long = withContext(Dispatchers.IO) {
        fun size(root: File): Long = if (!root.exists()) 0 else root.walkTopDown()
            .filter { it.isFile }.sumOf { it.length() }
        size(ctx.filesDir) + size(ctx.cacheDir) + size(ctx.getDatabasePath("unused").parentFile!!)
    }

    /** The signed-in device, after the replica has loaded. */
    suspend fun awaitDevice(): DeviceRecord? = withContext(dispatcher) { device }

    /** A signed-in REST call, renewing an expired or rejected session once. */
    suspend fun authedCall(method: String, path: String, body: JSONObject? = null): JSONObject {
        val dev = withContext(dispatcher) {
            checkSignedIn()
            var d = device ?: throw ApiException("Not signed in.", "unauthenticated")
            if (d.expiresAt <= System.currentTimeMillis() + 60_000 && renewSession() == SyncLink.Renewal.Renewed) {
                d = device ?: throw ApiException("Not signed in.", "unauthenticated")
            }
            checkSignedIn()
            d
        }
        return try {
            Api.call(method, dev.base, path, body, dev.session)
        } catch (e: ApiException) {
            if (e.code != "unauthenticated") throw e
            val fresh = withContext(dispatcher) {
                if (renewSession() != SyncLink.Renewal.Renewed) { checkSignedIn(); throw e }
                device ?: throw e
            }
            Api.call(method, fresh.base, path, body, fresh.session)
        }
    }

    /** A signed-out phone (D-148) asks the server nothing more, and says why. */
    private fun checkSignedIn() {
        if (signedOut) throw ApiException(SIGNED_OUT_MESSAGE, "signed_out")
    }

    /**
     * Whether this account administers the server: only an admin may add or retire custom emoji (D-054).
     * A device saved before the server's answer was kept asks `GET /me` once and keeps the answer;
     * null when it can't be asked (offline).
     */
    suspend fun isAdmin(): Boolean? {
        device?.isAdmin?.let { return it }
        val admin = try { authedCall("GET", "/me").optJSONObject("account")?.optBoolean("is_admin") } catch (e: Exception) { null } ?: return null
        withContext(dispatcher) {
            val dev = device ?: return@withContext
            val next = dev.copy(isAdmin = admin)
            try { store.put("device", next.toJson()); device = next } catch (e: Exception) { Log.w(TAG, "could not keep the admin flag", e) }
        }
        return admin
    }

    /** This account's devices, this one first (F1.6). */
    internal suspend fun relationshipWarnings(me: JSONObject, snapshot: String, ops: List<DualOp>): List<String> =
        withContext(dispatcher) { reviewOps(me, snapshot, ops) }

    /** On the store thread. */
    private fun reviewOps(me: JSONObject, snapshot: String, ops: List<DualOp>): List<String> {
        val dev = device ?: return emptyList()
        if (ops.isEmpty() || me.optJSONObject("account")?.optString("id") != dev.accountId) return emptyList()
        val input = JSONObject().put("me", me).put("snapshot", snapshot).put("device", dev.deviceId).put("enabled", JSONArray(enabledCaps.value))
            .put("now", System.currentTimeMillis()).put("ops", JSONArray(ops.map { it.json(dev.accountId) }))
        val lines = JSONArray(checkNotNull(replica).relationshipWarnings(input.toString()))
        return List(lines.length()) { lines.getString(it) }
    }

    suspend fun linkedDevices(): List<LinkedDevice> = DeviceLinks.devices(authedCall("GET", "/me"), device?.deviceId)

    /** Sign out another device of this account (`POST /devices/{id}/revoke`); with [wipe] its copy is
     * erased the next time it connects instead of two days later (D-152). */
    suspend fun revokeDevice(id: String, wipe: Boolean = false) {
        authedCall("POST", "/devices/$id/revoke", DeviceLinks.revokeBody(wipe))
    }

    /** Create a one-use invite for another device, renewing the signed session if needed. */
    suspend fun deviceInvite(): DeviceInvite = withContext(dispatcher) {
        checkSignedIn()
        var dev = device ?: error("not set up")
        if (dev.expiresAt <= System.currentTimeMillis() + 60_000) {
            val renewed = renewSession()
            checkSignedIn()
            check(renewed == SyncLink.Renewal.Renewed) { "Could not renew the device session." }
            dev = device ?: error("not set up")
        }
        try {
            DeviceLinks.invite(Api.post(dev.base, "/devices/invite", JSONObject(), dev.session))
        } catch (e: ApiException) {
            if (e.code != "unauthenticated") throw e
            if (renewSession() != SyncLink.Renewal.Renewed) { checkSignedIn(); throw e }
            dev = device ?: error("not set up")
            DeviceLinks.invite(Api.post(dev.base, "/devices/invite", JSONObject(), dev.session))
        }
    }

    /** A fresh model, waiting for the replica to load (for the widget in a cold process). */
    suspend fun awaitModel(): Model = withContext(dispatcher) {
        if (signedOut) return@withContext Model.Empty
        val r = replica ?: return@withContext Model.Empty
        val dev = device ?: return@withContext Model.Empty
        replicaModel(r, dev.accountId, typingNames, lostRemoved)
    }

    /** The chats this account lost, once what this phone keeps is read; null when nothing can be said of them (not set up,
     * signed out, storage that failed). */
    suspend fun lostChats(): LostChats? = withContext(dispatcher) {
        if (signedOut || _status.value == Status.StorageError) null else replica?.let { LostChats.of(it, lostRemoved) }
    }

    private fun storageFailed(e: Exception) {
        clearTyping()
        clearCapabilities()
        Log.e(TAG, "local replica unavailable", e)
        syncReady.value = false
        heldTimer?.cancel()
        heldTimer = null
        transition(SyncLink.Event.StorageFailed)
    }

    /** Own a socket only while visible or while a bounded sync work is running. */
    fun setForeground(active: Boolean) {
        main.post {
            foreground = active
            if (active) DeviceChatRefresh.resume()
            if (active) scope.launch { maintainSchedule() }
            if (active) scope.launch { replica?.let(::refreshHeld) } // open, any held op is worth a wake
            if (active && until(_model.value) <= System.currentTimeMillis()) rebuild()
            transition(SyncLink.Event.Wanted(foreground || workLeases > 0))
        }
    }

    /** WorkManager waits for catch-up and the outbox to drain, then releases its socket lease. */
    suspend fun syncOnce(): Boolean {
        withContext(Dispatchers.Main) {
            workLeases++
            transition(SyncLink.Event.Wanted(true))
        }
        return try {
            // nothing to wait for without a device or once signed out (D-148): done, not retried
            val result = withTimeoutOrNull(25_000) {
                status.combine(syncReady) { state, synced -> state to synced }
                    .first { (state, synced) -> state == Status.NoDevice || state == Status.SignedOut || state == Status.StorageError || synced }
            }
            result?.let { (state, synced) -> state == Status.NoDevice || state == Status.SignedOut || state != Status.StorageError && synced } ?: false
        } finally {
            withContext(NonCancellable + Dispatchers.Main) {
                workLeases--
                transition(SyncLink.Event.Wanted(foreground || workLeases > 0))
            }
        }
    }

    /**
     * The one way the connection's lifecycle changes (SyncLink): reduce, carry out the effects and
     * publish, all under [linkLock], so a frame handled on the store thread and a close on the main
     * thread can't interleave into "Live with no socket". Effects only post or enqueue work.
     */
    private fun transition(event: SyncLink.Event): SyncLink.State = synchronized(linkLock) {
        val step = SyncLink.reduce(link, event)
        link = step.state
        for (effect in step.effects) perform(effect)
        if (link.socket == null) ws = null
        if (link.status != Status.Live) syncReady.value = false
        _status.value = link.status
        _connectFailures.value = link.failures
        link
    }

    /** Whether socket [n] is still the one we own. */
    private fun current(n: Long): Boolean = synchronized(linkLock) { link.socket == n }

    /** Caught up, said only while socket [n] is live and still ours. */
    private fun setSyncReady(n: Long?, ready: Boolean) = synchronized(linkLock) {
        syncReady.value = ready && (if (n == null) link.status == Status.Live && link.socket != null else link.liveOn(n))
    }

    private fun perform(effect: SyncLink.Effect) {
        when (effect) {
            is SyncLink.Effect.Open -> openSocket(effect.socket)
            is SyncLink.Effect.Close -> if (wsNumber == effect.socket) { ws?.close(1000, effect.reason); ws = null }
            is SyncLink.Effect.Retry -> {
                main.removeCallbacks(retry)
                main.postDelayed(retry, (effect.after * (0.7 + Math.random() * 0.6)).toLong())
            }
            SyncLink.Effect.CancelRetry -> main.removeCallbacks(retry)
            SyncLink.Effect.Renew -> scope.launch {
                val result = renewSession()
                // a refusal has already left the phone signed out
                if (result != SyncLink.Renewal.Refused) transition(SyncLink.Event.RenewalDone(result))
            }
            SyncLink.Effect.Disconnected -> scope.launch {
                recheckDone?.completeExceptionally(IllegalStateException("Connection lost during full sync."))
                clearTyping(); replica?.disconnect(); syncReady.value = false
            }
        }
    }

    // ─── socket ──────────────────────────────────────────────────────────────

    private fun wsUrl(base: String) = base.replaceFirst("http", "ws") + "/api/v1/sync"

    /** The core's wire strings, sent unchanged and in order. */
    private fun sendAll(frames: JSONArray) {
        val s = ws ?: return
        if (_status.value != Status.Live) return
        for (i in 0 until frames.length()) s.send(frames.getString(i))
    }

    /** Socket [n] (under [linkLock], from [perform]); its listener reports back by number. */
    private fun openSocket(n: Long) {
        val dev = device
        val r = replica
        if (dev == null || r == null) {
            main.post { transition(SyncLink.Event.Dropped(n)) }
            return
        }
        val listener = object : WebSocketListener() {
            override fun onOpen(webSocket: WebSocket, response: Response) {
                UploadWork.enqueue(ctx) // files queued while offline go up now
                scope.launch {
                    if (!current(n)) return@launch
                    val clock = JSONObject().put("wall", System.currentTimeMillis())
                        .put("mono", SystemClock.elapsedRealtime()).put("boot_id", bootId())
                    r.setCaps(JSONArray(CapabilityAck.STATED_CAPS).toString())
                    webSocket.send(r.connect(clock.toString(), device!!.session))
                }
            }

            override fun onMessage(webSocket: WebSocket, text: String) {
                // routed by its kind as core reads it, never by the host's decoder (r16 finding 3): an envelope
                // core can't read one way is refused before anything here changes
                val kind = FrameRoute.kind(text) ?: run {
                    Log.w(TAG, "frame refused by core before routing; connecting again")
                    if (current(n)) clearCapabilities() // a current-socket refusal grants nothing (D-536)
                    transition(SyncLink.Event.Refused(n))
                    return
                }
                // its fields, read here only for what the host does with them (typing, reads, errors, the welcome)
                val frame = runCatching { JSONObject(text) }.getOrNull()
                // too many frames: the server closes the socket; say so once (F10.7)
                if (kind == "error" && frame?.optString("code") == "rate_limited") Notices.slowDown(null)
                // an expired session, or this device signed out from another one: renew to tell which
                if (kind == "error" && frame?.optString("code") == "unauthenticated") {
                    transition(SyncLink.Event.Unauthenticated(n))
                    return
                }
                scope.launch {
                    if (!current(n) || _status.value == Status.StorageError) return@launch
                    if (kind == "typing" && frame != null) { receiveTyping(frame); return@launch }
                    if (kind == "read" && frame != null) { _receipts.value = ReadReceipts.receive(_receipts.value, frame); return@launch }
                    var welcomeLive = false
                    val out = try {
                        if (kind == "welcome") {
                            scheduleGate.reset()
                            // Current socket welcome (D-536, SYNC §6.2): invalidate the previous grant
                            // before core validates it, install only after core accepts and it is live,
                            // and always publish (the UI/reactive snapshot sees the change either way).
                            capabilityAck.welcomeThroughCore(
                                welcome = frame,
                                base = device?.base,
                                accountId = device?.accountId,
                                socketCurrent = { current(n) },
                                publish = { publishCapabilities() },
                                core = {
                                    val arr = JSONArray(r.onFrameRecords(text, System.currentTimeMillis()))
                                    changed(r) // durable before any dependent frame goes out
                                    arr
                                },
                                live = {
                                    if (_status.value == Status.StorageError) false
                                    else transition(SyncLink.Event.Welcome(n)).liveOn(n).also { welcomeLive = it }
                                },
                            )
                        } else {
                            val arr = JSONArray(r.onFrameRecords(text, System.currentTimeMillis()))
                            if (kind == "ops" || kind == "caught") transition(SyncLink.Event.Accepted(n))
                            changed(r) // durable before any dependent frame goes out
                            arr
                        }
                    } catch (e: Exception) {
                        // nothing of it was applied, and core refuses every later frame of this socket: close it
                        // and connect again after the backoff. The hello is made on this thread, after the saves of
                        // the pages accepted before it, so it resumes from the saved cursor (D-488 phase 2C).
                        if (current(n)) clearCapabilities()
                        Log.w(TAG, "frame refused by core; connecting again", e)
                        transition(SyncLink.Event.Refused(n))
                        return@launch
                    }
                    if (_status.value == Status.StorageError) return@launch
                    if (kind == "welcome") {
                        if (!welcomeLive) return@launch
                        if (frame != null) {
                            clearTyping()
                            typingOffset = frame.getLong("server_time") - System.currentTimeMillis()
                            refreshTypingNames()
                            scheduleFileFill()
                        }
                    }
                    // Files a restored server may lack (SYNC §7.3). Restore copies also come later, with a chat
                    // that is back (D-453); core answers once each time some were added.
                    if (kind == "welcome" || kind == "caught") {
                        val hashes = JSONArray(r.restoringBlobs())
                        val localDevice = device
                        if (localDevice != null && hashes.length() > 0) {
                            val names = (0 until hashes.length()).map { hashes.getString(it) }
                            scope.launch(Dispatchers.IO) {
                                if (Blobs.queueRestore(ctx, localDevice, names) > 0) UploadWork.enqueue(ctx)
                            }
                        }
                    }
                    if (kind == "scope") refreshTypingNames()
                    for (i in 0 until out.length()) webSocket.send(out.getString(i))
                    if (kind == "caught" && current(n)) {
                        scheduleGate.caught(n, frame?.optString("scope"), accountScope)
                        maintainSchedule()
                    }
                    if (kind == "caught") recheckWatch?.invoke(frame?.optString("scope").orEmpty())
                    // core counts what it still waits for (catch-up, checks, repairs, restore copies):
                    // a check the last restore ack asks for keeps the lease until its answer (D-467)
                    setSyncReady(n, HeldMessages.caughtUp(r.settled(), r.pendingCount(), r.deferredCount()))
                }
            }

            override fun onClosed(webSocket: WebSocket, code: Int, reason: String) { transition(SyncLink.Event.Dropped(n)) }
            override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                Log.i(TAG, "sync socket failed: ${t.message}")
                transition(SyncLink.Event.Dropped(n))
            }
        }
        wsNumber = n
        ws = Api.http.newWebSocket(Request.Builder().url(wsUrl(dev.base)).build(), listener)
    }

    /**
     * A fresh session by signing the server's challenge. `forbidden` from the challenge or the
     * session call is the server refusing this device for good (signed out from another device,
     * D-148): the phone is left [Status.SignedOut] whoever asked. Anything else (no network, 5xx,
     * rate limits, a bad signature) is [SyncLink.Renewal.Failed] and keeps the usual backoff.
     */
    private suspend fun renewSession(): SyncLink.Renewal {
        val dev = device ?: return SyncLink.Renewal.Failed
        if (signedOut) return SyncLink.Renewal.Refused
        return try {
            val next = Api.renew(dev)
            try { store.put("device", next.toJson()) } catch (e: Exception) { storageFailed(e); return SyncLink.Renewal.Failed }
            device = next
            SyncLink.Renewal.Renewed
        } catch (e: ApiException) {
            Log.w(TAG, "session renewal failed (${e.code})", e)
            val record = SignedOut.refusal(e, typingOffset) ?: return SyncLink.Renewal.Failed
            // only if this is still the device that asked (not one linked meanwhile)
            if (device?.deviceId == dev.deviceId) signOut(record)
            SyncLink.Renewal.Refused
        } catch (e: Exception) {
            Log.w(TAG, "session renewal failed", e)
            SyncLink.Renewal.Failed
        }
    }

    /**
     * The server refused this device for good (D-153; store thread): remember when and until when,
     * hide what is kept, and erase it if its time is already up, else book the erase (D-152).
     */
    private fun signOut(record: SignedOutRecord) {
        try { store.put(SIGNED_OUT, record.toJson()) } catch (e: Exception) { storageFailed(e); return }
        _signedOut.value = record
        RemotePosts.clear()
        garden.vayne.chorus.ui.ChatLinkPostCache.clear()
        clearCapabilities()
        transition(SyncLink.Event.RenewalDone(SyncLink.Renewal.Refused))
        val now = System.currentTimeMillis()
        if (record.due(now)) { erase(Erase.Reason.WipeAtPassed); start(); return }
        record.delay(now)?.let { WipeWork.schedule(ctx, it) }
        rebuild()
    }

    /** Publish the reactive snapshot for the active device (D-536). */
    private fun publishCapabilities() {
        val dev = device
        val signedOut = capabilitySignedOut()
        val snap = capabilityAck.snapshot(dev?.base, dev?.accountId, signedOut)
        _capabilities.value = snap
        _enabledCaps.value = snap.caps
    }

    /** Drop the grant on sign-out, erase, account/server change, storage loss or a fresh local start. */
    private fun clearCapabilities() {
        scheduleGate.reset()
        capabilityAck.clear()
        publishCapabilities()
    }

    /** [WipeWork]: erase if the deadline has passed; else how long is left (null: nothing to do). */
    internal suspend fun eraseIfDue(): Long? = withContext(dispatcher) {
        val record = _signedOut.value ?: return@withContext null
        val now = System.currentTimeMillis()
        if (!record.due(now)) return@withContext record.delay(now)
        erase(Erase.Reason.WipeAtPassed)
        start()
        null
    }

    /**
     * Onboarding with an invite other than a device link of the kept copy's account (D-153), once
     * the person agreed: erase what this signed-out phone keeps, unsynced changes included (D-152).
     */
    suspend fun eraseKept(): Boolean = withContext(dispatcher) {
        if (!signedOut) return@withContext false
        erase(Erase.Reason.Enrolment)
        start()
        true
    }

    /**
     * The one erase (D-152; store thread): everything this install holds goes, and the app is a
     * fresh install's. Called only for a passed `wipe_at`, the enrolment rule, or to finish one
     * that was cut short; the caller starts again afterwards.
     */
    private fun erase(reason: Erase.Reason) {
        Log.i(TAG, "erasing this phone's copy: $reason")
        val pushState = runCatching { store.get(Push.STATE_KEY) }.getOrNull()
        heldTimer?.cancel()
        heldTimer = null
        clearTyping()
        RemotePosts.clear()
        garden.vayne.chorus.ui.ChatLinkPostCache.clear()
        _receipts.value = emptyMap()
        clearCapabilities()
        runCatching { store.close() }
        replica = null
        device = null
        publishCapabilities()
        projectionCache = null
        val failed = Erase.run({ Erase.markPending(ctx) }, Erase.deviceSteps(ctx, pushState), { Erase.clearPending(ctx) })
        if (failed.isNotEmpty()) Log.w(TAG, "erase incomplete ($failed); it goes on at the next start")
        store = Store(ctx)
        _signedOut.value = null
        _model.value = Model.Empty
        _syncIssues.value = emptyList()
        _fixedIssues.value = emptyList()
        _lastSynced.value = null
        _heldMessages.value = emptyMap()
        _fileProgress.value = null
        _recheckProgress.value = null
        fillStarted = false
        Inbox.forget()
        onModel?.invoke(Model.Empty)
        runCatching { garden.vayne.chorus.widget.UnreadWidget.refreshAll(ctx, Model.Empty) }
    }

    /** Network came back or the app came to the front: try now instead of waiting out the backoff.
     * Nothing while signed out, renewing, unwanted or already connected. */
    fun reconnectNow() {
        transition(SyncLink.Event.ConnectNow)
    }

    companion object {
        private const val TAG = "Chorus"
        private const val LAST_SYNCED = "sync:last_synced"
        /** While this device is signed out (D-153): a [SignedOutRecord]; removed when it is linked again. */
        private const val SIGNED_OUT = "sync:signed_out"
        const val SIGNED_OUT_MESSAGE = "This phone was signed out from another device."
        @Volatile private var instance: Chorus? = null

        fun get(ctx: Context): Chorus =
            instance ?: synchronized(this) { instance ?: Chorus(ctx.applicationContext).also { instance = it } }

        /**
         * The model a send is checked against (store thread): never older than the replica. A signed-out
         * phone refuses before reading anything (D-153). While a rebuild is queued, [cache] still lacks the
         * delta that queued it, so the replica's own projection is read, as [saveDual] does. A remap or dual
         * that started or ended since the model was read is read again now, even before its wake job runs.
         */
        internal fun readForSend(signedOut: Boolean, pending: Boolean, current: Model, cache: JSONObject?,
            projection: () -> String, account: String, now: Long): ChatManage.SendTurn {
            check(!signedOut) { SIGNED_OUT_MESSAGE }
            val expired = minOf(current.lineage?.until ?: Long.MAX_VALUE, current.duals?.until ?: Long.MAX_VALUE) <= now
            if (!pending && !expired) return ChatManage.SendTurn(current) { cache ?: JSONObject(projection()) }
            val p = cache.takeUnless { pending } ?: JSONObject(projection())
            return ChatManage.SendTurn(Model.parse(p, account, now = now, lineage = current.lineage, duals = current.duals)) { p }
        }

        internal suspend fun awaitWakeUntil(
            at: Long,
            nowMs: () -> Long = System::currentTimeMillis,
            wait: suspend (Long) -> Unit = { delay(it) },
            onWake: () -> Unit,
        ) {
            // in short steps: a delay stands still while the phone sleeps
            while (true) wait((at - nowMs()).takeIf { it > 0 }?.coerceAtMost(10 * 60_000L) ?: break)
            onWake()
        }
    }
}
