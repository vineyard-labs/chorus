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
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Audience
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.RemapShare
import garden.vayne.chorus.data.RemapSharePage
import garden.vayne.chorus.data.ShareNames
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.launch

/**
 * Bottom drawer for "Share this remap" (I3x A13, M5; D-124): exact five explanation lines,
 * single-choice audience picker (buckets are sent as a single-element list), Save, Stop sharing
 * confirmation drawer, and offline / no-answer recovery keeping Stop in reach. What it knows lives in
 * the page's [RemapSharePage], so closing and reopening it loses nothing; [scope] is the page's too.
 */
@Composable
internal fun RemapShareDrawer(
    model: Model,
    page: RemapSharePage,
    scope: CoroutineScope,
    remapId: String,
    names: ShareNames,
    onToast: (String) -> Unit,
    onClose: () -> Unit,
) {
    val p = LocalChorusPalette.current
    val item = page.item(remapId)
    val shared = item?.audience?.takeIf { it.mode != "private" }
    var audience by remember(remapId) { mutableStateOf(shared ?: Audience("friends")) }
    // another revision came (saved, a conflict, a check): show who it is shared with now
    var seen by remember(remapId) { mutableStateOf(item?.expect) }
    if (seen != item?.expect) {
        seen = item?.expect
        shared?.let { audience = it }
    }
    var pickingAudience by remember { mutableStateOf(false) }
    var confirmStop by remember { mutableStateOf(false) }
    var saved by remember { mutableStateOf(false) }
    val busy = page.busy(remapId)
    val canSave = page.canSave(remapId)
    val bucketNames = remember(model.sharingBuckets) { model.sharingBuckets.toMap() }
    val lines = remember(names) { RemapShare.shareFiveLines(names.from, names.to) }

    fun save() {
        saved = false
        scope.launch {
            if (!page.save(remapId, audience, names)) return@launch
            saved = true
            onToast(RemapShare.SAVED)
        }
    }

    Drawer(
        onDismiss = { if (busy == null) onClose() },
        title = RemapShare.SHEET_TITLE,
        dismissible = busy == null,
        footer = {
            if (canSave) {
                DrawerButton(RemapShare.SAVE_BUTTON, onClick = ::save, enabled = busy == null, busy = busy == RemapSharePage.Busy.Save)
            }
            if (page.canStop(remapId)) {
                DrawerButton(
                    RemapShare.STOP_CONFIRM,
                    onClick = { confirmStop = true },
                    kind = ButtonKind.Danger,
                    enabled = busy != RemapSharePage.Busy.Stop,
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
            val chosen = if (busy == null && canSave) { { pickingAudience = true } } else { {} }
            RemapOption(audience.label(bucketNames), on = true, choose = chosen)
        }

        if (saved && item?.state == "on") FormNote(RemapShare.SAVED)
        if (item?.state == "on" && item.readers == "none") {
            FormNote(RemapShare.readersNoneNote(names.from, names.to), warning = true)
        }
        if (item != null && !item.canShare && item.reason != null && page.notice(remapId) == null) {
            Text(item.reason, color = p.ink3, fontSize = 13.sp, lineHeight = 18.sp)
        }
        RemapShareSaid(page, scope, remapId)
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
        RemapShareStop(page, scope, remapId, names, onStopped = { onToast(RemapShare.STOPPED); onClose() }) {
            confirmStop = false
            saved = false
        }
    }
}

/** What the last answer about a share said, with Check again while a write has none (A13). */
@Composable
internal fun RemapShareSaid(page: RemapSharePage, scope: CoroutineScope, remapId: String) {
    val notice = page.notice(remapId) ?: return
    FormNote(notice.message, warning = true)
    if (page.canCheck(remapId)) {
        DrawerButton(
            RemapShare.CHECK_AGAIN,
            onClick = { scope.launch { page.check(remapId) } },
            kind = ButtonKind.Neutral,
            enabled = page.busy(remapId) == null,
            busy = page.busy(remapId) == RemapSharePage.Busy.Check,
        )
    }
}

/** "Stop sharing?" (A13), asked the same way from the drawer and from "Other shared remaps". */
@Composable
internal fun RemapShareStop(
    page: RemapSharePage, scope: CoroutineScope, remapId: String, names: ShareNames, onStopped: () -> Unit, onClose: () -> Unit,
) {
    ConfirmDrawer(
        title = RemapShare.STOP_TITLE,
        message = RemapShare.stopBody(names.from, names.to),
        confirm = RemapShare.STOP_CONFIRM,
        onConfirm = {
            scope.launch {
                val stopped = page.stop(remapId, names)
                onClose()
                if (stopped) onStopped()
            }
        },
        onDismiss = onClose,
        danger = true,
        cancel = RemapShare.STOP_CANCEL,
        busy = page.busy(remapId) == RemapSharePage.Busy.Stop,
    )
}
