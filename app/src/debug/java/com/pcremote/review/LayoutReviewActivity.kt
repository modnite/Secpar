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
import com.pcremote.home.*
import com.pcremote.nav.Mode
import com.pcremote.ui.theme.*

/** Debug-only layout fixture. Never opens a network connection or reads pairings. */
class LayoutReviewActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        requestedOrientation = if (intent.getBooleanExtra("wide", false)) ActivityInfo.SCREEN_ORIENTATION_LANDSCAPE else ActivityInfo.SCREEN_ORIENTATION_PORTRAIT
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
                        Column(Modifier.fillMaxSize().statusBarsPadding().background(LocalMidnight.current.bg)) {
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
                    } else HomeScreen(if (intent.getBooleanExtra("empty", false)) emptyList() else buildList {
                            add(PcCardUi("fixture", "Studio PC", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "Windows 11"))
                            if (intent.getBooleanExtra("multi", false)) add(PcCardUi("fixture-2", "Linux laptop", true, false, Mode.entries.toList(), PrimaryAction.OPEN, os = "KDE Plasma"))
                        }, emptyMap(), Mode.entries.toSet(),
                        HomeActions(open = { _, _ -> }, primary = {}, addPc = {}, refresh = {}, rename = { _, _ -> }, remove = {}),
                        account = if (intent.getBooleanExtra("multi", false)) com.pcremote.account.AccountUi(ready = true,
                            user = com.pcremote.account.AccountUser("review", "Layout sample")) else com.pcremote.account.AccountUi())
                    Text("Layout sample", color = LocalMidnight.current.textDim,
                        modifier = Modifier.align(Alignment.BottomCenter).navigationBarsPadding().padding(bottom = 8.dp).background(LocalMidnight.current.bg))
                }
            }
        }
    }
}
