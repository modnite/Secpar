package com.pcremote.update

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.ui.Alignment
import com.pcremote.settings.SettingsModel
import com.pcremote.settings.ThemeChoice
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.background
import androidx.compose.material3.*
import androidx.compose.ui.res.stringResource
import com.pcremote.R
import com.pcremote.ui.components.GhostButton
import com.pcremote.ui.components.PrimaryButton
import com.pcremote.ui.theme.LocalMidnight
import androidx.compose.runtime.*
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import com.pcremote.ui.theme.MidnightShapes
import androidx.compose.ui.unit.dp
import com.pcremote.BuildConfig
import com.pcremote.ui.theme.MidnightTheme


/** A separate route keeps installer prompts out of the streaming surface. */
class UpdatesActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        setContent {
            val settings = remember { SettingsModel.get(this@UpdatesActivity) }
            val dark = when (settings.theme) {
                ThemeChoice.DARK, ThemeChoice.OLED -> true
                ThemeChoice.LIGHT -> false
                ThemeChoice.SYSTEM -> isSystemInDarkTheme()
            }
            SideEffect {
                androidx.core.view.WindowCompat.getInsetsController(window, window.decorView).apply {
                    isAppearanceLightStatusBars = !dark
                    isAppearanceLightNavigationBars = !dark
                }
            }
            MidnightTheme(dark = dark, oled = settings.theme == ThemeChoice.OLED, accent = settings.accent, customAccent = settings.accentCustom) {
                val state by Updater.state.collectAsState()
                val confirmation by Updater.confirmation.collectAsState()
                LaunchedEffect(confirmation) {
                    confirmation?.let { startActivity(it); Updater.clearConfirmation() }
                }
                UpdatesPage(state, later = { finish() }, install = { Updater.downloadAndInstall(this@UpdatesActivity) },
                    check = { Updater.checkNow(this@UpdatesActivity) })
            }
        }
        Updater.checkNow(this)
    }
}

/** The updates screen: the version or the waiting update, one state line, and its buttons. */
@Composable
internal fun UpdatesPage(state: UpdateState, later: () -> Unit, install: () -> Unit, check: () -> Unit) {
    val c = LocalMidnight.current
    Box(Modifier.fillMaxSize().background(c.bg), contentAlignment = Alignment.TopCenter) {
        Column(Modifier.widthIn(max = 520.dp).fillMaxWidth().safeDrawingPadding().padding(20.dp)
            .verticalScroll(rememberScrollState()), verticalArrangement = Arrangement.spacedBy(8.dp)) {
            val release = state.release
            Text(if (state.downloading) state.line() else if (release != null) "Secpar ${release.version} is ready" else "Secpar ${BuildConfig.VERSION_NAME.replace('-', ' ')}",
                color = c.text, style = com.pcremote.ui.theme.displayStyle(24))
            // One state line: progress, a result or an error. The title already names a waiting update.
            // While it downloads the title says so, and the bar stands in for this line.
            val line = if (state.downloading) "" else if (release != null) state.message else state.line()
            if (line.isNotEmpty()) Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (state.busy) CircularProgressIndicator(Modifier.size(16.dp), color = c.accent, strokeWidth = 2.dp)
                Text(line, color = if (state.failed) c.warn else c.textDim, style = MaterialTheme.typography.bodyMedium)
            }
            DownloadBar(state)
            Row(Modifier.fillMaxWidth().padding(top = 4.dp), horizontalArrangement = Arrangement.spacedBy(8.dp, Alignment.End)) {
                if (release != null) {
                    GhostButton("Later", later)
                    PrimaryButton("Install", install, enabled = !state.busy)
                } else {
                    GhostButton(if (state.checkedAt == null && !state.failed) "Check now" else "Check again",
                        check, enabled = !state.busy)
                    GhostButton("Close", later)
                }
            }
        }
    }
}

/** The bar of a running download, with how much of it is there. Nothing at other times. */
@Composable
internal fun DownloadBar(state: UpdateState) {
    if (!state.downloading) return
    val c = LocalMidnight.current
    Column(Modifier.fillMaxWidth(), verticalArrangement = Arrangement.spacedBy(6.dp)) {
        LinearProgressIndicator(progress = { state.fraction }, Modifier.fillMaxWidth().height(6.dp).clip(MidnightShapes.pill),
            color = c.accent, trackColor = c.surfaceHigh, gapSize = 0.dp, drawStopIndicator = {})
        Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.SpaceBetween) {
            Text("${(state.fraction * 100).toInt()}%", color = c.textDim, style = MaterialTheme.typography.bodySmall)
            Text(state.amount(), color = c.textDim, style = MaterialTheme.typography.bodySmall)
        }
    }
}
