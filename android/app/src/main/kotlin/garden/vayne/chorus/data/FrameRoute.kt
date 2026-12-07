package garden.vayne.chorus.data

import uniffi.chorus_ffi.CoreException
import uniffi.chorus_ffi.frameKind

/**
 * How the host routes a frame's raw text (r16 finding 3): by its kind (`t`) as the core reads it, never by
 * the host's own decoder, which keeps one of two `t` keys. An Ops page that read as typing to the host
 * never reached the core, and a later `caught` on that socket moved the cursor past its row.
 */
internal object FrameRoute {
    /** The frame's kind, or null: an envelope the core can't read one way is a refused frame (close the
     * socket and connect again, before the host changes anything). */
    fun kind(text: String): String? = try {
        frameKind(text)
    } catch (_: CoreException) {
        null
    }
}
