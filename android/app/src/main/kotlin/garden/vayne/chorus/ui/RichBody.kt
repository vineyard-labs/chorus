package garden.vayne.chorus.ui

import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicText
import androidx.compose.foundation.text.InlineTextContent
import androidx.compose.foundation.text.appendInlineContent
import androidx.compose.foundation.gestures.detectTapGestures
import androidx.compose.material3.MaterialTheme
import androidx.compose.runtime.*
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.ui.Modifier
import androidx.compose.ui.platform.LocalUriHandler
import androidx.compose.ui.input.pointer.pointerInput
import androidx.compose.ui.semantics.CustomAccessibilityAction
import androidx.compose.ui.semantics.LiveRegionMode
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.customActions
import androidx.compose.ui.semantics.liveRegion
import androidx.compose.ui.semantics.onClick
import androidx.compose.ui.semantics.onLongClick
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.style.TextIndent
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.unit.IntOffset
import androidx.compose.ui.unit.dp
import androidx.compose.ui.window.Popup
import androidx.compose.ui.unit.sp
import androidx.compose.ui.unit.em
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextDecoration
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.graphics.lerp
import garden.vayne.chorus.designsystem.ChorusPalette
import garden.vayne.chorus.designsystem.LocalChorusPalette
import org.json.JSONArray

/** A heading (D-134): bold and larger than the body it sits in; level 1 or 2, anything else is body. */
internal fun headingSpan(level: Int, body: TextStyle): SpanStyle? {
    val size = if (body.fontSize.isSp) body.fontSize.value else 16f
    return when (level) {
        1 -> SpanStyle(fontWeight = FontWeight.Bold, fontSize = (size * 1.3f).sp)
        2 -> SpanStyle(fontWeight = FontWeight.Bold, fontSize = (size * 1.12f).sp)
        else -> null
    }
}

/** A hidden spoiler is one solid bar: its placeholder glyphs share the background's opaque colour. */
internal fun spoilerBar(p: ChorusPalette): SpanStyle = lerp(p.surface3, p.ink3, .45f).let { SpanStyle(color = it, background = it) }

/** Plain previews keep [garden.vayne.chorus.data.RichTextPresentation]'s ▪ placeholders; draw each
 * hidden run (with the spaces between its words) as a solid bar instead of squares. */
@Composable
internal fun spoilerPreview(text: String): AnnotatedString {
    val p = LocalChorusPalette.current
    return remember(text, p) {
        buildAnnotatedString {
            append(text)
            Regex("▪+(?:\\s+▪+)*").findAll(text).forEach { addStyle(spoilerBar(p), it.range.first, it.range.last + 1) }
        }
    }
}

/** What a screen reader says in place of [text]: each mention a remap reads as someone else, with
 * that after its name, "@Wren (Reads as Ember)". Null when there is none. */
internal fun spokenMentions(text: AnnotatedString): String? {
    val mentions = text.getStringAnnotations("mention", 0, text.length).sortedByDescending { it.end }.ifEmpty { return null }
    return mentions.fold(text.text) { said, m -> said.replaceRange(m.end, m.end, " (${m.item})") }
}

// Fold the masked, annotated body so subsequent entities keep their original IDs.
internal fun foldQuotes(body: AnnotatedString, expanded: List<Int>, indicator: SpanStyle): AnnotatedString {
    val quotes = body.getStringAnnotations("expandable", 0, body.length)
    if (quotes.isEmpty()) return body
    return buildAnnotatedString {
        var cursor = 0
        for (q in quotes.sortedBy { it.start }) {
            if (q.start < cursor) continue
            var cut = q.start
            var lines = 1
            while (cut < q.end && cut - q.start < 180) {
                if (body[cut] == '\n' && ++lines > 3) break
                cut += Character.charCount(body.text.codePointAt(cut))
            }
            if (cut >= q.end) continue
            append(body.subSequence(cursor, q.start))
            val open = q.start in expanded
            append(body.subSequence(q.start, if (open) q.end else cut))
            val marker = length
            append(if (open) "  Show less" else "…  Show more")
            addStyle(indicator, marker, length)
            addStringAnnotation("expandable", q.item, marker, length)
            cursor = q.end
        }
        append(body.subSequence(cursor, body.length))
    }
}

/** Render the core's entities rather than reparsing Markdown. Hidden spoiler characters are
 * replaced before accessibility/selection sees them; links inside hidden spoilers cannot open. */
@Composable
internal fun RichBody(text: String, entities: String, modifier: Modifier = Modifier,
    maxLines: Int = Int.MAX_VALUE, onOverflow: (Boolean) -> Unit = {},
    style: TextStyle = MaterialTheme.typography.bodyLarge, onPlainClick: () -> Unit = {},
    onLongClick: (() -> Unit)? = null, onDoubleClick: (() -> Unit)? = null,
    /** "Reads as Ember" for a mention of someone a remap reads as someone else (IDENTITY §4.2), else null.
     * The words stay as written; a tap on the mention shows it, and a screen reader says it after the name. */
    reads: ((String) -> String?)? = null) {
    val p = LocalChorusPalette.current
    val uri = LocalUriHandler.current
    // our own posts and messages open in the app (D-109)
    val openOwn = LocalChorusLinks.current
    var revealed by rememberSaveable(text, entities) { mutableStateOf(listOf<Int>()) }
    val prepared = remember(text, entities, revealed) { garden.vayne.chorus.data.RichTextPresentation.prepare(text, entities, revealed) }
    // a custom emoji (D-054) draws inline in place of its `:name:`; one the projection doesn't know stays text
    val emojiById = LocalCustomEmoji.current
    val emojiRuns = remember(prepared, emojiById) {
        var end = 0
        prepared.spans.filter { it.type == "custom_emoji" && it.emojiId != null && emojiById.containsKey(it.emojiId) }
            .sortedBy { it.start }.filter { r -> (r.start >= end).also { if (it) end = r.end } }
    }
    val emojiSize = (if (style.fontSize.isSp) style.fontSize.value else 16f) * 1.3f
    val inlineEmoji = remember(emojiRuns, emojiById, emojiSize) {
        emojiRuns.mapNotNull { it.emojiId }.distinct().associateWith { id ->
            InlineTextContent(Placeholder(emojiSize.sp, emojiSize.sp, PlaceholderVerticalAlign.TextCenter)) {
                EmojiImage(emojiById.getValue(id), Modifier.fillMaxSize())
            }
        }
    }
    val openProfile by rememberUpdatedState(LocalOpenProfile.current)
    val context = androidx.compose.ui.platform.LocalContext.current
    var expanded by rememberSaveable(text, entities) { mutableStateOf(listOf<Int>()) }
    val full = remember(prepared, emojiRuns, p, reads, style) {
        val ranges = prepared.spans
        buildAnnotatedString {
            var at = 0
            for (run in emojiRuns) {
                append(prepared.text.substring(at, run.start))
                appendInlineContent(run.emojiId!!, prepared.text.substring(run.start, run.end))
                at = run.end
            }
            append(prepared.text.substring(at))
            for (r in ranges) {
                val covered = r.start in prepared.hidden
                if (r.type == "spoiler") {
                    addStringAnnotation("spoiler", r.start.toString(), r.start, r.end)
                    if (covered) addStyle(spoilerBar(p), r.start, r.end)
                } else if (!covered) {
                    val span = when (r.type) {
                        "bold" -> SpanStyle(fontWeight = FontWeight.Bold)
                        "italic" -> SpanStyle(fontStyle = FontStyle.Italic)
                        "underline" -> SpanStyle(textDecoration = TextDecoration.Underline)
                        "strikethrough" -> SpanStyle(textDecoration = TextDecoration.LineThrough)
                        "mention" -> SpanStyle(color = p.accent, fontWeight = FontWeight.Medium)
                        "pre" -> SpanStyle(fontFamily = FontFamily.Monospace, color = p.ink, background = p.surface3)
                        "code" -> SpanStyle(fontFamily = FontFamily.Monospace, background = p.surface2)
                        "blockquote", "expandable_blockquote" -> SpanStyle(color = p.ink2, fontStyle = FontStyle.Italic)
                        "url", "text_link" -> SpanStyle(color = p.accent, textDecoration = TextDecoration.Underline)
                        // D-134: posts and entries only; the level decides the size
                        "heading" -> headingSpan(r.level, style)
                        else -> null
                    }
                    if (span != null) addStyle(span, r.start, r.end)
                    // a quote keeps a rule down its left edge (F6.12): indent its lines, draw the rule over the gap
                    if (r.type == "blockquote" || r.type == "expandable_blockquote") {
                        addStringAnnotation("quote", "", r.start, r.end)
                        addStyle(ParagraphStyle(textIndent = TextIndent(14.sp, 14.sp)), r.start, r.end)
                    }
                    if (r.type == "pre")
                        addStyle(ParagraphStyle(textIndent = TextIndent(10.sp, 10.sp), lineHeight = 1.5.em), r.start, r.end)
                    if (r.type == "expandable_blockquote" && (r.end - r.start > 180 ||
                            prepared.text.substring(r.start, r.end).count { it == '\n' } >= 3))
                        addStringAnnotation("expandable", r.start.toString(), r.start, r.end)
                    if (r.type == "mention") r.memberId?.let { id ->
                        addStringAnnotation("profile", id, r.start, r.end)
                        reads?.invoke(id)?.let { addStringAnnotation("mention", it, r.start, r.end) }
                    }
                    if (r.type == "url" || r.type == "text_link") {
                        val link = if (r.type == "url") text.substring(r.start, r.end) else r.url.orEmpty()
                        if (link.startsWith("https://") || link.startsWith("http://") || link.startsWith("mailto:"))
                            addStringAnnotation("link", link, r.start, r.end)
                    }
                }
            }
        }
    }
    val annotated = remember(full, expanded, p) { foldQuotes(full, expanded, SpanStyle(color = p.accent, fontSize = 0.9.em)) }
    fun toggleQuote(id: Int) {
        expanded = if (id in expanded) expanded - id else expanded + id
    }
    val plainClick by rememberUpdatedState(onPlainClick)
    val longClick by rememberUpdatedState(onLongClick)
    val doubleClick by rememberUpdatedState(onDoubleClick)
    var layout by remember { mutableStateOf<TextLayoutResult?>(null) }
    val spoken = remember(annotated) { spokenMentions(annotated) }
    var hint by remember(annotated) { mutableStateOf<AnnotatedString.Range<String>?>(null) }
    fun activate(offset: Int) {
            val spoiler = annotated.getStringAnnotations("spoiler", offset, offset).firstOrNull()?.item?.toIntOrNull()
            if (spoiler != null) revealed = if (spoiler in revealed) revealed - spoiler else revealed + spoiler
            else {
                val link = annotated.getStringAnnotations("link", offset, offset).firstOrNull()
                val mention = annotated.getStringAnnotations("mention", offset, offset).firstOrNull()
                if (link != null) { if (!openOwn(link.item)) runCatching { uri.openUri(link.item) } }
                else {
                    val profile = annotated.getStringAnnotations("profile", offset, offset).firstOrNull()
                    val quote = annotated.getStringAnnotations("expandable", offset, offset).firstOrNull()
                    val open = openProfile
                    when {
                        profile != null && open != null -> {
                            mention?.let { android.widget.Toast.makeText(context, it.item, android.widget.Toast.LENGTH_SHORT).show() }
                            open(profile.item)
                        }
                        mention != null -> hint = mention
                        quote != null -> toggleQuote(quote.item.toInt())
                        else -> plainClick()
                    }
                }
            }
    }
    val rule = p.accent
    @Composable fun Body() = BasicText(annotated, modifier = modifier.drawBehind {
        val l = layout ?: return@drawBehind
        for (q in annotated.getStringAnnotations("quote", 0, annotated.length)) {
            if (q.end <= q.start || q.end > l.layoutInput.text.length) continue
            val top = l.getLineTop(l.getLineForOffset(q.start)); val bottom = l.getLineBottom(l.getLineForOffset(q.end - 1))
            drawLine(rule, androidx.compose.ui.geometry.Offset(1.5.dp.toPx(), top), androidx.compose.ui.geometry.Offset(1.5.dp.toPx(), bottom), 3.dp.toPx())
        }
    }.semantics {
        spoken?.let { contentDescription = it }
        if (onLongClick != null) {
            onClick("Message actions") { plainClick(); true }
            onLongClick("Message actions") { longClick?.invoke(); true }
        }
        customActions = annotated.getStringAnnotations(0, annotated.length).filter { it.tag in setOf("spoiler", "link", "profile", "expandable") }.distinctBy { it.tag to it.item }.map { annotation ->
            CustomAccessibilityAction(when (annotation.tag) {
                "spoiler" -> "Reveal or hide spoiler"
                "profile" -> "Open profile for " + annotated.text.substring(annotation.start, annotation.end)
                "expandable" -> if (annotation.item.toInt() in expanded) "Collapse quote" else "Expand quote"
                else -> "Open ${annotation.item}" }) {
                if (annotation.tag == "expandable") toggleQuote(annotation.item.toInt()) else activate(annotation.start)
                true
            }
        }
    }.pointerInput(annotated, onLongClick != null, onDoubleClick != null) {
        detectTapGestures(onDoubleTap = if (onDoubleClick != null) ({ doubleClick?.invoke() }) else null, onLongPress = if (onLongClick != null) ({ longClick?.invoke() }) else null,
            onTap = { position -> layout?.let { activate(it.getOffsetForPosition(position)) } })
    }, style = style.copy(color = p.ink), maxLines = maxLines, overflow = TextOverflow.Ellipsis, inlineContent = inlineEmoji,
        onTextLayout = { layout = it; onOverflow(it.hasVisualOverflow) })
    if (reads == null) { Body(); return }
    Box {
        Body()
        val shown = hint
        val at = layout
        if (shown != null && at != null && shown.start < at.layoutInput.text.length) {
            val box = at.getBoundingBox(shown.start)
            Popup(offset = IntOffset(box.left.toInt(), box.bottom.toInt()), onDismissRequest = { hint = null }) {
                BasicText(shown.item, style = MaterialTheme.typography.bodySmall.copy(color = p.ink), modifier = Modifier.padding(top = 4.dp)
                    .background(p.surface3, RoundedCornerShape(8.dp)).padding(horizontal = 10.dp, vertical = 6.dp).semantics { liveRegion = LiveRegionMode.Polite })
            }
        }
    }
}
