package garden.vayne.chorus.ui

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.material3.*
import androidx.compose.material3.pulltorefresh.PullToRefreshBox
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.async
import kotlinx.coroutines.awaitAll
import kotlinx.coroutines.coroutineScope

/** The source id under which replies to our posts page (D-127); never an account id. */
private const val REPLIES = "replies-to-us"

@OptIn(ExperimentalMaterial3Api::class)
@Composable
internal fun JournalFriends(chorus: Chorus, model: Model, onThread: (String) -> Unit, onReply: (SharedPost) -> Unit,
    onProfile: ((String, String) -> Unit)? = null, onQuote: ((String) -> Unit)? = null,
    scrollToTopTick: Int = 0) {
    val p = LocalChorusPalette.current
    val motion = rememberChorusMotion()
    // each followed account's pages so far, plus other accounts' replies to our posts (D-127), which
    // come from anyone whose reply we may read; older ones load near the bottom (owner, 2026-11-07)
    var sources by remember { mutableStateOf(listOf<FriendsFeed.Source>()) }
    val posts = remember(sources) { FriendsFeed.shown(sources) }
    var loading by remember { mutableStateOf(true) }
    var refreshing by remember { mutableStateOf(false) }
    var loadingOlder by remember { mutableStateOf(false) }
    var error by remember { mutableStateOf<String?>(null) }
    var refresh by remember { mutableStateOf(0) }
    LaunchedEffect(chorus.device?.session, refresh) {
        if (sources.isEmpty()) loading = true
        error = null
        try {
            val dev = checkNotNull(chorus.device)
            // those who only follow us can still share with people they follow (D-129)
            val follows = PeopleApi.list(dev)
            val active = (follows.following + follows.followers).filter { it.status == "active" }.distinctBy { it.account.id }
            val (loaded, fetchError) = coroutineScope {
                val friendJobs = active.map { follow ->
                    async {
                        try {
                            val page = PeopleApi.posts(dev, follow.account.id)
                            FriendsFeed.Source(follow.account.id, follow.account.shownName, page, page.size >= FriendsFeed.PAGE) to null
                        } catch (e: kotlinx.coroutines.CancellationException) { throw e }
                        catch (_: Exception) { null to "Some friends’ posts could not be loaded. Try again when connected." }
                    }
                }
                val repliesJob = async {
                    try {
                        val activity = JournalActivityApi.refresh(dev)
                        FriendsFeed.Source(REPLIES, "", activity.replies, activity.items.size >= JournalActivityApi.PAGE) to null
                    } catch (e: kotlinx.coroutines.CancellationException) { throw e }
                    catch (_: Exception) { null to "Replies to your posts could not be loaded. Try again when connected." }
                }
                val friendResults = friendJobs.awaitAll()
                val repliesResult = repliesJob.await()
                val combined = (friendResults + repliesResult).mapNotNull { it.first }
                val firstErr = repliesResult.second ?: friendResults.firstNotNullOfOrNull { it.second }
                combined to firstErr
            }
            sources = loaded
            error = fetchError
        } catch (e: kotlinx.coroutines.CancellationException) { throw e }
        catch (_: Exception) { error = "Friends’ posts need a connection. Your own journal is available in ${if (model.isPerson) "My posts" else "Our system"}." }
        finally { loading = false; refreshing = false }
    }
    val list = rememberLazyListState()
    LaunchedEffect(scrollToTopTick) {
        if (scrollToTopTick > 0) {
            if (motion) list.animateScrollToItem(0) else list.scrollToItem(0)
        }
    }
    val nearEnd by remember { derivedStateOf { list.layoutInfo.visibleItemsInfo.lastOrNull()?.index?.let { it >= list.layoutInfo.totalItemsCount - 4 } == true } }
    LaunchedEffect(nearEnd, sources, loading) {
        if (!nearEnd || loading || loadingOlder) return@LaunchedEffect
        val waiting = FriendsFeed.toLoad(sources).takeIf { it.isNotEmpty() } ?: return@LaunchedEffect
        val dev = chorus.device ?: return@LaunchedEffect
        loadingOlder = true
        try {
            val next = sources.toMutableList()
            val updates = coroutineScope {
                waiting.map { i ->
                    val page = next[i]
                    async {
                        i to if (page.accountId == REPLIES) {
                            val older = JournalActivityApi.load(dev, before = page.oldest)
                            page.copy(posts = page.posts + older.replies, more = older.items.size >= JournalActivityApi.PAGE && older.replies.isNotEmpty())
                        } else {
                            val older = PeopleApi.posts(dev, page.accountId, before = page.oldest)
                            page.copy(posts = page.posts + older, more = older.size >= FriendsFeed.PAGE)
                        }
                    }
                }.awaitAll()
            }
            for ((i, updated) in updates) next[i] = updated
            sources = next
        } catch (e: kotlinx.coroutines.CancellationException) { throw e }
        catch (_: Exception) { error = "Older posts could not be loaded. Try again when connected." }
        finally { loadingOlder = false }
    }
    PullToRefreshBox(refreshing, { refreshing = true; refresh++ }, Modifier.fillMaxSize()) {
        LazyColumn(Modifier.fillMaxSize(), state = list, contentPadding = PaddingValues(bottom = 80.dp)) {
            if (loading && !refreshing) item { LinearProgressIndicator(Modifier.fillMaxWidth()) }
            if (error != null) item { Column(Modifier.padding(20.dp)) {
                Text(error.orEmpty(), color = p.ink2)
                TextButton(onClick = { refresh++ }) { Text("Try again") }
            } }
            if (!loading && error == null && posts.isEmpty()) item { Text("No shared posts yet. Posts from accounts you follow, and replies to yours, will appear here.",
                color = p.ink3, modifier = Modifier.padding(24.dp)) }
            items(posts, key = { it.second.id }) { (name, post) ->
                SharedPostPreview(post, name.ifEmpty { "Someone" }, chorus, model, onThread = { onThread(it.id) }, onReply = onReply,
                    onProfile = onProfile, onQuote = onQuote?.let { quote -> { quote(it.id) } }, onOpenPost = onThread)
                HorizontalDivider(color = p.line)
            }
            if (loadingOlder) item { LinearProgressIndicator(Modifier.fillMaxWidth().padding(16.dp)) }
        }
    }
}
