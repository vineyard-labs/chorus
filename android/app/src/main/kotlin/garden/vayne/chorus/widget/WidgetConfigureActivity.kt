package garden.vayne.chorus.widget

import android.appwidget.AppWidgetManager
import android.content.ComponentName
import android.content.Intent
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.lifecycle.lifecycleScope
import garden.vayne.chorus.R
import garden.vayne.chorus.data.Chorus
import garden.vayne.chorus.designsystem.ChorusTheme
import garden.vayne.chorus.designsystem.LocalChorusPalette
import garden.vayne.chorus.ui.ConfirmDrawer
import garden.vayne.chorus.ui.Drawer
import garden.vayne.chorus.ui.MenuRow
import garden.vayne.chorus.ui.SectionLabel
import kotlinx.coroutines.launch

/** The launcher asks once for each widget's local scope and (when multiple exist) which front it follows. */
class WidgetConfigureActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setResult(RESULT_CANCELED)
        val widgetId = intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, AppWidgetManager.INVALID_APPWIDGET_ID)
        val manager = AppWidgetManager.getInstance(this)
        val provider = if (widgetId == AppWidgetManager.INVALID_APPWIDGET_ID) null else manager.getAppWidgetInfo(widgetId)?.provider
        val isQuickSwitch = provider == ComponentName(this, QuickSwitchWidget::class.java)
        val isFrontWidget = provider == ComponentName(this, FrontWidget::class.java)
        if (!isQuickSwitch && !isFrontWidget) {
            finish(); return
        }
        lifecycleScope.launch {
            val chorus = Chorus.get(this@WidgetConfigureActivity)
            val model = chorus.awaitModel()
            val accountId = chorus.device?.accountId
            if (accountId == null || model.isPerson) {
                setContent { ChorusTheme { WidgetBlocked { finish() } } }
                return@launch
            }
            val state = WidgetState(this@WidgetConfigureActivity)
            val bodyId = model.namedFronts?.bodyId?.ifEmpty { null } ?: accountId
            val frontChoices = model.namedFronts?.channelChoices.orEmpty()
            val frontLabels = frontChoices.map { it.name.ifBlank { if (it.id == bodyId) "Body" else "Front" } }
            val currentFrontId = widgetFrontId(model, accountId, state.frontId(widgetId, accountId)) ?: bodyId
            val currentFrontIndex = frontChoices.indexOfFirst { it.id == currentFrontId }.coerceAtLeast(0)

            val scopeOptions = listOf(WidgetScope()) +
                model.groups.filter { it.isSubsystem }.map { WidgetScope("subsystem", it.id) } +
                model.groups.filter { it.kind == "group" }.map { WidgetScope("group", it.id) }
            val scopeLabels = scopeOptions.map { scope ->
                when (scope.kind) {
                    "subsystem" -> "Subsystem · ${model.group(scope.id)?.name.orEmpty()}"
                    "group" -> "Group · ${model.group(scope.id)?.name.orEmpty()}"
                    else -> "All members"
                }
            }
            val currentScopeIndex = scopeOptions.indexOf(state.scope(widgetId, accountId)).coerceAtLeast(0)

            fun save(scope: WidgetScope?, frontId: String?) {
                if (chorus.device?.accountId != accountId) { finish(); return }
                val storedFront = frontId?.takeUnless { it == bodyId }
                state.setFrontId(widgetId, accountId, storedFront)
                if (isQuickSwitch && scope != null) {
                    state.setScope(widgetId, accountId, scope)
                    manager.updateAppWidget(widgetId, QuickSwitchWidget.views(this@WidgetConfigureActivity, widgetId, model))
                    manager.notifyAppWidgetViewDataChanged(widgetId, R.id.w_grid)
                } else {
                    manager.updateAppWidget(widgetId, FrontWidget.views(this@WidgetConfigureActivity, model, manager.getAppWidgetOptions(widgetId), widgetId))
                }
                setResult(RESULT_OK, Intent().putExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, widgetId))
                finish()
            }

            setContent {
                ChorusTheme {
                    if (isFrontWidget) {
                        FrontWidgetSetup(
                            frontLabels = frontLabels.ifEmpty { listOf("Body") },
                            currentFront = currentFrontIndex,
                            onPick = { idx -> save(null, frontChoices.getOrNull(idx)?.id) },
                            onCancel = { finish() },
                        )
                    } else {
                        WidgetSetup(
                            scopeLabels = scopeLabels,
                            currentScope = currentScopeIndex,
                            frontLabels = if (frontChoices.size > 1) frontLabels else emptyList(),
                            currentFront = currentFrontIndex,
                            onPick = { scopeIdx, frontIdx ->
                                save(scopeOptions[scopeIdx], frontChoices.getOrNull(frontIdx)?.id)
                            },
                            onCancel = { finish() },
                        )
                    }
                }
            }
        }
    }
}

/** Which front and members this widget shows (a drawer, D-124). */
@Composable
private fun WidgetSetup(
    scopeLabels: List<String>,
    currentScope: Int,
    frontLabels: List<String>,
    currentFront: Int,
    onPick: (Int, Int) -> Unit,
    onCancel: () -> Unit,
) {
    var advanced by remember { mutableStateOf(currentScope > 0) }
    var selectedFront by remember { mutableIntStateOf(currentFront.coerceIn(0, (frontLabels.size - 1).coerceAtLeast(0))) }
    Box(Modifier.fillMaxSize().background(LocalChorusPalette.current.bg))
    Drawer(onCancel, "Quick switch widget", "Show all your members, or choose a group for this widget.") {
        if (frontLabels.size > 1) {
            SectionLabel("Front")
            for (i in frontLabels.indices) {
                MenuRow(frontLabels[i], garden.vayne.chorus.designsystem.R.drawable.ic_target, selected = i == selectedFront) {
                    selectedFront = i
                }
            }
            SectionLabel("Members")
        }
        MenuRow(scopeLabels[0], garden.vayne.chorus.designsystem.R.drawable.ic_members, selected = currentScope == 0) {
            onPick(0, selectedFront)
        }
        if (scopeLabels.size > 1) {
            if (!advanced) MenuRow(
                "Choose a subsystem or group…",
                garden.vayne.chorus.designsystem.R.drawable.ic_sliders,
                subtitle = "Advanced",
            ) { advanced = true }
            else {
                SectionLabel("Advanced")
                for (i in 1 until scopeLabels.size) {
                    MenuRow(scopeLabels[i], garden.vayne.chorus.designsystem.R.drawable.ic_layers, selected = i == currentScope) {
                        onPick(i, selectedFront)
                    }
                }
            }
        }
    }
}

@Composable
private fun FrontWidgetSetup(
    frontLabels: List<String>,
    currentFront: Int,
    onPick: (Int) -> Unit,
    onCancel: () -> Unit,
) {
    Box(Modifier.fillMaxSize().background(LocalChorusPalette.current.bg))
    Drawer(onCancel, "Front widget", "Choose which front this widget shows.") {
        for (i in frontLabels.indices) {
            MenuRow(frontLabels[i], garden.vayne.chorus.designsystem.R.drawable.ic_target, selected = i == currentFront) {
                onPick(i)
            }
        }
    }
}

@Composable
private fun WidgetBlocked(onClose: () -> Unit) {
    Box(Modifier.fillMaxSize().background(LocalChorusPalette.current.bg))
    ConfirmDrawer("Open Chorus first", "Sign in with a system account, then add the widget again.", "OK", onClose, onClose,
        icon = garden.vayne.chorus.designsystem.R.drawable.ic_swap)
}
