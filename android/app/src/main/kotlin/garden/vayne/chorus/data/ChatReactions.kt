package garden.vayne.chorus.data

import org.json.JSONObject

/**
 * Message reactions (DATA_MODEL `reaction`, an LWW element set keyed by entity + canonical
 * payload). Add and remove must carry the identical element, so both use [payload].
 */
object ChatReactions {
    /** The F5.6 long-press row. */
    val QUICK = listOf("❤️", "👍", "😂", "🙏", "🫂", "👀")
    /** Behind the row's expand button. */
    val MORE = listOf(
        "😊", "🥰", "😍", "🤗", "😌", "🥲", "😢", "😭", "😮", "😳", "😅", "🤔",
        "😴", "🙃", "😤", "😡", "🎉", "✨", "💜", "💙", "💚", "🧡", "💛", "🖤",
        "🤍", "💔", "🔥", "⭐", "🌙", "☀️", "🌧️", "🌸", "🍵", "☕", "🍲", "🎨",
        "📚", "🎵", "👏", "🙌", "👋", "🤝", "💪", "✅", "❌", "❓", "💤", "🕯️",
    )

    fun payload(messageId: String, emoji: String, memberId: String): JSONObject = JSONObject()
        .put("target_type", "message").put("target_id", messageId).put("emoji", emoji).put("member_id", memberId)
}
