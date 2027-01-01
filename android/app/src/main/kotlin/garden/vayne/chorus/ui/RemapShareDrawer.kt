package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Audience
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.RemapShare
import garden.vayne.chorus.data.ShareApiErrorKind
import garden.vayne.chorus.data.ShareApiResult
import garden.vayne.chorus.data.ShareItem
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.launch

private data class ShareNotice(val kind: ShareApiErrorKind, val message: String)

/**
 * Bottom drawer for "Share this remap" (I3x A13, M5; D-124): exact five explanation lines,
 * single-choice audience picker (buckets are sent as a single-element list), Save, Stop sharing
 * confirmation drawer, and offline / no-answer recovery keeping Stop in reach.
 */
@Composable
internal fun RemapShareDrawer(
    chorus: Chorus,
    model: Model,
    remapId: String,
    fromName: String,
    toName: String,
    item: ShareItem,
    online: Boolean,
    onUpdated: (ShareItem, String?) -> Unit,
    onClose: () -> Unit,
) {
    val p = LocalChorusPalette.current
    val scope = rememberCoroutineScope()
    var current by remember(remapId) { mutableStateOf(item) }
    var audience by remember(remapId) {
        mutableStateOf(
            item.audience?.takeIf { it.mode != "private" } ?: Audience("friends"),
        )
    }
    var pickingAudience by remember { mutableStateOf(false) }
    var confirmStop by remember { mutableStateOf(false) }
    var busy by remember { mutableStateOf<String?>(null) }
    var notice by remember { mutableStateOf<ShareNotice?>(null) }
    var saved by remember { mutableStateOf(false) }

    val bucketNames = remember(model.sharingBuckets) { model.sharingBuckets.toMap() }
    val lines = remember(fromName, toName) { RemapShare.shareFiveLines(fromName, toName) }
    val pickedLabel = audience.label(bucketNames)
    // A failed follow-up cannot tell us whether an earlier write reached the server.
    var canStop by remember(remapId) { mutableStateOf(RemapShare.canStop(item, null)) }
    fun report(error: ShareNotice?) {
        canStop = RemapShare.canStop(current, error?.kind, canStop)
        notice = error
    }
    val showReadersNone = current.state == "on" && current.readers == "none"

    fun save() {
        val dev = chorus.device
        if (dev == null || !online) {
            saved = false
            report(ShareNotice(ShareApiErrorKind.Offline, RemapShare.OFFLINE_SHARE))
            return
        }
        busy = "save"
        saved = false
        notice = null
        scope.launch {
            val res = RemapShare.put(dev, remapId, current.expect, audience, online = true)
            busy = null
            when (res) {
                is ShareApiResult.Ok -> {
                    current = res.data
                    res.data.audience?.takeIf { it.mode != "private" }?.let { audience = it }
                    report(null)
                    saved = true
                    onUpdated(res.data, RemapShare.SAVED)
                }
                is ShareApiResult.Err -> {
                    if (res.kind == ShareApiErrorKind.Conflict && res.item != null) {
                        current = res.item
                        res.item.audience?.takeIf { it.mode != "private" }?.let { audience = it }
                        onUpdated(res.item, null)
                    }
                    report(ShareNotice(res.kind, res.message))
                }
            }
        }
    }

    fun checkAgain() {
        val dev = chorus.device
        if (dev == null || !online) {
            report(ShareNotice(ShareApiErrorKind.Offline, RemapShare.OFFLINE_SHARE))
            return
        }
        busy = "check"
        scope.launch {
            val res = RemapShare.fetch(dev, online = true)
            busy = null
            when (res) {
                is ShareApiResult.Ok -> {
                    val found = res.data.items.firstOrNull { it.remapId == remapId }
                    if (found != null) {
                        current = found
                        found.audience?.takeIf { it.mode != "private" }?.let { audience = it }
                        report(null)
                        onUpdated(found, null)
                    } else {
                        report(ShareNotice(ShareApiErrorKind.NoAnswer, RemapShare.NO_ANSWER))
                    }
                }
                is ShareApiResult.Err -> {
                    report(ShareNotice(res.kind, res.message))
                }
            }
        }
    }

    fun stop() {
        val dev = chorus.device
        if (dev == null || !online) {
            confirmStop = false
            saved = false
            report(ShareNotice(ShareApiErrorKind.Offline, RemapShare.offlineStopNote(toName)))
            return
        }
        busy = "stop"
        saved = false
        scope.launch {
            val res = RemapShare.delete(dev, remapId, toName, online = true)
            busy = null
            confirmStop = false
            when (res) {
                is ShareApiResult.Ok -> {
                    current = res.data
                    notice = null
                    onUpdated(res.data, RemapShare.STOPPED)
                    onClose()
                }
                is ShareApiResult.Err -> {
                    report(ShareNotice(res.kind, res.message))
                }
            }
        }
    }

    Drawer(
        onDismiss = { if (busy == null) onClose() },
        title = RemapShare.SHEET_TITLE,
        dismissible = busy == null,
        footer = {
            DrawerButton(
                RemapShare.SAVE_BUTTON,
                onClick = ::save,
                enabled = busy == null && (current.canShare || current.state == "on"),
                busy = busy == "save",
            )
            if (canStop) {
                DrawerButton(
                    RemapShare.STOP_CONFIRM,
                    onClick = { confirmStop = true },
                    kind = ButtonKind.Danger,
                    enabled = busy != "stop",
                )
            }
        },
    ) {
        Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
            lines.forEachIndexed { idx, line ->
                Row(
                    Modifier.fillMaxWidth().padding(horizontal = 4.dp),
                    horizontalArrangement = Arrangement.spacedBy(8.dp),
                ) {
                    Text("${idx + 1}.", color = p.ink3, fontSize = 14.sp, lineHeight = 20.sp)
                    Text(line, color = p.ink, fontSize = 14.sp, lineHeight = 20.sp, modifier = Modifier.weight(1f))
                }
            }
        }

        SectionLabel(RemapShare.AUDIENCE_LABEL)
        FormCard {
            val chosen = if (busy == null) { { pickingAudience = true } } else { {} }
            RemapOption(pickedLabel, on = true, choose = chosen)
        }

        if (saved) FormNote(RemapShare.SAVED)
        if (showReadersNone) FormNote(RemapShare.readersNoneNote(fromName, toName), warning = true)
        if (!current.canShare && current.reason != null && notice == null) {
            Text(current.reason.orEmpty(), color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
        }
        notice?.let { n ->
            FormNote(n.message, warning = true)
            if (n.kind == ShareApiErrorKind.NoAnswer || (canStop && current.state == "off")) {
                DrawerButton(
                    RemapShare.CHECK_AGAIN,
                    onClick = ::checkAgain,
                    kind = ButtonKind.Neutral,
                    enabled = busy == null,
                    busy = busy == "check",
                )
            }
        }
    }

    if (pickingAudience) {
        MenuDrawer(true, { pickingAudience = false }, RemapShare.AUDIENCE_LABEL) {
            for (b in model.privacyBuckets) {
                MenuRow(
                    b.name,
                    selected = audience.mode == "buckets" && audience.buckets == listOf(b.id),
                    leading = { BucketTile(b.icon, b.color, 22.dp) },
                ) {
                    audience = Audience("buckets", listOf(b.id))
                    pickingAudience = false
                }
            }
            MenuRow("Friends", R.drawable.ic_users, selected = audience.mode == "friends") {
                audience = Audience("friends")
                pickingAudience = false
            }
            MenuRow("Followers", R.drawable.ic_users, selected = audience.mode == "followers") {
                audience = Audience("followers")
                pickingAudience = false
            }
            MenuRow("Following", R.drawable.ic_users, selected = audience.mode == "following") {
                audience = Audience("following")
                pickingAudience = false
            }
            MenuRow("Everyone here", R.drawable.ic_globe, selected = audience.mode == "server") {
                audience = Audience("server")
                pickingAudience = false
            }
        }
    }

    if (confirmStop) {
        ConfirmDrawer(
            title = RemapShare.STOP_TITLE,
            message = RemapShare.stopBody(fromName, toName),
            confirm = RemapShare.STOP_CONFIRM,
            onConfirm = ::stop,
            onDismiss = { confirmStop = false },
            danger = true,
            cancel = RemapShare.STOP_CANCEL,
            busy = busy == "stop",
        )
    }
}
