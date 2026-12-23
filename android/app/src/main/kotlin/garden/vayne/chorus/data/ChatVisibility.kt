package garden.vayne.chorus.data

fun activeViewers(front: List<Entry>, lineage: Lineage? = null): List<String> =
    front.filter { it.subjectType == "member" && (it.level == "front" || it.level == "cocon") }
        .flatMap { lineage?.current(it.subjectId) ?: listOf(it.subjectId) }

/** Member-only messages are a soft local view rule, matching the web client.
 * When [lineage] is provided, listed audiences resolve through `Current` lineage (`identity::access::audience`)
 * and an empty resolved set lets nobody in; [viewingAs] is a live member ID compared directly. */
fun memberVisible(
    message: ChatMessage,
    spaceKind: String,
    front: List<Entry>,
    viewingAs: String?,
    lineage: Lineage? = null,
    own: Set<String>? = null,
    model: Model? = null,
): Boolean {
    if (message.visibilityMode != "members" || spaceKind != "internal") return true
    if (model?.acting == true) {
        val allowed = model.audience(message.visibleMemberIds)
        return viewingAs in allowed || activeViewers(front, lineage).any { it in allowed }
    }
    if (lineage == null) {
        val raw = message.visibleMemberIds
        if (raw.isEmpty() || (own != null && raw.none { it in own })) return false
        fun permits(id: String) = id in raw && (own == null || id in own)
        if (viewingAs != null && permits(viewingAs)) return true
        return front.any { it.subjectType == "member" && (it.level == "front" || it.level == "cocon") && permits(it.subjectId) }
    }
    val listed = if (own == null) message.visibleMemberIds.toList() else message.visibleMemberIds.filter { it in own }
    val allowed = lineage.currentIds(listed)
    if (allowed.isEmpty()) return false
    if (viewingAs != null && viewingAs in allowed) return true
    return activeViewers(front, lineage).any { it in allowed }
}

/** Old replicas may contain a foreign shared-space aside from before server fan-out filtering. */
fun accountVisible(message: ChatMessage, spaceKind: String, accountId: String): Boolean =
    message.visibilityMode != "system_only" || spaceKind == "internal" || message.accountId == null || message.accountId == accountId
