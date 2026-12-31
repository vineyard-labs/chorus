package garden.vayne.chorus.ui

import android.graphics.ImageDecoder
import androidx.compose.foundation.Image
import androidx.compose.foundation.background
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyRow
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.blur
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.layout.ContentScale
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext

/** Pure badge-label logic for the journal composer attachment strip, kept out of Compose for JVM tests. */
internal object JournalAttachmentBadges {
    fun altLabel(mime: String, alt: String): String? =
        if (!mime.startsWith("image/")) null else if (alt.isNotBlank()) "ALT" else "+ALT"

    fun cwLabel(spoiler: Boolean): String? = if (spoiler) "CW" else null
}

/** Compact picker previews; only the existing Send path stages/uploads the selected files. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun JournalAttachments(files: List<PendingAttachment>, enabled: Boolean,
    onChange: (Int, PendingAttachment) -> Unit, onRemove: (Int) -> Unit) {
    val p = LocalChorusPalette.current
    var editing by remember { mutableStateOf<PendingAttachment?>(null) }
    LazyRow(
        horizontalArrangement = Arrangement.spacedBy(8.dp),
        contentPadding = PaddingValues(top = 6.dp, end = 6.dp),
        modifier = Modifier.fillMaxWidth(),
    ) {
        itemsIndexed(files, key = { i, file -> "$i:${file.uri}" }) { index, file ->
            val ctx = LocalContext.current
            val preview by produceState<ImageBitmap?>(null, file.uri) {
                value = if (!file.mime.startsWith("image/")) null else withContext(Dispatchers.IO) {
                    runCatching { ImageDecoder.decodeBitmap(ImageDecoder.createSource(ctx.contentResolver, file.uri)) { decoder, info, _ ->
                        decoder.allocator = ImageDecoder.ALLOCATOR_SOFTWARE
                        val scale = minOf(1f, 256f / maxOf(info.size.width, info.size.height))
                        decoder.setTargetSize(maxOf(1, (info.size.width * scale).toInt()), maxOf(1, (info.size.height * scale).toInt()))
                    }.asImageBitmap() }.getOrNull()
                }
            }
            val altLabel = JournalAttachmentBadges.altLabel(file.mime, file.alt)
            val cwLabel = JournalAttachmentBadges.cwLabel(file.spoiler)
            Column(Modifier.width(92.dp)) {
                Box(Modifier.size(90.dp)) {
                    Box(Modifier.size(84.dp).align(Alignment.BottomStart).clip(RoundedCornerShape(12.dp)).background(p.surface2)
                        .clickable(enabled = enabled, onClickLabel = "Attachment details for ${file.name}") { editing = file }) {
                        if (preview != null) Image(
                            preview!!,
                            null,
                            Modifier.fillMaxSize().then(if (file.spoiler) Modifier.blur(10.dp) else Modifier),
                            contentScale = ContentScale.Crop,
                        )
                        else Box(Modifier.fillMaxSize(), contentAlignment = Alignment.Center) { ChatIcon(R.drawable.ic_file) }
                        if (altLabel != null || cwLabel != null) {
                            Row(
                                Modifier.align(Alignment.BottomStart).padding(4.dp),
                                horizontalArrangement = Arrangement.spacedBy(3.dp),
                            ) {
                                altLabel?.let { label ->
                                    AttachmentStripPill(
                                        text = label,
                                        background = if (file.alt.isNotBlank()) p.accent else Color(0xB3000000),
                                    )
                                }
                                cwLabel?.let { label ->
                                    AttachmentStripPill(text = label, background = Color(0xCC000000))
                                }
                            }
                        }
                    }
                    // Compact 24 dp circular × badge in the top-right corner with a padded touch target
                    Box(
                        Modifier.align(Alignment.TopEnd)
                            .offset(x = 4.dp, y = (-4).dp)
                            .size(36.dp)
                            .clip(CircleShape)
                            .clickable(enabled = enabled, role = Role.Button, onClickLabel = "Remove ${file.name}") { onRemove(index) },
                        contentAlignment = Alignment.Center,
                    ) {
                        Box(Modifier.size(24.dp).background(p.ink, CircleShape), contentAlignment = Alignment.Center) {
                            Icon(painterResource(R.drawable.ic_close), "Remove ${file.name}", Modifier.size(14.dp), tint = p.bg)
                        }
                    }
                }
                Text(file.name, style = MaterialTheme.typography.bodySmall, color = p.ink3, maxLines = 1, overflow = TextOverflow.Ellipsis)
            }
        }
    }
    val chosen = editing
    val index = files.indexOfFirst { it.uri == chosen?.uri }
    if (chosen != null && index >= 0) {
        val file = files[index]
        Drawer({ editing = null }, file.name, footer = { DrawerButton("Done", { editing = null }) }) {
            if (file.mime.startsWith("image/")) ChorusField(file.alt, { onChange(index, file.copy(alt = it)) },
                label = { Text("Image description (alt text)") }, placeholder = { Text("Describe the image for people who can't see it") },
                minLines = 2, modifier = Modifier.fillMaxWidth())
            FormCard { ToggleRow("Hide as spoiler", file.spoiler, "Hidden until someone taps it") { onChange(index, file.copy(spoiler = it)) } }
        }
    }
}

@Composable
private fun AttachmentStripPill(text: String, background: Color) {
    Text(
        text = text,
        color = Color.White,
        fontSize = 10.sp,
        lineHeight = 12.sp,
        fontWeight = FontWeight.SemiBold,
        modifier = Modifier.background(background, RoundedCornerShape(4.dp)).padding(horizontal = 4.dp, vertical = 1.dp),
    )
}
