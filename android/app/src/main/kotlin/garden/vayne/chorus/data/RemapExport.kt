package garden.vayne.chorus.data

import android.content.ContentResolver
import android.net.Uri
import android.provider.DocumentsContract
import kotlinx.coroutines.NonCancellable
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.first
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.Request
import org.json.JSONObject

/** D-068. Wait for the server's full export and stream the zip to the chosen document.
 * The short-lived download URL stays here, out of intents, logs and saved UI state. */
internal suspend fun Chorus.saveRemapExport(owner: String, resolver: ContentResolver, destination: Uri) {
    // CreateDocument returns a newly allocated URI, never a pre-existing backup.
    // A failed or cancelled transfer must not leave a plausible-looking zip behind.
    withNewExportDocument(
        remove = {
            val deleted = runCatching { DocumentsContract.deleteDocument(resolver, destination) }.getOrDefault(false)
            if (!deleted) runCatching { resolver.delete(destination, null, null) }
        },
        write = { writeRemapExport(owner, resolver, destination) },
    )
}

internal suspend fun withNewExportDocument(remove: () -> Unit, write: suspend () -> Unit) {
    var complete = false
    try {
        write()
        complete = true
    } finally {
        if (!complete) withContext(NonCancellable + Dispatchers.IO) { remove() }
    }
}

private suspend fun Chorus.writeRemapExport(owner: String, resolver: ContentResolver, destination: Uri) {
    // Returning from Android's document picker resumes the activity before the
    // sync socket has necessarily caught up. Wait for pending local writes.
    check(withTimeoutOrNull(30_000) { upToDate.first { it } } == true)
    check(editorOwner == owner)
    val base = checkNotNull(device).base
    val id = authedCall("POST", "/exports", JSONObject().put("kind", "full")).getString("id")
    while (true) {
        check(editorOwner == owner)
        val job = authedCall("GET", "/jobs/$id")
        when (job.getString("status")) {
            "queued", "running" -> delay(2000)
            "done" -> {
                val path = job.getString("result_url")
                check(path.startsWith("/api/v1/exports/$id/download?"))
                withContext(Dispatchers.IO) {
                    Api.http.newCall(Request.Builder().url(base + path).build()).execute().use { response ->
                        check(response.isSuccessful && editorOwner == owner)
                        val body = checkNotNull(response.body)
                        val copied = checkNotNull(resolver.openOutputStream(destination, "wt")).use { output ->
                            val input = body.byteStream()
                            val buffer = ByteArray(DEFAULT_BUFFER_SIZE)
                            var total = 0L
                            while (true) {
                                ensureActive()
                                check(editorOwner == owner)
                                val count = input.read(buffer)
                                if (count < 0) break
                                output.write(buffer, 0, count)
                                total += count
                            }
                            total
                        }
                        check(copied > 0 && copied == job.getLong("bytes"))
                    }
                }
                return
            }
            else -> error("export")
        }
    }
}
