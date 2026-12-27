package garden.vayne.chorus.ui

import androidx.compose.material3.Text
import androidx.compose.runtime.*
import garden.vayne.chorus.data.*
import garden.vayne.chorus.designsystem.LocalChorusPalette
import kotlinx.coroutines.CancellationException
import kotlinx.coroutines.launch

@Composable
internal fun FrontingLayersSetting(chorus: Chorus, model: Model) {
    val caps by chorus.capabilities.collectAsState()
    if (!caps.mayWrite("ident1")) return
    val account = model.viewerAccountId ?: return
    val stored = FrontingLayers.stored(model.authorshipProjection, account)
    val initial = stored ?: FrontingLayers.defaults
    val known = FrontScene.layers(model).map { it.id to it.name }
    val layers = known + initial.filter { id -> known.none { it.first == id } }.map { it to "Unavailable layer ($it)" }
    var selected by remember(account, stored) { mutableStateOf(initial) }
    var busy by remember { mutableStateOf(false) }
    var error by remember(selected) { mutableStateOf<String?>(null) }
    val scope = rememberCoroutineScope()
    val palette = LocalChorusPalette.current
    SectionLabel("What counts as fronting")
    Text("These layers count in Members. Private chats and chat alerts use them unless a front has its own settings.", color = palette.ink2)
    FormCard {
        layers.forEachIndexed { index, (id, name) ->
            if (index > 0) FormDivider()
            ToggleRow(name, id in selected, enabled = !busy) { on ->
                selected = layers.map { it.first }.filter { if (it == id) on else it in selected }
            }
        }
    }
    DrawerButton("Use default", { selected = FrontingLayers.defaults }, ButtonKind.Quiet, enabled = !busy)
    if (selected == initial) return
    val op = remember(account, selected) { FrontingLayers.plan(chorus.newId(), selected) }
    if (op == null) Text("Choose between 1 and 16 layers.", color = palette.warn)
    val ready = op != null && reviewedPlan(chorus, listOf(op))
    error?.let { Text(it, color = palette.danger) }
    DrawerButton("Save", {
        if (ready && !busy && op != null) {
            busy = true
            scope.launch {
                try {
                    chorus.saveRelationshipBatch { live, owner, _ ->
                        check(chorus.mayWriteCapability("ident1")) { RelationMore.OFFLINE }
                        check(owner == account && FrontingLayers.stored(live, owner) == stored) {
                            "This setting changed. Check it and try again."
                        }
                        listOf(op)
                    }
                } catch (e: CancellationException) { throw e }
                catch (e: Exception) { error = e.message ?: "Could not save this setting." }
                finally { busy = false }
            }
        }
    }, enabled = ready && !busy)
}
