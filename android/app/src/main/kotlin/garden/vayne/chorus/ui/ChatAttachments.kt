package garden.vayne.chorus.ui

import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.Intent
import android.graphics.Bitmap
import android.net.Uri
import android.os.Build
import android.provider.OpenableColumns
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentSize
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.produceState
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.content.FileProvider
import garden.vayne.chorus.data.Blobs
import garden.vayne.chorus.data.ChatAttachment
import garden.vayne.chorus.data.ChatLibrary
import garden.vayne.chorus.data.ChatManage
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.UploadWork
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import org.json.JSONObject

// Attachments in chat: showing one or an album, opening it elsewhere, and staging picked files.

/** Pure attachment grouping helpers for chat bubbles, kept out of Compose for JVM tests. */
internal object ChatAttachmentLayout {
    data class Partition(val images: List<ChatAttachment>, val others: List<ChatAttachment>)

    fun isImage(attachment: ChatAttachment): Boolean = attachment.mime.startsWith("image/")

    fun isVideo(attachment: ChatAttachment): Boolean = attachment.mime.startsWith("video/")

    fun partition(attachments: List<ChatAttachment>): Partition {
        val images = attachments.filter(::isImage)
        val others = attachments.filterNot(::isImage)
        return Partition(images, others)
    }

    fun albumTileCount(imageCount: Int): Int = imageCount.coerceIn(0, 4)

    fun albumOverflow(imageCount: Int): Int = (imageCount - 4).coerceAtLeast(0)
}

/** Render all attachments of a message: 2+ images form a Telegram-style mosaic album; videos and files sit below. */
@Composable
internal fun ChatAttachmentList(attachments: List<ChatAttachment>, chorus: Chorus, who: String = "", at: Long = 0L) {
    if (attachments.isEmpty()) return
    val (images, others) = remember(attachments) { ChatAttachmentLayout.partition(attachments) }
    Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
        when (images.size) {
            0 -> Unit
            1 -> ChatAttachmentView(images[0], chorus, who, at)
            else -> ChatPhotoAlbum(images, chorus, who, at)
        }
        for (other in others) ChatAttachmentView(other, chorus, who, at)
    }
}

/** Telegram-style 2 / 3 / 4+ photo mosaic grid inside a chat bubble, with "+N" on the 4th tile if >4. */
@Composable
internal fun ChatPhotoAlbum(images: List<ChatAttachment>, chorus: Chorus, who: String = "", at: Long = 0L) {
    if (images.isEmpty()) return
    if (images.size == 1) {
        ChatAttachmentView(images[0], chorus, who, at)
        return
    }
    val shown = images.take(4)
    val overflow = ChatAttachmentLayout.albumOverflow(images.size)
    var viewingIndex by remember(images) { mutableStateOf<Int?>(null) }
    val gap = 2.dp
    val aspect = when (shown.size) {
        2 -> 16f / 10f
        3 -> 4f / 3f
        else -> 1f
    }

    @Composable
    fun Tile(index: Int, modifier: Modifier) {
        ChatAlbumTile(
            attachment = shown[index],
            chorus = chorus,
            modifier = modifier,
            more = if (index == 3) overflow else 0,
            onOpen = { viewingIndex = index },
        )
    }

    Box(Modifier.fillMaxWidth().aspectRatio(aspect).clip(RoundedCornerShape(12.dp))) {
        when (shown.size) {
            2 -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                Tile(0, Modifier.weight(1f).fillMaxHeight())
                Tile(1, Modifier.weight(1f).fillMaxHeight())
            }
            3 -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                Tile(0, Modifier.weight(1.25f).fillMaxHeight())
                Column(Modifier.weight(1f).fillMaxHeight(), verticalArrangement = Arrangement.spacedBy(gap)) {
                    Tile(1, Modifier.weight(1f).fillMaxWidth())
                    Tile(2, Modifier.weight(1f).fillMaxWidth())
                }
            }
            else -> Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(gap)) {
                for (row in 0..1) {
                    Row(Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                        Tile(row * 2, Modifier.weight(1f).fillMaxHeight())
                        Tile(row * 2 + 1, Modifier.weight(1f).fillMaxHeight())
                    }
                }
            }
        }
    }

    viewingIndex?.let { start ->
        MediaViewer(
            items = images.map { MediaViewerItem(it, who, at) },
            chorus = chorus,
            initialIndex = start,
            onClose = { viewingIndex = null },
        )
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun ChatAlbumTile(
    attachment: ChatAttachment,
    chorus: Chorus,
    modifier: Modifier,
    more: Int,
    onOpen: () -> Unit,
) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    val device = chorus.device
    var opened by rememberSaveable(attachment.id) { mutableStateOf(false) }
    val covered = attachment.spoiler && !opened
    val hash = attachment.thumbHash ?: attachment.blobHash
    val bitmap by produceState<Bitmap?>(null, hash, device?.session) {
        value = withContext(Dispatchers.IO) { Blobs.image(ctx.applicationContext, hash, device, maxPx = 480) }
    }
    Box(
        modifier.background(p.surface3).combinedClickable(
            onClickLabel = if (covered) "Reveal spoiler image" else "Open photo",
            onClick = { if (covered) opened = true else onOpen() },
            onLongClick = if (attachment.spoiler && opened) ({ opened = false }) else null,
            onLongClickLabel = "Hide image",
        ).semantics {
            contentDescription = if (covered) "Spoiler image" else attachment.altText.ifBlank { attachment.filename }
        },
        contentAlignment = Alignment.Center,
    ) {
        val shown = bitmap
        if (shown != null) {
            Image(
                bitmap = shown.asImageBitmap(),
                contentDescription = null,
                contentScale = ContentScale.Crop,
                modifier = Modifier.fillMaxSize().then(if (covered) Modifier.blur(10.dp) else Modifier),
            )
        } else {
            ChatIcon(R.drawable.ic_image, tint = p.ink3)
        }
        if (covered) {
            SpoilerThumbnailOverlay(compact = true)
        } else if (more > 0) {
            Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = 0.52f)), contentAlignment = Alignment.Center) {
                Text("+$more", color = Color.White, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
            }
        }
    }
}

@Composable
internal fun SpoilerThumbnailOverlay(compact: Boolean = false) {
    // Modifier.blur requires API 31+; on API 29-30 a denser scrim still keeps the spoiler hidden.
    val scrimAlpha = if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) 0.45f else 0.78f
    Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = scrimAlpha)), contentAlignment = Alignment.Center) {
        Row(
            Modifier.clip(RoundedCornerShape(999.dp))
                .background(Color.Black.copy(alpha = 0.68f))
                .padding(horizontal = if (compact) 8.dp else 12.dp, vertical = if (compact) 4.dp else 6.dp),
            horizontalArrangement = Arrangement.spacedBy(6.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ChatIcon(R.drawable.ic_eye_off, tint = Color.White)
            Text(
                if (compact) "Spoiler" else "Spoiler · Tap to reveal",
                color = Color.White,
                fontSize = if (compact) 11.sp else 12.sp,
                lineHeight = 16.sp,
                fontWeight = FontWeight.Medium,
                maxLines = 1,
            )
        }
    }
}

@OptIn(ExperimentalFoundationApi::class)
@Composable
internal fun ChatAttachmentView(attachment: ChatAttachment, chorus: Chorus, who: String = "", at: Long = 0L) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    val device = chorus.device
    val image = ChatAttachmentLayout.isImage(attachment)
    val video = ChatAttachmentLayout.isVideo(attachment)
    val scope = rememberCoroutineScope()
    var opening by remember(attachment.id) { mutableStateOf(false) }
    var openError by remember(attachment.id) { mutableStateOf<String?>(null) }
    var opened by rememberSaveable(attachment.id) { mutableStateOf(false) }
    var viewing by remember(attachment.id) { mutableStateOf(false) }
    val covered = attachment.spoiler && !opened

    // photos sit in the bubble (F5.2); spoilers render as blurred thumbnails with a dark scrim + pill
    if (image) {
        val hash = attachment.thumbHash ?: attachment.blobHash
        val bitmap by produceState<Bitmap?>(null, hash, device?.session) {
            value = withContext(Dispatchers.IO) { Blobs.image(ctx.applicationContext, hash, device) }
        }
        val shown = bitmap
        val ratio = shown?.let { (it.width.toFloat() / it.height.coerceAtLeast(1)).coerceIn(0.75f, 2.5f) } ?: (4f / 3f)
        Box(
            Modifier.fillMaxWidth()
                .aspectRatio(ratio)
                .clip(RoundedCornerShape(12.dp))
                .background(p.surface3)
                .combinedClickable(
                    onClickLabel = if (covered) "Reveal spoiler image" else "Open photo",
                    onClick = { if (covered) opened = true else viewing = true },
                    onLongClick = if (attachment.spoiler && opened) ({ opened = false }) else null,
                    onLongClickLabel = "Hide image",
                )
                .semantics {
                    contentDescription = if (covered) "Spoiler image" else attachment.altText.ifBlank { attachment.filename }
                },
            contentAlignment = Alignment.Center,
        ) {
            if (shown == null) {
                Text(
                    if (covered) "Spoiler" else "Loading image, or unavailable offline.",
                    color = p.ink3,
                    fontSize = 12.sp,
                    lineHeight = 16.sp,
                    modifier = Modifier.padding(24.dp),
                )
            } else {
                Image(
                    bitmap = shown.asImageBitmap(),
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize().then(if (covered) Modifier.blur(10.dp) else Modifier),
                )
            }
            if (covered) SpoilerThumbnailOverlay(compact = false)
        }
        if (!covered && attachment.altText.isNotBlank()) Text(attachment.altText, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        if (attachment.spoiler && opened) Text("Hide image", color = p.accent, fontSize = 12.sp, lineHeight = 16.sp,
            modifier = Modifier.clickable { opened = false }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart))
        if (viewing) MediaViewer(attachment, chorus, who, at, null, onClose = { viewing = false })
        return
    }

    // video attachments show a preview card with a play badge + filename/size instead of a generic file row
    if (video) {
        val thumb by produceState<Bitmap?>(null, attachment.id, device?.session) {
            value = loadVideoThumbnail(ctx, attachment, chorus, allowDownload = false)
        }
        Box(
            Modifier.fillMaxWidth()
                .aspectRatio(16f / 9f)
                .clip(RoundedCornerShape(12.dp))
                .background(p.surface3)
                .combinedClickable(
                    onClickLabel = if (covered) "Reveal spoiler video" else "Play video",
                    onClick = { if (covered) opened = true else viewing = true },
                    onLongClick = if (attachment.spoiler && opened) ({ opened = false }) else null,
                    onLongClickLabel = "Hide video",
                )
                .semantics {
                    contentDescription = if (covered) "Spoiler video" else attachment.altText.ifBlank { attachment.filename }
                },
            contentAlignment = Alignment.Center,
        ) {
            val shownThumb = thumb
            if (shownThumb != null) {
                Image(
                    bitmap = shownThumb.asImageBitmap(),
                    contentDescription = null,
                    contentScale = ContentScale.Crop,
                    modifier = Modifier.fillMaxSize().then(if (covered) Modifier.blur(10.dp) else Modifier),
                )
            } else {
                Box(Modifier.fillMaxSize().background(Color(0xFF1A1D22)))
            }
            if (covered) {
                SpoilerThumbnailOverlay(compact = false)
            } else {
                Box(
                    Modifier.size(52.dp).clip(CircleShape).background(Color.Black.copy(alpha = 0.65f)),
                    contentAlignment = Alignment.Center,
                ) {
                    Text("▶", color = Color.White, fontSize = 22.sp)
                }
                Row(
                    Modifier.align(Alignment.BottomStart)
                        .fillMaxWidth()
                        .background(Color.Black.copy(alpha = 0.58f))
                        .padding(horizontal = 10.dp, vertical = 6.dp),
                    horizontalArrangement = Arrangement.SpaceBetween,
                    verticalAlignment = Alignment.CenterVertically,
                ) {
                    Text(
                        attachment.filename,
                        color = Color.White,
                        fontSize = 12.sp,
                        lineHeight = 16.sp,
                        maxLines = 1,
                        overflow = TextOverflow.Ellipsis,
                        modifier = Modifier.weight(1f).padding(end = 8.dp),
                    )
                    Text(
                        ChatLibrary.size(attachment.size),
                        color = Color.White.copy(alpha = 0.8f),
                        fontSize = 11.sp,
                        lineHeight = 14.sp,
                        maxLines = 1,
                    )
                }
            }
        }
        if (!covered && attachment.altText.isNotBlank()) Text(attachment.altText, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        if (attachment.spoiler && opened) Text("Hide video", color = p.accent, fontSize = 12.sp, lineHeight = 16.sp,
            modifier = Modifier.clickable { opened = false }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart))
        if (viewing) MediaViewer(attachment, chorus, who, at, null, onClose = { viewing = false })
        return
    }

    if (covered) {
        Row(
            Modifier.fillMaxWidth()
                .background(p.surface3, RoundedCornerShape(10.dp))
                .clickable(onClickLabel = "Reveal spoiler attachment") { opened = true }
                .heightIn(min = 48.dp)
                .padding(horizontal = 12.dp, vertical = 8.dp),
            horizontalArrangement = Arrangement.spacedBy(8.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            ChatIcon(R.drawable.ic_eye_off, tint = p.accent)
            Text("Spoiler · Tap to reveal", color = p.accent, fontSize = 13.sp, lineHeight = 18.sp)
        }
        return
    }

    Row(Modifier.fillMaxWidth().background(p.surface3, RoundedCornerShape(10.dp)).clickable(enabled = !opening, onClickLabel = "Open file") {
        opening = true
        openError = null
        scope.launch {
            openError = openAttachment(ctx, chorus, attachment)
            opening = false
        }
    }.heightIn(min = 56.dp).padding(horizontal = 12.dp, vertical = 8.dp),
        horizontalArrangement = Arrangement.spacedBy(10.dp), verticalAlignment = Alignment.CenterVertically) {
        ChatIcon(R.drawable.ic_file, tint = p.accent)
        Column(Modifier.weight(1f)) {
            Text(attachment.filename, color = p.ink, fontSize = 14.sp, lineHeight = 20.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
            Text(if (opening) "Opening…" else ChatLibrary.size(attachment.size), color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
        }
    }
    if (attachment.altText.isNotBlank()) Text(attachment.altText, color = p.ink3, fontSize = 12.sp, lineHeight = 16.sp)
    if (openError != null) Text(openError.orEmpty(), color = p.danger, fontSize = 12.sp, lineHeight = 16.sp)
    if (attachment.spoiler) {
        Text("Hide attachment", color = p.accent, fontSize = 12.sp, lineHeight = 16.sp,
            modifier = Modifier.clickable { opened = false }.heightIn(min = 48.dp).wrapContentSize(Alignment.CenterStart))
    }
}

/** Fetch (or reuse) an attachment and hand it to another app: an error to show, or null once it opened. */
internal suspend fun openAttachment(ctx: android.content.Context, chorus: Chorus, attachment: ChatAttachment): String? {
    val file = withContext(Dispatchers.IO) { Blobs.file(ctx.applicationContext, attachment.blobHash, chorus.device) }
        ?: return "File unavailable offline or download failed."
    return try {
        val uri = FileProvider.getUriForFile(ctx, "${ctx.packageName}.files", file)
        val intent = Intent(Intent.ACTION_VIEW).apply {
            setDataAndType(uri, attachment.mime.ifBlank { "application/octet-stream" })
            clipData = ClipData.newUri(ctx.contentResolver, attachment.filename, uri)
            addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION)
        }
        ctx.startActivity(Intent.createChooser(intent, "Open ${attachment.filename}"))
        null
    } catch (_: ActivityNotFoundException) { "No app can open this file type."
    } catch (_: SecurityException) { "Could not share this file."
    } catch (_: IllegalArgumentException) { "Could not share this file." }
}

/** A file picked for the next message: named and described, not yet copied. */
internal data class PendingAttachment(val uri: Uri, val name: String, val mime: String, val alt: String = "", val spoiler: Boolean = false) {
    companion object {
        fun of(ctx: android.content.Context, uri: Uri): PendingAttachment {
            val name = ctx.contentResolver.query(uri, arrayOf(OpenableColumns.DISPLAY_NAME), null, null, null)?.use { c ->
                if (c.moveToFirst()) c.getString(0) else null
            } ?: uri.lastPathSegment ?: "file"
            return PendingAttachment(uri, name, ctx.contentResolver.getType(uri) ?: "application/octet-stream")
        }
    }
}

internal data class StagedAttachment(
    val source: PendingAttachment,
    val hash: String,
    val mime: String,
    val size: Long,
    val thumbHash: String?,
)

internal suspend fun stageAttachment(chorus: Chorus, ctx: android.content.Context, a: PendingAttachment): StagedAttachment {
    val account = chorus.device?.accountId ?: throw IllegalStateException("Not signed in.")
    val staged = withContext(Dispatchers.IO) {
        val input = ctx.contentResolver.openInputStream(a.uri) ?: throw IllegalStateException("Can't read ${a.name}.")
        Blobs.stage(ctx, input, a.mime, account)
    }
    val thumb = if (a.mime.startsWith("image/")) withContext(Dispatchers.IO) {
        Blobs.pendingFile(ctx, staged.hash)?.let { Blobs.thumbnail(ctx, it, account) }
    } else null
    return StagedAttachment(a, staged.hash, staged.mime, staged.size, thumb?.hash)
}

internal fun stagedAttachmentOp(staged: StagedAttachment, id: String, scope: String, opKind: String = "attachment.create"): ChatManage.QueuedOp {
    val payload = JSONObject().put("blob_hash", staged.hash).put("filename", staged.source.name).put("mime", staged.mime)
        .put("size", staged.size).put("alt_text", staged.source.alt.trim()).put("is_spoiler", staged.source.spoiler)
    if (staged.thumbHash != null) payload.put("thumb_blob_hash", staged.thumbHash)
    return ChatManage.attachmentOp(id, payload, scope, opKind)
}

internal suspend fun createStagedAttachment(
    chorus: Chorus,
    staged: StagedAttachment,
    id: String,
    scope: String? = null,
    opKind: String = "attachment.create",
    expectedEditorOwner: String? = null,
) {
    val account = chorus.device?.accountId ?: throw IllegalStateException("Not signed in.")
    val op = stagedAttachmentOp(staged, id, scope ?: "account:$account", opKind)
    chorus.create(op.kind, op.entityId, op.payload, scope = op.scope, expectedEditorOwner = expectedEditorOwner)
}

/**
 * Copy one picked file into the upload queue (with a thumbnail for images) and record its
 * attachment; the message that lists it is written right after, and [UploadWork] sends the bytes.
 */
internal suspend fun sendAttachment(chorus: Chorus, ctx: android.content.Context, a: PendingAttachment,
    scope: String? = null, opKind: String = "attachment.create", expectedEditorOwner: String? = null): String {
    check(expectedEditorOwner == null || expectedEditorOwner == chorus.editorOwner) { "The account changed. Reopen this draft in its account." }
    val staged = stageAttachment(chorus, ctx, a)
    val id = chorus.newId()
    createStagedAttachment(chorus, staged, id, scope, opKind, expectedEditorOwner)
    return id
}
