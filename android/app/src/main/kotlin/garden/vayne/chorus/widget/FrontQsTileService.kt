package garden.vayne.chorus.widget

import android.annotation.SuppressLint
import android.app.PendingIntent
import android.content.Intent
import android.os.Build
import android.service.quicksettings.Tile
import android.service.quicksettings.TileService as AndroidTileService
import garden.vayne.chorus.MainActivity
import garden.vayne.chorus.data.Chorus

internal data class QsTileState(val label: String, val subtitle: String, val active: Boolean)

/** Format an elapsed duration compactly for the Quick Settings tile subtitle. */
internal fun formatQsDuration(sinceMs: Long, nowMs: Long): String {
    val diffMs = (nowMs - sinceMs).coerceAtLeast(0L)
    val mins = diffMs / 60_000L
    if (mins < 1L) return "now"
    val hours = mins / 60L
    val remMins = mins % 60L
    val days = hours / 24L
    val remHours = hours % 24L
    return when {
        days > 0L && remHours > 0L -> "${days}d ${remHours}h"
        days > 0L -> "${days}d"
        hours > 0L && remMins > 0L -> "${hours}h ${remMins}m"
        hours > 0L -> "${hours}h"
        else -> "${mins}m"
    }
}

/** Pure formatter for the Quick Settings tile's label, subtitle, and active state. */
internal fun qsTileState(fronterNames: List<String>, sinceMs: Long?, nowMs: Long): QsTileState {
    val clean = fronterNames.map { it.trim() }.filter { it.isNotEmpty() }
    if (clean.isEmpty()) {
        return QsTileState(label = "Fronting", subtitle = "Tap to switch", active = false)
    }
    val label = when (clean.size) {
        1 -> clean[0]
        2 -> "${clean[0]} & ${clean[1]}"
        else -> clean.dropLast(1).joinToString(", ") + " & " + clean.last()
    }
    val subtitle = sinceMs?.takeIf { it > 0L }?.let { formatQsDuration(it, nowMs) } ?: "Tap to switch"
    return QsTileState(label = label, subtitle = subtitle, active = true)
}

/**
 * Android Quick Settings tile showing who is currently fronting and opening the switcher on tap.
 * Reads strictly from the in-memory model or persisted [WidgetState] snapshot so `onStartListening`
 * stays fast and non-blocking.
 */
class FrontQsTileService : AndroidTileService() {
    override fun onStartListening() {
        super.onStartListening()
        val tile = qsTile ?: return
        val chorus = Chorus.get(this)
        val model = chorus.model.value
        val account = chorus.device?.accountId
        val state = WidgetState(this)
        val snapshot = if (model.members.isNotEmpty() || model.current.isNotEmpty() || model.namedFronts != null) {
            val entries = widgetFrontEntries(model, account, null)
            val presence = entries.filter { model.namedFronts != null || it.level == "front" }
            val names = presence.mapNotNull { model.subject(it.subjectType, it.subjectId)?.name }
            state.saveQsSnapshot(names, model.since)
            WidgetState.QsSnapshot(names, model.since)
        } else {
            state.readQsSnapshot()
        }
        val view = qsTileState(snapshot.names, snapshot.sinceMs, System.currentTimeMillis())
        tile.label = view.label
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            tile.subtitle = view.subtitle
        }
        tile.state = if (view.active) Tile.STATE_ACTIVE else Tile.STATE_INACTIVE
        tile.updateTile()
    }

    @SuppressLint("StartActivityAndCollapseDeprecated")
    override fun onClick() {
        super.onClick()
        val intent = Intent(this, MainActivity::class.java)
            .setAction(MainActivity.ACTION_SWITCH)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_SINGLE_TOP)
        if (Build.VERSION.SDK_INT >= 34) {
            val pi = PendingIntent.getActivity(
                this,
                100,
                intent,
                PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
            )
            startActivityAndCollapse(pi)
        } else {
            @Suppress("DEPRECATION")
            startActivityAndCollapse(intent)
        }
    }
}
