package garden.vayne.chorus.data

import org.json.JSONObject

/**
 * Welcome capability acknowledgement (D-536, IDENTITY §11.1, SYNC §6.2). A writable welcome
 * proves only that the account may write; writers enable only exact names the server's release
 * acknowledges in `welcome.enabled_caps`, bound to the server and account that answered. Absent on
 * an older server is the empty set; never infer from `read_only` or this build's release list.
 *
 * The server support acknowledgement (`acknowledges`) is kept separate from the welcome's
 * writable state (`read_only`), the client's own `hello.caps` statement ([STATED_CAPS]) and the
 * active server/account. The editor writer gate is `mayWrite`: acknowledged + writable + stated by
 * this build + active server/account + not signed out.
 */
class CapabilityAck {
    /** A welcome's acknowledgement and writable state, bound to the server/account it came from. */
    data class Grant(
        val base: String,
        val accountId: String,
        val caps: List<String>,
        val readOnly: String?,
    )

    /** Reactive state a screen collects (D-536); `mayWrite` is the editor-facing writer gate. */
    data class Snapshot(
        val base: String = "",
        val accountId: String = "",
        val caps: List<String> = emptyList(),
        val readOnly: String? = null,
        val writable: Boolean = false,
        val statedCaps: List<String> = CapabilityAck.STATED_CAPS,
    ) {
        /** Exact server support acknowledgement (for `needsForOps`); ignores read_only/signed-out. */
        fun acknowledges(cap: String): Boolean = cap in caps

        /** Editor writer gate: acknowledged, writable welcome, stated by this build, active owner. */
        fun mayWrite(cap: String): Boolean = writable && cap in statedCaps && cap in caps
    }

    @Volatile private var grant: Grant? = null

    /** Exact names the current server acknowledged; empty before a welcome or after a clear. */
    val caps: List<String> get() = grant?.caps ?: emptyList()

    /**
     * Take `welcome.enabled_caps` and `welcome.read_only` from a welcome for the device at
     * [base] / [accountId]. A missing or malformed field, a welcome for another account, or null
     * replaces any earlier grant; an empty acknowledgement still records the welcome's writable
     * state but grants no capability name.
     */
    fun welcome(welcome: JSONObject?, base: String?, accountId: String?): Grant? {
        val account = welcome?.let {
            if (!it.has("account_id") || it.isNull("account_id")) null else it.optString("account_id").takeIf { s -> s.isNotEmpty() }
        }
        val next = if (welcome != null && base != null && accountId != null && account == accountId) {
            Grant(base, accountId, parseEnabledCaps(welcome), parseReadOnly(welcome))
        } else {
            null
        }
        grant = next
        return next
    }

    /** Drop the grant (sign-out, erase, account/server change or a fresh local start). */
    fun clear() {
        grant = null
    }

    private fun matching(base: String?, accountId: String?): Grant? {
        if (base == null || accountId == null) return null
        val g = grant ?: return null
        return if (g.base == base && g.accountId == accountId) g else null
    }

    /** Exact server support acknowledgement (D-536): exact name, current server and account;
     * independent of `read_only` or whether this build states the capability. */
    fun acknowledges(cap: String, base: String?, accountId: String?): Boolean {
        val g = matching(base, accountId) ?: return false
        return cap in g.caps
    }

    /** Latest welcome for this server/account was writable (and the account is not signed out). */
    fun writable(base: String?, accountId: String?, signedOut: Boolean = false): Boolean {
        if (signedOut) return false
        val g = matching(base, accountId) ?: return false
        return g.readOnly == null
    }

    /** Latest active welcome's `read_only` value; null when writable or no active grant. */
    fun readOnly(base: String?, accountId: String?): String? = matching(base, accountId)?.readOnly

    /** Editor writer gate: all four conditions (server ack, writable welcome, stated by this build,
     * active server/account and not signed out). */
    fun mayWrite(
        cap: String,
        base: String?,
        accountId: String?,
        statedCaps: List<String> = STATED_CAPS,
        signedOut: Boolean = false,
    ): Boolean {
        val g = matching(base, accountId) ?: return false
        return !signedOut && g.readOnly == null && cap in statedCaps && cap in g.caps
    }

    /** Snapshot for reactive screens; bound to the active [base]/[accountId] and signed-out state. */
    fun snapshot(base: String?, accountId: String?, signedOut: Boolean = false): Snapshot {
        val g = matching(base, accountId)
        return Snapshot(
            base = base.orEmpty(),
            accountId = accountId.orEmpty(),
            caps = g?.caps ?: emptyList(),
            readOnly = g?.readOnly,
            writable = g != null && !signedOut && g.readOnly == null,
            statedCaps = STATED_CAPS,
        )
    }

    /**
     * Apply a current socket's welcome through the core in the host's order (D-536, SYNC §6.2):
     * invalidate any previous grant (and publish) before [core] validates the frame, then install
     * the replacement only if [core] returns, [live] says the socket is still live, and
     * [socketCurrent] is still true. If [core] throws, the previous grant stays cleared and the
     * exception propagates; a stale [socketCurrent] is left untouched.
     */
    fun <T> welcomeThroughCore(
        welcome: JSONObject?,
        base: String?,
        accountId: String?,
        socketCurrent: () -> Boolean,
        publish: () -> Unit,
        core: () -> T,
        live: () -> Boolean,
    ): T {
        if (socketCurrent()) {
            clear()
            publish()
        }
        val result = core()
        if (socketCurrent()) {
            if (live()) welcome(welcome, base, accountId) else clear()
            publish()
        }
        return result
    }

    companion object {
        /** Exact names this build implements and states in `hello.caps` (D-536). R2c keeps this at
         * `ident2` only: `ident4` is not stated until the writer-complete R2d1/R2e1 integration. */
        val STATED_CAPS: List<String> = listOf("ident2")

        /** Parse `enabled_caps`: absent, not an array, or any non-string entry -> empty (fail closed). */
        fun parseEnabledCaps(welcome: JSONObject): List<String> {
            val raw = welcome.optJSONArray("enabled_caps") ?: return emptyList()
            val out = ArrayList<String>(raw.length())
            for (i in 0 until raw.length()) {
                val value = raw.opt(i)
                if (value !is String) return emptyList()
                out += value
            }
            return out
        }

        /** Parse `read_only`: absent/null is writable; any string is read-only; malformed is read-only. */
        fun parseReadOnly(welcome: JSONObject): String? {
            if (!welcome.has("read_only") || welcome.isNull("read_only")) return null
            val value = welcome.opt("read_only")
            return if (value is String) value else "invalid"
        }
    }
}
