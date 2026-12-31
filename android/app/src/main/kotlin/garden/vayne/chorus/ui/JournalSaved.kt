package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.data.JournalPost
import garden.vayne.chorus.data.JournalSocial
import garden.vayne.chorus.data.Model
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.designsystem.R

/** Posts this account saved with the bookmark, newest first. Saves are private account prefs,
 * so own posts are read from the local replica and work offline; saved friends' posts resolve
 * through the server when connected. */
@Composable
internal fun JournalSaved(chorus: Chorus, model: Model, onBack: () -> Unit, onReply: (String) -> Unit,
    onThread: (String) -> Unit, onQuote: (JournalPost) -> Unit, onProfile: (String) -> Unit,
    onSearch: (() -> Unit)? = null) {
    val p = LocalChorusPalette.current
    val saved = JournalSocial.saved(model.posts, model.accountPrefs.bookmarks)
    val ownIds = model.posts.mapTo(HashSet()) { it.id }
    val remoteIds = model.accountPrefs.bookmarks.filter { it !in ownIds }.sortedDescending()
    Column(Modifier.fillMaxSize().background(p.bg)) {
        Row(Modifier.fillMaxWidth().background(p.surface).padding(horizontal = 4.dp), verticalAlignment = Alignment.CenterVertically) {
            ChatIconButton(R.drawable.ic_back, "Back to journal", onBack)
            Text("Saved", color = p.ink, style = MaterialTheme.typography.titleMedium,
                modifier = Modifier.weight(1f).padding(horizontal = 8.dp))
            if (onSearch != null) ChatIconButton(R.drawable.ic_search, "Search saved posts", onSearch)
        }
        LazyColumn(Modifier.fillMaxSize(), contentPadding = PaddingValues(bottom = 80.dp)) {
            if (saved.isEmpty() && remoteIds.isEmpty()) item {
                Text("Nothing saved yet. Tap the bookmark on a post to keep it here.", color = p.ink2, modifier = Modifier.padding(24.dp))
            }
            items(saved, key = { "saved:${it.id}" }) { post ->
                JournalPostCard(post, model, chorus, onReply = { onReply(it.id) }, onThread = { onThread(it.id) },
                    onQuote = onQuote, onOpenPost = onThread, onProfile = onProfile)
            }
            items(remoteIds, key = { "remote-saved:$it" }) { id ->
                Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
                    ThreadQuote(id, null, model, onOpen = onThread, chorus = chorus, gone = "Saved post unavailable offline")
                }
                HorizontalDivider(color = p.line, thickness = .5.dp)
            }
        }
    }
}
