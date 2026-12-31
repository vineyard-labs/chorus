package garden.vayne.chorus.ui

import android.graphics.Bitmap
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Blobs
import garden.vayne.chorus.data.ChatAttachment
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Pure layout rules for journal photo grids, kept out of Compose for JVM tests. */
internal object JournalMediaLayout {
    const val MIN_SINGLE_ASPECT = 0.75f
    const val MAX_SINGLE_ASPECT = 2.0f
    const val DEFAULT_SINGLE_ASPECT = 4f / 3f

    fun singlePhotoAspectRatio(width: Int?, height: Int?): Float {
        if (width == null || height == null || width <= 0 || height <= 0) return DEFAULT_SINGLE_ASPECT
        return (width.toFloat() / height.toFloat()).coerceIn(MIN_SINGLE_ASPECT, MAX_SINGLE_ASPECT)
    }
}

/** A post's attachments: a single image keeps its natural aspect ratio (clamped to 0.75..2.0);
 * 2-4+ images share one rounded 16:9 grid (2 side by side, 3 a large left tile with two stacked,
 * 4 a 2×2, more show "+N" on the last), 2 dp apart; any other file keeps its attachment view below.
 * An opened post ([full]) shows each photo whole instead, uncropped. [who]/[at] caption the
 * full-screen viewer. */
@Composable
internal fun JournalMedia(attachments: List<ChatAttachment>, chorus: Chorus, who: String = "", at: Long = 0L, full: Boolean = false) {
    val images = attachments.filter { it.mime.startsWith("image/") }
    if (images.isNotEmpty()) {
        if (full) {
            var viewingIndex by remember(images) { mutableStateOf<Int?>(null) }
            var altDescription by remember(images) { mutableStateOf<String?>(null) }
            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                images.forEachIndexed { index, image ->
                    WholeImage(image, chorus, onOpen = { viewingIndex = index }, onShowAlt = { altDescription = it })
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
            altDescription?.let { desc -> AltDescriptionDrawer(desc) { altDescription = null } }
        } else {
            MediaGrid(images, chorus, who, at)
        }
    }
    for (file in attachments) if (!file.mime.startsWith("image/")) ChatAttachmentView(file, chorus, who, at)
}

@Composable
private fun MediaGrid(images: List<ChatAttachment>, chorus: Chorus, who: String, at: Long) {
    val shown = images.take(4)
    val more = images.size - shown.size
    var viewingIndex by remember(images) { mutableStateOf<Int?>(null) }
    var altDescription by remember(images) { mutableStateOf<String?>(null) }
    val gap = 2.dp

    if (shown.size == 1) {
        val single = shown[0]
        var singleAspect by remember(single.id) { mutableStateOf(JournalMediaLayout.DEFAULT_SINGLE_ASPECT) }
        Box(Modifier.fillMaxWidth().aspectRatio(singleAspect).clip(RoundedCornerShape(12.dp))) {
            MediaTile(
                a = single,
                chorus = chorus,
                modifier = Modifier.fillMaxSize(),
                more = 0,
                onBitmapLoaded = { bmp ->
                    singleAspect = JournalMediaLayout.singlePhotoAspectRatio(bmp?.width, bmp?.height)
                },
                onShowAlt = { altDescription = it },
                onOpen = { viewingIndex = 0 },
            )
        }
    } else {
        @Composable
        fun Tile(index: Int, modifier: Modifier) =
            MediaTile(
                a = shown[index],
                chorus = chorus,
                modifier = modifier,
                more = if (index == 3) more else 0,
                onShowAlt = { altDescription = it },
                onOpen = { viewingIndex = index },
            )
        Box(Modifier.fillMaxWidth().aspectRatio(16f / 9f).clip(RoundedCornerShape(12.dp))) {
            when (shown.size) {
                2 -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                    Tile(0, Modifier.weight(1f).fillMaxHeight())
                    Tile(1, Modifier.weight(1f).fillMaxHeight())
                }
                3 -> Row(Modifier.fillMaxSize(), horizontalArrangement = Arrangement.spacedBy(gap)) {
                    Tile(0, Modifier.weight(1f).fillMaxHeight())
                    Column(Modifier.weight(1f).fillMaxHeight(), verticalArrangement = Arrangement.spacedBy(gap)) {
                        Tile(1, Modifier.weight(1f).fillMaxWidth())
                        Tile(2, Modifier.weight(1f).fillMaxWidth())
                    }
                }
                else -> Column(Modifier.fillMaxSize(), verticalArrangement = Arrangement.spacedBy(gap)) {
                    for (row in 0..1) Row(Modifier.weight(1f).fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(gap)) {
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
    altDescription?.let { desc -> AltDescriptionDrawer(desc) { altDescription = null } }
}

/** One photo at its own shape, full width unless that would make it taller than most of the screen
 * (then as tall as allowed), so all of it shows. Spoilers stay covered until tapped. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun WholeImage(a: ChatAttachment, chorus: Chorus, onOpen: () -> Unit, onShowAlt: (String) -> Unit) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    var covered by rememberSaveable(a.id) { mutableStateOf(a.spoiler) }
    val bitmap by produceState<Bitmap?>(null, a.blobHash, chorus.device?.session, covered) {
        value = if (covered) null else withContext(Dispatchers.IO) {
            Blobs.image(ctx.applicationContext, a.blobHash, chorus.device, maxPx = 2048)
                ?: a.thumbHash?.let { Blobs.image(ctx.applicationContext, it, chorus.device) }
        }
    }
    val image = bitmap
    val tallest = androidx.compose.ui.platform.LocalConfiguration.current.screenHeightDp.dp * .7f
    BoxWithConstraints(Modifier.fillMaxWidth()) {
        val ratio = image?.let { it.width.toFloat() / it.height.coerceAtLeast(1) }?.coerceIn(.2f, 5f)
            ?: JournalMediaLayout.DEFAULT_SINGLE_ASPECT
        val height = minOf(maxWidth / ratio, tallest)
        val width = minOf(maxWidth, height * ratio)
        Box(Modifier.size(width, height).clip(RoundedCornerShape(12.dp)).background(p.surface3).combinedClickable(
            onClickLabel = if (covered) "Reveal spoiler image" else "Open photo",
            onClick = { if (covered) covered = false else if (image != null) onOpen() },
            onLongClick = if (a.spoiler && !covered) ({ covered = true }) else null,
            onLongClickLabel = "Hide image").semantics { contentDescription = if (covered) "Spoiler image" else a.altText.ifBlank { a.filename } },
            contentAlignment = Alignment.Center) {
            when {
                covered -> Text("Spoiler · tap to reveal", color = p.ink2, style = MaterialTheme.typography.labelMedium,
                    modifier = Modifier.padding(8.dp))
                image == null -> Text("Loading, or unavailable offline.", color = p.ink3, style = MaterialTheme.typography.bodySmall,
                    modifier = Modifier.padding(8.dp))
                else -> Image(image.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Fit)
            }
            if (!covered && a.altText.isNotBlank()) {
                AltPillBadge(Modifier.align(Alignment.BottomStart).padding(8.dp)) { onShowAlt(a.altText) }
            }
        }
    }
}

/** One photo cell outside a post's own grid (the profile's Media tab), opening the full-screen viewer. */
@Composable
internal fun MediaThumb(a: ChatAttachment, chorus: Chorus, modifier: Modifier, who: String, at: Long) {
    var viewing by remember { mutableStateOf(false) }
    var altDescription by remember(a.id) { mutableStateOf<String?>(null) }
    MediaTile(a, chorus, modifier, 0, onShowAlt = { altDescription = it }) { viewing = true }
    if (viewing) MediaViewer(a, chorus, who, at, null, onClose = { viewing = false })
    altDescription?.let { desc -> AltDescriptionDrawer(desc) { altDescription = null } }
}

/** One image cell. A spoiler stays covered (and undecoded) until tapped; long-press covers it again. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun MediaTile(
    a: ChatAttachment,
    chorus: Chorus,
    modifier: Modifier,
    more: Int,
    onBitmapLoaded: ((Bitmap?) -> Unit)? = null,
    onShowAlt: ((String) -> Unit)? = null,
    onOpen: () -> Unit,
) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    var covered by rememberSaveable(a.id) { mutableStateOf(a.spoiler) }
    val hash = a.thumbHash ?: a.blobHash
    val bitmap by produceState<Bitmap?>(null, hash, chorus.device?.session, covered) {
        value = if (covered) null else withContext(Dispatchers.IO) { Blobs.image(ctx.applicationContext, hash, chorus.device) }
    }
    LaunchedEffect(bitmap, covered) {
        if (!covered) onBitmapLoaded?.invoke(bitmap)
    }
    val description = a.altText.ifBlank { a.filename }
    Box(modifier.background(p.surface3).combinedClickable(
        onClickLabel = if (covered) "Reveal spoiler image" else "Open photo",
        onClick = { if (covered) covered = false else onOpen() },
        onLongClick = if (a.spoiler && !covered) ({ covered = true }) else null,
        onLongClickLabel = "Hide image").semantics { contentDescription = if (covered) "Spoiler image" else description },
        contentAlignment = Alignment.Center) {
        val image = bitmap
        when {
            covered -> Text("Spoiler · tap to reveal", color = p.ink2, style = MaterialTheme.typography.labelMedium,
                modifier = Modifier.padding(8.dp))
            image == null -> Text("Loading, or unavailable offline.", color = p.ink3, style = MaterialTheme.typography.bodySmall,
                modifier = Modifier.padding(8.dp))
            else -> Image(image.asImageBitmap(), null, Modifier.fillMaxSize(), contentScale = ContentScale.Crop)
        }
        if (more > 0 && !covered) Box(Modifier.fillMaxSize().background(Color.Black.copy(alpha = .5f)),
            contentAlignment = Alignment.Center) {
            Text("+$more", color = Color.White, style = MaterialTheme.typography.titleMedium)
        }
        if (!covered && a.altText.isNotBlank() && onShowAlt != null) {
            AltPillBadge(Modifier.align(Alignment.BottomStart).padding(6.dp)) { onShowAlt(a.altText) }
        }
    }
}

@Composable
private fun AltPillBadge(modifier: Modifier = Modifier, onClick: () -> Unit) {
    Box(
        modifier
            .clip(RoundedCornerShape(6.dp))
            .background(Color.Black.copy(alpha = 0.76f))
            .clickable(role = Role.Button, onClickLabel = "Read image description", onClick = onClick)
            .padding(horizontal = 7.dp, vertical = 3.dp)
            .semantics { contentDescription = "ALT image description" },
        contentAlignment = Alignment.Center,
    ) {
        Text("ALT", color = Color.White, fontSize = 11.sp, lineHeight = 14.sp, fontWeight = FontWeight.Bold)
    }
}

@Composable
private fun AltDescriptionDrawer(description: String, onDismiss: () -> Unit) {
    val p = LocalChorusPalette.current
    Drawer(onDismiss = onDismiss, title = "Image description") {
        Text(description, color = p.ink, style = MaterialTheme.typography.bodyMedium)
    }
}
