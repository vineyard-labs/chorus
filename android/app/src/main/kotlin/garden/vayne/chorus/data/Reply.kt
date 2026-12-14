package garden.vayne.chorus.data

import android.app.NotificationManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.app.RemoteInput
import kotlinx.coroutines.CoroutineDispatcher
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.launch
import org.json.JSONArray
import org.json.JSONObject

/**
 * Inline reply from a chat notification (NOTIFICATIONS.md §7): the text becomes a `message.send`
 * op in the same channel, replying to the notified message, written as the current primary
 * fronter (or, with Advanced "reply as mentioned member" on, as the member the message names: the
 * server puts it in the push as `reply_as`). It is queued like any other op, so it works offline
 * and syncs later.
 */
object Reply {
    private const val TAG = "ChorusReply"
    const val KEY_TEXT = "reply_text"
    private const val EXTRA_SCOPE = "scope"
    private const val EXTRA_CHANNEL = "channel_id"
    private const val EXTRA_MESSAGE = "message_id"
    private const val EXTRA_NOTE = "note_id"
    private const val EXTRA_TITLE = "title"
    private const val EXTRA_AS = "reply_as"

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)

    /**
     * Who speaks: the primary fronting member, else the first fronting member, else the only
     * active live member (legacy) or person self member (configured); `null` when nobody clearly fits.
     */
    fun speaker(model: Model): Member? = speakerFor(model, null)

    /** The speaker for a reply: [replyAs] read through `Current` lineage while active, else [speaker]. */
    fun speaker(model: Model, replyAs: String?): Member? = speaker(model, replyAs, null)

    internal fun speakerFor(model: Model, allowed: Set<String>?): Member? {
        val body = model.namedFronts?.let { n -> n.resolved[n.bodyId]?.takeIf { !it.deleted } }
        val rawFronting = if (model.namedFronts != null) body?.authorship.orEmpty().filter { it.subjectType == "member" }.map { it.displayEntry() }
            else model.current.filter { it.subjectType == "member" && it.level == "front" }
        val fronting = Lineage.resolveEntries(model.lineage, rawFronting)
        val liveTargets = model.lineage?.currentIds(model.active.map { it.id })?.toSet()
        val liveActive = model.active.filter { (liveTargets == null || it.id in liveTargets) && (allowed == null || it.id in allowed) }
        val id = (fronting.firstOrNull { it.isPrimary } ?: fronting.firstOrNull())?.subjectId
        return id?.let { pick -> liveActive.firstOrNull { it.id == pick } }
            ?: liveActive.singleOrNull()?.takeIf { model.namedFronts == null || it.isSelf }
    }

    /** The speaker for a reply: [replyAs] read through `Current` lineage while active/permitted, else [speakerFor]. */
    fun speaker(model: Model, replyAs: String?, allowed: Set<String>?): Member? {
        val liveTargets = model.lineage?.currentIds(model.active.map { it.id })?.toSet()
        val writableIds = model.active
            .filter { (liveTargets == null || it.id in liveTargets) && (allowed == null || it.id in allowed) }
            .mapTo(LinkedHashSet()) { it.id }
        val picked = ChatSpeaker.resolvePick(replyAs, writableIds, model.lineage)?.let { id -> model.member(id) }
        return picked ?: speakerFor(model, allowed)
    }

    sealed class Outcome {
        data class Ready(val speaker: Member, val payload: JSONObject) : Outcome()
        data class Refused(val message: String) : Outcome()
    }

    /** Validate closed_for_us, channel openability (incl. thread ancestry), and permitted speaker via the one choke point. */
    fun prepare(model: Model, accountId: String, channelId: String, messageId: String?, replyAs: String?, text: String): Outcome {
        val channel = model.channels.firstOrNull { it.id == channelId }
            ?: return Outcome.Refused("Open Chorus to reply")
        if (ChatManage.closedUi(channel, model, model.knownMemberIds) != null || !ChatOrganize.openable(model, null, accountId)(channelId)) {
            return Outcome.Refused("Open Chorus to reply")
        }
        val sides = ChatManage.inheritedSides(channel, model, model.knownMemberIds)
        val writable = ChatCompose.members(model, accountId)
            .filter { sides?.mine.isNullOrEmpty() || it.id in sides!!.mine }
            .mapTo(LinkedHashSet()) { it.id }
        val who = speaker(model, replyAs, writable)
            ?: return Outcome.Refused("Nobody is fronting; open Chorus to reply")
        val check = ChatManage.canSendNow(model, channelId, accountId, listOf(who.id))
        if (!check.ok) return Outcome.Refused("Open Chorus to reply")
        return Outcome.Ready(who, payload(channelId, messageId, who.id, text))
    }

    internal suspend fun sendValidated(
        dispatcher: CoroutineDispatcher,
        readLatest: () -> Pair<Model, String>,
        channelId: String,
        spaceScope: String,
        messageId: String?,
        replyAs: String?,
        text: String,
        newId: () -> String,
        commit: (List<ChatManage.QueuedOp>) -> Unit,
    ): Outcome = ChatManage.runValidatedSend(
        dispatcher = dispatcher,
        readLatest = readLatest,
        validateAndBuild = { latest, acct ->
            when (val out = prepare(latest, acct, channelId, messageId, replyAs, text)) {
                is Outcome.Refused -> emptyList<ChatManage.QueuedOp>() to out
                is Outcome.Ready -> listOf(ChatManage.QueuedOp("message.send", newId(), out.payload, spaceScope)) to out
            }
        },
        commit = commit,
    )

    /** The payload for the reply op. */
    fun payload(channelId: String, replyTo: String?, author: String, text: String): JSONObject = JSONObject()
        .put("channel_id", channelId)
        .put("authors", JSONArray().put(author))
        .put("text", text)
        .put("entities", JSONArray())
        .apply { if (replyTo != null) put("reply_to", replyTo) }

    /** A "Reply" action for a message notification, or `null` if it lacks what a reply needs. */
    fun action(ctx: Context, p: JSONObject, noteId: Int): NotificationCompat.Action? {
        val space = p.optString("scope").takeIf { it.startsWith("space:") } ?: return null
        val channel = p.optString("channel_id").takeIf { it.isNotEmpty() } ?: return null
        val intent = Intent(ctx, ReplyReceiver::class.java)
            .putExtra(EXTRA_SCOPE, space).putExtra(EXTRA_CHANNEL, channel)
            .putExtra(EXTRA_MESSAGE, p.optString("message_id").takeIf { it.isNotEmpty() })
            .putExtra(EXTRA_NOTE, noteId).putExtra(EXTRA_TITLE, p.optString("title", "Chorus"))
            .putExtra(EXTRA_AS, p.optString("reply_as").takeIf { it.isNotEmpty() })
        // the system writes the typed text into this intent, so it has to be mutable
        val pi = PendingIntent.getBroadcast(
            ctx, noteId, intent, PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_MUTABLE,
        )
        val input = RemoteInput.Builder(KEY_TEXT).setLabel("Reply").build()
        return NotificationCompat.Action.Builder(android.R.drawable.ic_menu_send, "Reply", pi)
            .addRemoteInput(input).setAllowGeneratedReplies(false)
            .setSemanticAction(NotificationCompat.Action.SEMANTIC_ACTION_REPLY).build()
    }

    fun onReceive(ctx: Context, intent: Intent, done: () -> Unit) {
        val app = ctx.applicationContext
        val text = RemoteInput.getResultsFromIntent(intent)?.getCharSequence(KEY_TEXT)?.toString()?.trim()
        val space = intent.getStringExtra(EXTRA_SCOPE)
        val channel = intent.getStringExtra(EXTRA_CHANNEL)
        val noteId = intent.getIntExtra(EXTRA_NOTE, 0)
        val title = intent.getStringExtra(EXTRA_TITLE) ?: "Chorus"
        if (text.isNullOrEmpty() || space == null || channel == null) return done()
        scope.launch {
            val result = try {
                val chorus = Chorus.get(app)
                val msgId = intent.getStringExtra(EXTRA_MESSAGE)
                val replyAs = intent.getStringExtra(EXTRA_AS)
                val outcome = chorus.sendValidated { latest, acct ->
                    when (val out = prepare(latest, acct, channel, msgId, replyAs, text)) {
                        is Outcome.Refused -> emptyList<ChatManage.QueuedOp>() to out
                        is Outcome.Ready -> listOf(ChatManage.QueuedOp("message.send", chorus.newId(), out.payload, space)) to out
                    }
                }
                when (outcome) {
                    is Outcome.Refused -> outcome.message
                    is Outcome.Ready -> "Sent as ${outcome.speaker.shownName}"
                }
            } catch (e: Exception) {
                Log.w(TAG, "reply failed", e)
                "Couldn't send; open Chorus to reply"
            }
            try {
                // replace the notification so the reply spinner stops
                val n = NotificationCompat.Builder(app, Push.CHANNEL_MESSAGES)
                    .setSmallIcon(garden.vayne.chorus.R.drawable.ic_stat_chorus)
                    .setContentTitle(title).setContentText(result)
                    .setOnlyAlertOnce(true).setAutoCancel(true)
                    .setTimeoutAfter(10_000)
                    .build()
                if (app.getSystemService(NotificationManager::class.java) != null &&
                    NotificationManagerCompat.from(app).areNotificationsEnabled()
                ) {
                    NotificationManagerCompat.from(app).notify(noteId, n)
                }
            } catch (e: SecurityException) {
                Log.w(TAG, "can't update the notification", e)
            } finally {
                done()
            }
        }
    }
}

/** Receives inline replies (registered in the manifest, not exported). */
class ReplyReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val pending = goAsync()
        Reply.onReceive(context, intent) { pending.finish() }
    }
}
