package garden.vayne.chorus.widget

import android.appwidget.AppWidgetManager
import android.content.Context
import android.content.Intent
import android.widget.RemoteViews
import android.widget.RemoteViewsService
import garden.vayne.chorus.R
import garden.vayne.chorus.data.Chorus
import kotlinx.coroutines.runBlocking

/** Feeds the widget grid. Runs on a binder thread, so blocking on the replica is allowed here. */
class TileService : RemoteViewsService() {
    override fun onGetViewFactory(intent: Intent): RemoteViewsFactory =
        Factory(applicationContext, intent.getIntExtra(AppWidgetManager.EXTRA_APPWIDGET_ID, 0))

    private class Factory(private val ctx: Context, private val widgetId: Int) : RemoteViewsFactory {
        private var tiles: List<WidgetTile> = emptyList()
        private var presence: Map<Pair<String, String>, FrontTilePresence> = emptyMap()
        private var accountId: String? = null

        override fun onCreate() = Unit
        override fun onDestroy() = Unit

        override fun onDataSetChanged() {
            val model = runBlocking { Chorus.get(ctx).awaitModel() }
            val account = Chorus.get(ctx).device?.accountId
            accountId = account
            val state = WidgetState(ctx)
            val scope = state.scope(widgetId, account)
            tiles = widgetTiles(model, state.folder(widgetId),
                pinned = WidgetPins.read(ctx, account), accountId = account, scope = scope)
            val entries = widgetFrontEntries(model, account, state.frontId(widgetId, account))
            presence = frontPresenceBySubject(model, entries)
        }

        override fun getCount() = tiles.size
        override fun getViewTypeCount() = 1
        override fun hasStableIds() = true
        override fun getLoadingView(): RemoteViews? = null

        override fun getItemId(position: Int): Long = when (val t = tiles.getOrNull(position)) {
            is WidgetTile.Subject -> (t.type + t.id).hashCode().toLong()
            is WidgetTile.Folder -> ("f" + t.id).hashCode().toLong()
            null -> position.toLong()
        }

        override fun getViewAt(position: Int): RemoteViews {
            val v = RemoteViews(ctx.packageName, R.layout.widget_tile)
            val fill = Intent()
            when (val t = tiles.getOrNull(position)) {
                is WidgetTile.Subject -> {
                    v.setImageViewBitmap(R.id.t_avatar, Avatars.member(ctx, t.glyph, t.color, t.avatarBlob, accountId))
                    v.setTextViewText(R.id.t_name, t.name)
                    val p = presence[t.type to t.id]
                    val bg = when (p?.kind) {
                        FrontPresenceKind.FRONT -> R.drawable.w_chip_on
                        FrontPresenceKind.OTHER -> R.drawable.w_tile_cocon
                        null -> R.drawable.w_tile
                    }
                    v.setInt(R.id.t_root, "setBackgroundResource", bg)
                    val desc = when (p?.kind) {
                        FrontPresenceKind.FRONT -> "${t.name}, fronting"
                        FrontPresenceKind.OTHER -> "${t.name}, ${p.layerName}"
                        null -> t.name
                    }
                    v.setContentDescription(R.id.t_root, desc)
                    fill.putExtra(QuickSwitchWidget.EXTRA_TYPE, t.type).putExtra(QuickSwitchWidget.EXTRA_ID, t.id)
                }
                is WidgetTile.Folder -> {
                    v.setImageViewBitmap(R.id.t_avatar, Avatars.folder(ctx, t.count, t.color))
                    v.setTextViewText(R.id.t_name, "${t.name} ›")
                    v.setInt(R.id.t_root, "setBackgroundResource", R.drawable.w_tile)
                    v.setContentDescription(R.id.t_root, "${t.name}, ${t.count} members")
                    fill.putExtra(QuickSwitchWidget.EXTRA_TYPE, "folder").putExtra(QuickSwitchWidget.EXTRA_ID, t.id)
                }
                null -> Unit
            }
            v.setOnClickFillInIntent(R.id.t_root, fill)
            return v
        }
    }
}
