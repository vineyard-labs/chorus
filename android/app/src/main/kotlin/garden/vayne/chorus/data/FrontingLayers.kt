package garden.vayne.chorus.data

import org.json.JSONArray
import org.json.JSONObject

internal object FrontingLayers {
    private const val KEY = "identity.fronting_layers"
    val defaults = listOf("front", "cocon")

    fun stored(p: JSONObject?, account: String?): List<String>? {
        val prefs = p?.optJSONObject("rows")?.optJSONObject("pref") ?: return null
        val row = prefs.optJSONObject("||$KEY") ?: prefs.optJSONObject("$account||$KEY") ?: return null
        if (!row.optBoolean("exists")) return null
        val value = row.optJSONObject("fields")?.optJSONArray("value") ?: return null
        return List(value.length()) { value.getString(it) }
    }

    fun plan(id: String, selected: List<String>): DualOp? {
        if (selected.size !in 1..16) return null
        val value = if (selected.toSet() == defaults.toSet()) JSONObject.NULL else JSONArray(selected)
        return DualOp(id, "pref.set", null, AccountPrefs.payload(KEY, value))
    }
}
