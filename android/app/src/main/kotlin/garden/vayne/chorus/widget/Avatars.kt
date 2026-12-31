package garden.vayne.chorus.widget

import android.content.Context
import android.content.res.Configuration
import android.graphics.Bitmap
import android.graphics.BitmapFactory
import android.graphics.BitmapShader
import android.graphics.Canvas
import android.graphics.Matrix
import android.graphics.Paint
import android.graphics.RectF
import android.graphics.Shader
import android.graphics.Typeface
import android.util.LruCache
import androidx.compose.ui.graphics.toArgb
import androidx.core.graphics.createBitmap
import garden.vayne.chorus.data.Subject
import garden.vayne.chorus.ui.tones
import java.io.File
import kotlin.math.max

/**
 * Small pre-rendered avatars for RemoteViews (CLIENTS.md §3.3: widget bitmaps are capped, so keep
 * them tiny): circle-cropped cached photo on the member's theme-adapted ring when available,
 * falling back to a sigil or initial on a soft disc. Folders are rounded squares with the count.
 */
internal object Avatars {
    private const val PX = 108
    private val HASH = Regex("^[0-9a-f]{64}$")
    private val ACCOUNT = Regex("^[0-9a-f-]{36}$")
    private val BLOB_KINDS = listOf("avatar", "chat", "profile", "emoji")
    private val cache = LruCache<String, Bitmap>(256)

    fun dark(ctx: Context): Boolean =
        ctx.resources.configuration.uiMode and Configuration.UI_MODE_NIGHT_MASK == Configuration.UI_MODE_NIGHT_YES

    /**
     * Pure disk-only lookup matching `Blobs.kt`'s storage layout (`pending-blobs`,
     * `kept-blobs/<account>`, and `<kind>-blobs`). Never creates directories or hits the network.
     */
    internal fun resolveCachedBlobFile(filesDir: File, cacheDir: File, hash: String?, accountId: String? = null): File? {
        if (hash == null || !HASH.matches(hash)) return null
        File(filesDir, "pending-blobs/$hash").takeIf(File::isFile)?.let { return it }
        if (accountId != null && ACCOUNT.matches(accountId)) {
            File(filesDir, "kept-blobs/$accountId/$hash").takeIf(File::isFile)?.let { return it }
        }
        for (kind in BLOB_KINDS) {
            File(cacheDir, "$kind-blobs/$hash").takeIf(File::isFile)?.let { return it }
        }
        return null
    }

    /**
     * Power-of-two `inSampleSize` so decoded widget avatars stay safely downsampled and never OOM
     * `RemoteViews`. Returns 1 when bounds are invalid or already at/below [targetPx].
     */
    internal fun sampleSizeFor(width: Int, height: Int, targetPx: Int): Int {
        if (width <= 0 || height <= 0 || targetPx <= 0) return 1
        var sample = 1
        while (width / (sample * 2) >= targetPx && height / (sample * 2) >= targetPx) {
            sample *= 2
        }
        return sample
    }

    private fun cachedAvatarFile(ctx: Context, hash: String?, accountId: String?): File? =
        resolveCachedBlobFile(ctx.filesDir, ctx.cacheDir, hash, accountId)

    private fun decodeDownsampled(file: File, targetPx: Int): Bitmap? = try {
        val bounds = BitmapFactory.Options().apply { inJustDecodeBounds = true }
        BitmapFactory.decodeFile(file.path, bounds)
        if (bounds.outWidth <= 0 || bounds.outHeight <= 0) null
        else {
            val opts = BitmapFactory.Options().apply {
                inSampleSize = sampleSizeFor(bounds.outWidth, bounds.outHeight, targetPx)
                inPreferredConfig = Bitmap.Config.ARGB_8888
            }
            BitmapFactory.decodeFile(file.path, opts)
        }
    } catch (_: Exception) {
        null
    } catch (_: OutOfMemoryError) {
        null
    }

    private fun drawCirclePhoto(c: Canvas, src: Bitmap, cx: Float, cy: Float, radius: Float) {
        val d = radius * 2f
        val scale = max(d / src.width, d / src.height)
        val dx = (cx - radius) + (d - src.width * scale) * 0.5f
        val dy = (cy - radius) + (d - src.height * scale) * 0.5f
        val shader = BitmapShader(src, Shader.TileMode.CLAMP, Shader.TileMode.CLAMP).apply {
            setLocalMatrix(Matrix().apply {
                setScale(scale, scale)
                postTranslate(dx, dy)
            })
        }
        val p = Paint(Paint.ANTI_ALIAS_FLAG or Paint.FILTER_BITMAP_FLAG).apply { this.shader = shader }
        c.drawCircle(cx, cy, radius, p)
    }

    fun member(ctx: Context, glyph: String, color: String, avatarBlob: String? = null, accountId: String? = null): Bitmap {
        val file = cachedAvatarFile(ctx, avatarBlob, accountId)
        if (file != null && avatarBlob != null) {
            val dark = dark(ctx)
            val key = "mp|$avatarBlob|$color|$dark"
            cache.get(key)?.let { return it }
            val photo = decodeDownsampled(file, PX)
            if (photo != null) {
                try {
                    val t = tones(color, dark)
                    val bmp = createBitmap(PX, PX)
                    val c = Canvas(bmp)
                    val ring = PX * 0.05f
                    val stroke = ring * 1.4f
                    val cx = PX / 2f
                    val cy = PX / 2f
                    val outerRadius = PX / 2f - ring
                    drawCirclePhoto(c, photo, cx, cy, outerRadius)
                    val p = Paint(Paint.ANTI_ALIAS_FLAG).apply {
                        style = Paint.Style.STROKE
                        strokeWidth = stroke
                        this.color = t.ring.toArgb()
                    }
                    c.drawCircle(cx, cy, outerRadius, p)
                    cache.put(key, bmp)
                    return bmp
                } finally {
                    photo.recycle()
                }
            }
        }
        return draw(ctx, "m", glyph, color)
    }

    fun folder(ctx: Context, count: Int, color: String): Bitmap = draw(ctx, "f", count.toString(), color)

    /** Draws a subject disc (cached photo cropped onto its colour ring, or glyph disc fallback) onto [c]. */
    fun drawSubject(c: Canvas, ctx: Context, s: Subject, cx: Float, cy: Float, r: Float, edge: Int, accountId: String? = null) {
        val dark = dark(ctx)
        val t = tones(s.color, dark)
        val file = cachedAvatarFile(ctx, s.avatarBlob, accountId)
        val photo = if (file != null) decodeDownsampled(file, max(1, (r * 2f).toInt())) else null
        val p = Paint(Paint.ANTI_ALIAS_FLAG)
        if (photo != null) {
            try {
                drawCirclePhoto(c, photo, cx, cy, r)
                p.style = Paint.Style.STROKE
                p.strokeWidth = r * 0.14f
                p.color = t.ring.toArgb()
                c.drawCircle(cx, cy, r - r * 0.07f, p)
                p.strokeWidth = r * 0.08f
                p.color = edge
                c.drawCircle(cx, cy, r, p)
                return
            } finally {
                photo.recycle()
            }
        }
        p.color = t.ring.toArgb()
        c.drawCircle(cx, cy, r, p)
        p.style = Paint.Style.STROKE
        p.strokeWidth = r * 0.12f
        p.color = edge
        c.drawCircle(cx, cy, r, p)
        p.style = Paint.Style.FILL
        p.color = t.avatarInk.toArgb()
        p.textAlign = Paint.Align.CENTER
        p.textSize = r * 0.9f
        p.typeface = Typeface.DEFAULT_BOLD
        c.drawText(s.glyph.take(2), cx, cy - (p.descent() + p.ascent()) / 2, p)
    }

    private fun draw(ctx: Context, shape: String, text: String, color: String): Bitmap {
        val dark = dark(ctx)
        val key = "$shape|$text|$color|$dark"
        cache.get(key)?.let { return it }
        val t = tones(color, dark)
        val surface2 = ctx.getColor(garden.vayne.chorus.R.color.w_surface2)
        val bmp = createBitmap(PX, PX)
        val c = Canvas(bmp)
        val p = Paint(Paint.ANTI_ALIAS_FLAG)
        val ring = PX * 0.05f
        val box = RectF(ring, ring, PX - ring, PX - ring)
        if (shape == "f") {
            p.color = t.tint.toArgb()
            c.drawRoundRect(box, PX * 0.24f, PX * 0.24f, p)
        } else {
            p.color = surface2
            c.drawOval(box, p)
            p.style = Paint.Style.STROKE
            p.strokeWidth = ring * 1.4f
            p.color = t.ring.toArgb()
            c.drawOval(box, p)
            p.style = Paint.Style.FILL
        }
        p.color = t.name.toArgb()
        p.typeface = Typeface.create(Typeface.DEFAULT, Typeface.BOLD)
        p.textAlign = Paint.Align.CENTER
        p.textSize = PX * (if (text.length > 2 && shape == "f") 0.32f else 0.42f)
        val y = PX / 2f - (p.descent() + p.ascent()) / 2f
        c.drawText(text, PX / 2f, y, p)
        cache.put(key, bmp)
        return bmp
    }
}
