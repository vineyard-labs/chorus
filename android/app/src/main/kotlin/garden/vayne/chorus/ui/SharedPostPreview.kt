package garden.vayne.chorus.ui

import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.wrapContentHeight
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.JournalSocial
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.data.Reply
import garden.vayne.chorus.data.SharedPost
import garden.vayne.chorus.data.authorNames
import garden.vayne.chorus.designsystem.LocalChorusPalette

/** A post another account shared with us, as Friends, Journal and profiles show it. */
@Composable
internal fun SharedPostPreview(post: SharedPost, accountName: String, chorus: Chorus, model: Model,
    onThread: ((SharedPost) -> Unit)? = null, onReply: ((SharedPost) -> Unit)? = null,
    /** Opens an author's profile (account, member) when it is shared with us. */
    onProfile: ((String, String) -> Unit)? = null,
    /** Quote it in a new post of ours (D-127); null leaves Quote disabled. */
    onQuote: ((SharedPost) -> Unit)? = null, onOpenPost: ((String) -> Unit)? = null) {
    val p = LocalChorusPalette.current
    val ctx = LocalContext.current
    val clipboard = androidx.compose.ui.platform.LocalClipboardManager.current
    var revealed by rememberSaveable(post.id) { mutableStateOf(false) }
    var expanded by rememberSaveable(post.id) { mutableStateOf(false) }
    var historyOpen by remember(post.id) { mutableStateOf(false) }
    val preview = remember(post.text, post.entities) { garden.vayne.chorus.data.PostPreviews.of(post.text, post.entities) }
    val names = post.authorNames.joinToString(" & ").ifBlank { accountName }
    val open = onThread?.let { tap -> { tap(post) } }
    JournalPostFrame(names, compactAgo(post.occurredAt), null, endsWithActions = true, handle = post.looks.handle, avatar = {
        val profile = post.looks.profile?.takeIf { onProfile != null && post.accountId.isNotEmpty() }
        Avatar(names.take(1).uppercase(), post.looks.color ?: "#A09184", 40.dp, ring = false, avatarBlob = post.looks.avatarBlob,
            modifier = if (profile == null) Modifier else Modifier.clip(CircleShape)
                .clickable(onClickLabel = "Open their profile") { onProfile?.invoke(post.accountId, profile) })
    }, overflow = {
        JournalOverflow("More options for this post", listOfNotNull(
            open?.let { "Open post" to it },
            JournalSocial.shareText(post.title, post.cw, post.text).takeIf { it.isNotBlank() }?.let { text ->
                "Copy text" to { clipboard.setText(androidx.compose.ui.text.AnnotatedString(text)) }
            },
            chorus.device?.base?.let { base ->
                "Copy link" to { copyLink(ctx, garden.vayne.chorus.data.ChorusLinks.linkTo(base, "post", post.id)) }
            },
            "Edit history" to { historyOpen = true }))
    }, onClick = open) {
        // a reply says what it answers: the post itself when we may read it, else only that it replies
        post.replyTo?.let { parentId ->
            val to = post.parent?.authorNames?.joinToString(" & ")?.takeIf { it.isNotBlank() }
                ?: model.posts.find { it.id == parentId }?.let { model.authorNames(it) }
            Text(if (to != null) "Replying to $to" else "Replying to a post", color = p.ink3, style = MaterialTheme.typography.bodySmall,
                maxLines = 1, overflow = androidx.compose.ui.text.style.TextOverflow.Ellipsis,
                modifier = if (onOpenPost == null) Modifier else Modifier.clickable(onClickLabel = "Open the post this replies to") { onOpenPost(parentId) })
            if (post.parent != null || model.posts.any { it.id == parentId }) ThreadQuote(parentId, post.parent, model, onOpenPost, chorus)
        }
        if (post.cw != null) Surface(color = p.surface2, shape = RoundedCornerShape(10.dp)) {
            Row(Modifier.fillMaxWidth().clickable { revealed = !revealed }.heightIn(min = 48.dp).padding(horizontal = 10.dp),
                verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                Text("Content warning: ${post.cw}", color = p.ink2, style = MaterialTheme.typography.bodySmall, modifier = Modifier.weight(1f))
                Text(if (revealed) "Hide" else "Show", color = p.accent, style = MaterialTheme.typography.labelMedium)
            }
        }
        if (post.cw == null || revealed) {
            if (post.title != null) Text(post.title, color = p.ink, fontWeight = FontWeight.Bold,
                style = MaterialTheme.typography.titleSmall.copy(fontSize = 16.sp, lineHeight = 22.sp))
            RichBody(if (expanded) post.text else preview.text + if (preview.truncated) "…" else "",
                if (expanded) post.entities else preview.entities,
                onPlainClick = { open?.invoke() },
                style = MaterialTheme.typography.bodyMedium.copy(fontSize = 15.sp, lineHeight = 21.sp))
            if (preview.truncated) Text(if (expanded) "Show less" else "Show more", color = p.accent,
                style = MaterialTheme.typography.labelLarge, modifier = Modifier.clickable {
                    expanded = !expanded
                }.heightIn(min = 32.dp).wrapContentHeight(Alignment.CenterVertically))
            PollCard(chorus, model, post.id, Reply.speaker(model)?.id, post.poll, post.pollTally)
            JournalMedia(post.attachments, chorus, names, post.occurredAt)
            post.quotePostId?.let { ThreadQuote(it, post.quoted, model, onOpenPost, chorus) }
            if (post.tags.isNotEmpty()) Text(post.tags.joinToString("  ") { "#$it" }, color = p.accent,
                style = MaterialTheme.typography.bodySmall)
        }
        JournalPostActions(garden.vayne.chorus.data.PostThreads.foreignPost(post.id, post.kind, post.title, post.text, post.occurredAt, post.cw),
            model, chorus, onReply = { (onReply ?: onThread)?.invoke(post) }, foreign = true, replies = post.replyCount,
            onQuote = onQuote?.let { quote -> { quote(post) } },
            chips = postChips(post.id, model, post.reactions))
    }
    if (historyOpen) PostHistoryDialog(post.id, chorus) { historyOpen = false }
}
