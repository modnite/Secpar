package com.pcremote.review

import android.content.pm.ActivityInfo
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.*
import androidx.compose.material3.Text
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.graphics.asImageBitmap
import com.pcremote.home.*
import com.pcremote.nav.Mode
import com.pcremote.ui.theme.*

/** Debug-only layout fixture. Never opens a network connection or reads pairings. */
class LayoutReviewActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        // "desk": a DeX or desktop window, sized by the display rather than turned.
        val desk = intent.getBooleanExtra("desk", false)
        requestedOrientation = if (desk) ActivityInfo.SCREEN_ORIENTATION_UNSPECIFIED
            else if (intent.getBooleanExtra("wide", false)) ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
        setContent {
            MidnightTheme(dark = !intent.getBooleanExtra("light", false)) {
                Box(Modifier.fillMaxSize()) {
                    if (intent.getBooleanExtra("controls", false)) {
                        Text("Stream layout sample", color = LocalMidnight.current.textDim,
                            modifier = Modifier.align(Alignment.Center))
                        com.pcremote.stream.StreamOverlay(com.pcremote.stream.ToolbarState().apply {
                            connected = true; canPip = true; pcName = "Studio computer"
                            // "stats": a live stream's numbers and ping bars, to check the open bar fits a phone.
                            if (intent.getBooleanExtra("stats", false)) {
                                perfText = "1080p60 · 18 Mb/s · Direct"
                                perfDetails = "1920 × 1080   ·   60 fps   ·   Direct   ·   18.4 Mbps   ·   59.8 received fps"
                                rttHistory = listOf(9, 11, 8, 12, 10, 9, 14, 11, 9, 8, 10, 12, 9, 11, 10, 9)
                            }
                        },object : com.pcremote.stream.ToolbarActions {
                            override fun shortcut(s: com.pcremote.stream.Shortcut) {}
                            override fun keyboard() {}
                            override fun setTrackpad(on: Boolean) {}
                            override fun disconnect() {}
                            override fun keys(events: List<com.pcremote.stream.KeyEvt>) {}
                            override fun selectDisplay(id: String) {}
                        })
                    } else if (intent.getBooleanExtra("files", false)) {
                        // Browse with made-up folders and files; edits answer at once and change nothing.
                        val day = 1_765_400_000L // seconds, as the host sends
                        val sample = object : com.pcremote.modes.FsSource {
                            override val listProblem: String? = null
                            override suspend fun list(path: String) = listOf(
                                com.pcremote.agent.FsEntry("Renders", "D:\\Projects\\Renders", true, mtime = day),
                                com.pcremote.agent.FsEntry("Textures", "D:\\Projects\\Textures", true, mtime = day - 86_400),
                                com.pcremote.agent.FsEntry("level-03.blend", "D:\\Projects\\level-03.blend", false, 48_200_000, day - 3_600),
                                com.pcremote.agent.FsEntry("notes.txt", "D:\\Projects\\notes.txt", false, 2_400, day - 7_200),
                                com.pcremote.agent.FsEntry("trailer-cut.mp4", "D:\\Projects\\trailer-cut.mp4", false, 612_000_000, day - 172_800))
                            override suspend fun edit(m: com.pcremote.agent.Msg): String? = null
                            override fun download(path: String) = Unit
                        }
                        Column(Modifier.fillMaxSize().statusBarsPadding().background(LocalMidnight.current.bg)
                            .wrapContentWidth(Alignment.CenterHorizontally).widthIn(max = if (desk) 960.dp else androidx.compose.ui.unit.Dp.Infinity).fillMaxWidth()) {
                            Box(Modifier.padding(horizontal = 16.dp, vertical = 4.dp)) {
                                com.pcremote.ui.components.SegmentedControl(listOf("Transfers", "Browse"), 1) {}
                            }
                            com.pcremote.modes.Browser(sample, canEdit = true, start = "D:\\Projects") { _, _ -> }
                        }
                    } else if (intent.getBooleanExtra("friends", false)) {
                        val state = com.pcremote.account.AccountUi(ready = true,
                            user = com.pcremote.account.AccountUser("review", "Layout sample"),
                            friends = listOf(
                                com.pcremote.account.Friend("jamie", "Jamie", "accepted", "review", "full", "always"),
                                com.pcremote.account.Friend("riley", "Riley", "accepted", "review"),
                                com.pcremote.account.Friend("alex", "Alex", "pending", "alex")))
                        HomeScreen(emptyList(), emptyMap(), Mode.entries.toSet(),
                            HomeActions(open = { _, _ -> }, primary = {}, addPc = {}, refresh = {}, rename = { _, _ -> }, remove = {}),
                            account = state, initialTab = HomeTab.FRIENDS,
                            friends = { com.pcremote.account.FriendsPage(state, com.pcremote.account.AccountActions()) })
                    } else if (desk) {
                        // Five computers (so the list gets its filter), one asleep, made-up screens and pings.
                        val cards = listOf(
                            PcCardUi("d1", "Studio PC", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "Windows 11"),
                            PcCardUi("d2", "Linux laptop", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "KDE Plasma"),
                            PcCardUi("d3", "Living room", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "Windows 11"),
                            PcCardUi("d4", "Workshop", false, false, Mode.entries.toList(), PrimaryAction.WAKE, os = "Windows 10"),
                            PcCardUi("d5", "Office build server", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "Ubuntu"))
                        val thumbs = mapOf("d1" to sampleScreen(0xFF1B2A44, 0xFF3D5A80), "d2" to sampleScreen(0xFF2B1B3A, 0xFF6A4C93),
                            "d3" to sampleScreen(0xFF14302A, 0xFF2A9D8F), "d5" to sampleScreen(0xFF33261A, 0xFFB5833C))
                        val pings = mapOf("d1" to listOf(9, 11, 8, 12, 10, 9, 30, 11, 9, 8, 10, 12, 9, 11, 10, 9), "d2" to List(16) { 15 + it % 3 },
                            "d3" to List(16) { 24 }, "d5" to List(16) { 33 + it % 4 })
                        val settingsTab = intent.getBooleanExtra("settings", false)
                        HomeScreen(cards, thumbs, Mode.entries.toSet(),
                            HomeActions(open = { _, _ -> }, primary = {}, addPc = {}, refresh = {}, rename = { _, _ -> }, remove = {}),
                            account = com.pcremote.account.AccountUi(ready = true, user = com.pcremote.account.AccountUser("review", "Layout sample")),
                            initialTab = if (settingsTab) HomeTab.SETTINGS else HomeTab.COMPUTERS, pings = pings,
                            settings = { com.pcremote.settings.SettingsPage(com.pcremote.settings.SettingsModel.get(this@LayoutReviewActivity), {}) })
                    } else HomeScreen(if (intent.getBooleanExtra("empty", false)) emptyList() else buildList {
                            add(PcCardUi("fixture", "Studio PC", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "Windows 11"))
                            if (intent.getBooleanExtra("multi", false)) add(PcCardUi("fixture-2", "Linux laptop", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "KDE Plasma"))
                        }, emptyMap(), Mode.entries.toSet(),
                        HomeActions(open = { _, _ -> }, primary = {}, addPc = {}, refresh = {}, rename = { _, _ -> }, remove = {}),
                        account = if (intent.getBooleanExtra("multi", false)) com.pcremote.account.AccountUi(ready = true,
                            user = com.pcremote.account.AccountUser("review", "Layout sample")) else com.pcremote.account.AccountUi())
                    // Only on phone-sized samples, where it sits under the tab bar's labels; never over a desk window.
                    if (!desk) Text("Layout sample", color = LocalMidnight.current.textDim,
                        modifier = Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(bottom = 8.dp).background(LocalMidnight.current.bg))
                }
            }
        }
    }
}

/** A made-up desktop: a gradient sky, a taskbar and two windows, for review shots only. */
private fun sampleScreen(top: Long, bottom: Long): androidx.compose.ui.graphics.ImageBitmap {
    val w = 480; val h = 270
    val bmp = android.graphics.Bitmap.createBitmap(w, h, android.graphics.Bitmap.Config.ARGB_8888)
    val cv = android.graphics.Canvas(bmp)
    val p = android.graphics.Paint(android.graphics.Paint.ANTI_ALIAS_FLAG)
    p.shader = android.graphics.LinearGradient(0f, 0f, 0f, h.toFloat(), top.toInt(), bottom.toInt(), android.graphics.Shader.TileMode.CLAMP)
    cv.drawRect(0f, 0f, w.toFloat(), h.toFloat(), p)
    p.shader = null
    p.color = 0xEE20242C.toInt(); cv.drawRoundRect(60f, 40f, 300f, 200f, 8f, 8f, p)
    p.color = 0xFF2E3440.toInt(); cv.drawRoundRect(60f, 40f, 300f, 58f, 8f, 8f, p)
    p.color = 0xEE1E2128.toInt(); cv.drawRoundRect(250f, 90f, 440f, 230f, 8f, 8f, p)
    p.color = 0xFF0E1014.toInt(); cv.drawRect(0f, h - 22f, w.toFloat(), h.toFloat(), p)
    return bmp.asImageBitmap()
}
