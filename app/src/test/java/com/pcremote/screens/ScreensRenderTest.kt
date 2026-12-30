package com.pcremote.screens

import android.app.Application
import android.graphics.Bitmap
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.ui.unit.dp
import androidx.compose.foundation.layout.padding
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import androidx.test.core.app.ActivityScenario
import com.github.takahirom.roborazzi.captureScreenRoboImage
import com.pcremote.modes.RemoteBody
import com.pcremote.account.*
import com.pcremote.home.*
import com.pcremote.nav.Mode
import com.pcremote.settings.SettingsModel
import com.pcremote.settings.SettingsPage
import com.pcremote.stream.ToolbarActions
import com.pcremote.stream.ToolbarState
import com.pcremote.stream.StreamOverlay
import com.pcremote.ui.theme.MidnightTheme
import org.junit.Assume.assumeTrue
import org.junit.Test
import org.junit.runner.RunWith
import org.robolectric.RobolectricTestRunner
import org.robolectric.RuntimeEnvironment
import org.robolectric.annotation.Config
import org.robolectric.annotation.GraphicsMode
import org.robolectric.shadows.ShadowLooper

/**
 * Every screen with sample data at phone, small phone, landscape and DeX sizes, drawn on the JVM so
 * no emulator is needed. Run with SECPAR_SCREENS=1 ./gradlew :app:testNonRootDebugUnitTest --tests
 * '*ScreensRenderTest*'; the pictures land in app/build/screens. No accounts, network or real data.
 */
@RunWith(RobolectricTestRunner::class)
@GraphicsMode(GraphicsMode.Mode.NATIVE)
@Config(sdk = [36], application = Application::class)
class ScreensRenderTest {
    private val owner = "11111111-1111-4111-8111-111111111111"
    private fun id(n: Int) = "22222222-2222-4222-8222-%012d".format(n)
    private fun card(id: String, name: String, online: Boolean, primary: PrimaryAction, os: String = "Windows 11", locked: Boolean = false) =
        PcCardUi(id, name, online, false, if (online) Mode.entries.toList() else emptyList(), primary, canPower = online,
            locked = locked, canUnlock = locked, os = os, fingerprint = id)
    private val cards = listOf(
        card("a", "Studio computer", true, PrimaryAction.OPEN),
        card("b", "Travel laptop with a very long name that must truncate", false, PrimaryAction.WAKE, os = "Linux"),
        card("c", "Mac mini", true, PrimaryAction.OPEN, os = "macOS", locked = true),
        card("d", "Office", false, PrimaryAction.CHECKING),
    )
    private fun thumb(): ImageBitmap {
        val bmp = Bitmap.createBitmap(320, 180, Bitmap.Config.ARGB_8888)
        val canvas = android.graphics.Canvas(bmp)
        canvas.drawColor(android.graphics.Color.rgb(36, 52, 80))
        val p = android.graphics.Paint().apply { color = android.graphics.Color.rgb(60, 80, 110) }
        canvas.drawRect(40f, 60f, 110f, 180f, p); canvas.drawRect(130f, 110f, 170f, 180f, p); canvas.drawRect(220f, 20f, 300f, 180f, p)
        return bmp.asImageBitmap()
    }
    private val OTHERS = listOf(com.pcremote.stream.OtherComputer("o1", "Living room PC", 9), com.pcremote.stream.OtherComputer("o2", "Travel laptop with a very long name", 15),
        com.pcremote.stream.OtherComputer("o3", "Office", null))
    private val FRIENDS = listOf(com.pcremote.stream.OtherComputer("f1", "Jamie's desktop", null, "jamie"),
        com.pcremote.stream.OtherComputer("f2", "Studio computer with a long name", null, "riley_with_a_long_username_30"))
    private val user = AccountUser(owner, "player")
    private val signedIn = AccountUi(ready = true, user = user, computers = listOf(
        OwnedComputer(id(1), "Studio computer", "windows", "b".repeat(64), true, true),
        OwnedComputer(id(2), "Old host", "linux", null, false, false)))
    /** Computers that are gone: one uninstalled or wiped, one whose host never updated. */
    private val gone = signedIn.copy(computers = listOf(
        OwnedComputer(id(3), "Old laptop", "windows", "c".repeat(64), true, false),
        OwnedComputer(id(2), "Old host", "linux", null, false, false)))
    private val friendsFull = signedIn.copy(
        friends = listOf(
            Friend(id(11), "jamie", "accepted", owner, input = "full", mic = false, cam = true),
            Friend(id(12), "rook", "accepted", owner),
            Friend(id(13), "sasha_with_a_really_long_username", "accepted", owner),
            Friend(id(14), "milo", "pending", id(14)),
            Friend(id(15), "riley", "pending", owner)),
        friendComputers = listOf(
            FriendComputer(id(21), "GAMER-PC", "windows", id(11), "jamie", connect = "always", keyboard = true, mouse = true),
            FriendComputer(id(22), "Office", "windows", id(11), "jamie"),
            FriendComputer(id(23), "Laptop with a very long computer name", "linux", id(11), "jamie"),
            FriendComputer(id(24), "ROOK-RIG", "windows", id(12), "rook"),
            FriendComputer(id(25), "HTPC", "linux", id(12), "rook")),
        blocked = listOf(AccountUser(id(31), "noisy-neighbour")))
    private val friendsMany = signedIn.copy(
        friends = listOf(Friend(id(11), "jamie", "accepted", owner)) + (40..52).map { Friend(id(it), "friend$it", "accepted", owner) },
        friendComputers = (1..7).map { FriendComputer(id(60 + it), "Jamie's PC $it", "windows", id(11), "jamie") })
    /** Made-up profile photos for the sample people: a gradient with a lighter round face. */
    private fun photos(): AccountUi {
        com.pcremote.account.Avatars.dir = java.io.File(System.getProperty("java.io.tmpdir"), "secpar-review-avatars").apply { mkdirs() }
        listOf(Triple("player", 0xFFFF783C.toInt(), 0xFF7828A0.toInt()), Triple("jamie", 0xFF2878C8.toInt(), 0xFF14C8A0.toInt()),
            Triple("rook", 0xFF5A5A6E.toInt(), 0xFFC8AA5A.toInt())).forEachIndexed { i, (who, a, b) ->
            val bmp = Bitmap.createBitmap(256, 256, Bitmap.Config.ARGB_8888)
            val canvas = android.graphics.Canvas(bmp)
            canvas.drawPaint(android.graphics.Paint().apply { shader = android.graphics.LinearGradient(0f, 0f, 256f, 256f, a, b, android.graphics.Shader.TileMode.CLAMP) })
            val face = android.graphics.Paint().apply { color = 0x80FFFFFF.toInt(); isAntiAlias = true }
            canvas.drawCircle(128f, 110f, 55f, face); canvas.drawOval(-24f, 200f, 280f, 420f, face)
            val out = java.io.ByteArrayOutputStream(); bmp.compress(Bitmap.CompressFormat.PNG, 100, out)
            val v = "00000000000$i"
            com.pcremote.account.Avatars.store(who, v, out.toByteArray()); com.pcremote.account.Avatars.note(who, v)
        }
        return friendsFull.copy(user = user.copy(avatar = "000000000000"))
    }
    // Stress: the longest names the service takes, long lists, and an account with nothing.
    private val long80 = "The computer in the living room next to the television that nobody ever turns off"
    private val far = "sam_with_the_longest_name_yet@secpar.some-very-long-server-name.example.com"
    private val stressLong = signedIn.copy(user = user.copy(handle = "player_with_a_thirty_char_name"),
        computers = listOf(OwnedComputer(id(1), long80, "windows", "b".repeat(64), true, true, listOf("riley_with_a_long_username_30", far)),
            OwnedComputer(id(2), "Unbrokencomputernamewithoutanyspacesthatgoesonandonforeverandeverandneverwrapsok", "linux", null, false, false)),
        friends = listOf(Friend(id(11), "riley_with_a_long_username_30_", "accepted", owner, mic = true, cam = true), Friend(id(12), far, "accepted", owner),
            Friend(id(13), far, "pending", id(13)), Friend(id(14), "sent_with_a_long_username_30__", "pending", owner)),
        friendComputers = listOf(FriendComputer(id(21), long80, "windows", id(12), far, keyboard = true, mouse = true)),
        requests = listOf(ConnectionRequest(id(41), owner, far, long80, listOf("view"), "pending"),
            ConnectionRequest(id(42), owner, "rook", "Studio computer", listOf("view"), "pending")),
        blocked = listOf(AccountUser(id(31), far)))
    private val stressMany = signedIn.copy(
        computers = (1..17).map { OwnedComputer(id(100 + it), "Computer $it", if (it % 2 == 0) "linux" else "windows", "%064d".format(it), true, it % 3 != 0) },
        friends = (1..24).map { Friend(id(200 + it), "friend_number_$it", "accepted", owner) },
        friendComputers = (1..6).map { FriendComputer(id(300 + it), "Shared PC $it", "windows", id(200 + it), "friend_number_$it") })
    private val security = SecurityActions(status = { it(Result.success(SecurityStatus(true, 8))) },
        devices = { it(Result.success(LinkedDevices(listOf(LinkedDevice("a", "Secpar Android (A phone with a rather long model name)", "android", 0, System.currentTimeMillis() / 1000, true, emptyList()),
            LinkedDevice("b", long80.take(60), "windows", 0, 1, false, emptyList())), listOf(DeviceEvent(long80.take(60), "paired", long80, 1))))) })
    private val securityDown = SecurityActions(status = { it(Result.failure(AccountException(AccountError.NETWORK))) }, devices = { it(Result.failure(AccountException(AccountError.NETWORK))) })
    private fun securityPage(acts: SecurityActions): @Composable () -> Unit = {
        Column(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg).padding(20.dp)) { SecurityGroup(acts); LinkedDevicesGroup(acts) } }

    private val noop = HomeActions({ _, _ -> }, {}, {}, { _, _ -> }, {})

    private val upToDate = com.pcremote.update.UpdateState(checkedAt = System.currentTimeMillis() - 4 * 60_000L)
    private val updateStates = linkedMapOf(
        "none" to upToDate,
        "unchecked" to com.pcremote.update.UpdateState(),
        "checking" to com.pcremote.update.UpdateState(message = com.pcremote.update.CHECKING, busy = true),
        "failed" to com.pcremote.update.UpdateState(message = com.pcremote.update.CHECK_FAILED, failed = true),
        "limit" to com.pcremote.update.UpdateState(message = com.pcremote.update.RATE_LIMITED, failed = true),
        "downloading" to com.pcremote.update.UpdateState(com.pcremote.update.Release("4.2.18", "u"), busy = true, done = 1_500_000, total = 2_368_339),
        "installing" to com.pcremote.update.UpdateState(com.pcremote.update.Release("4.2.18", "u"), message = "Installing…", busy = true),
        "undone" to com.pcremote.update.UpdateState(com.pcremote.update.Release("4.2.18", "u"), message = "Update not installed", failed = true),
        "ready" to com.pcremote.update.UpdateState(com.pcremote.update.Release("4.2.18", "u"), checkedAt = System.currentTimeMillis()),
    )

    private fun home(tab: HomeTab, cards: List<PcCardUi>, acct: AccountUi, update: Boolean = false,
        state: com.pcremote.update.UpdateState = if (update) updateStates.getValue("ready") else upToDate, kicked: String? = null): @Composable () -> Unit = {
        val acts = AccountActions()
        val ctx = LocalContext.current
        com.pcremote.update.Updater.showForReview(state)
        HomeScreen(cards, cards.associate { it.id to thumb() }.filterKeys { it == "a" || it == "c" }, Mode.entries.toSet(), noop, acct, acts, state, tab,
            friends = { FriendsPage(acct, acts) },
            settings = { SettingsPage(SettingsModel.get(ctx), {}, account = { com.pcremote.account.AccountGroup(acct, acts, false) {} }, updateReady = state.release != null) },
            pings = mapOf("a" to listOf(14, 15, 13, 16, 15, 14, 22, 15), "c" to listOf(31, 30, 33)),
            notice = kicked?.let { com.pcremote.agent.HostEndedNotice.message(it) }, noticeIcon = com.pcremote.R.drawable.lucide_log_out)
    }

    private fun nearby(waiting: String?, error: String): @Composable () -> Unit = {
        val fp = "ab".repeat(32)
        val rows = listOf(
            com.pcremote.discovery.LanPc("n1", "Studio computer", "192.168.1.20", 2, 47999, fp),
            com.pcremote.discovery.LanPc("n2", "Living room media center with a very long name", "192.168.1.21", 2, 47999, fp),
        ).map { it to (NearbyPick.Ask(it) as NearbyPick) }
        Box(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg).padding(20.dp)) { NearbyList(rows, waiting, error, {}) { _, _ -> } }
    }

    private fun overlay(menu: Boolean, perf: Boolean, open: com.pcremote.stream.MenuPage? = null, x: Int = 0, colour: String? = null,
                        screens: Int = 0, others: List<com.pcremote.stream.OtherComputer> = emptyList(), switching: String? = null, note: String? = null, oldHost: Boolean = false, pinned: Boolean = false, bluetooth: Boolean = false,
                        names: List<String>? = null, set: ToolbarState.() -> Unit = {}): @Composable () -> Unit = {
        val state = ToolbarState().apply {
            connected = true; pcName = "Studio computer"; showPerf = perf; statsPinned = pinned
            perfText = "6 ms · 1280 × 720 · 60 fps · 18.4 Mb/s"
            perfDetails = "1280 × 720   ·   60 fps   ·   Direct   ·   18.4 Mbps   ·   60.0 received fps   ·   60 decoded · 60 drawn fps   ·   H.264 · hardware   ·   Loss 0.4% down, 0.0% up"
            delay = if (oldHost) listOf("Host and network" to 14.2f, "Decode" to 4.1f) else listOf("Capture" to 2.1f, "Encode" to 4f, "Send" to 5.2f, "Network" to 3f, "Decode" to 4.1f, "Display" to 7.8f)
            rttHistory = listOf(6, 7, 6, 5, 9, 6, 6, 8, 6, 6, 7, 6)
            micOffered = true; camOffered = true; filesOffered = true; canPip = true
            colourNotice = colour
            bluetoothSound = bluetooth; if (bluetooth) matchSoundMs = com.pcremote.settings.SettingsModel.SOUND_AUTO
            displays = (1..screens).map { com.pcremote.agent.DisplayInfo("$it", names?.get(it - 1) ?: "Display $it") }; display = "1"
            computers = others; this.switching = switching; notice = note
            set()
        }
        val acts = object : ToolbarActions {
            override fun shortcut(s: com.pcremote.stream.Shortcut) {}
            override fun keyboard() {}
            override fun setTrackpad(on: Boolean) {}
            override fun disconnect() {}
            override fun keys(events: List<com.pcremote.stream.KeyEvt>) {}
            override fun selectDisplay(id: String) {}
            override fun micSources() = MICS
            override fun camSources() = CAMS
        }
        Box(Modifier.fillMaxSize().background(Color(0xFF26344F))) {
            // As StreamScreen: the bar is dark in every theme, with the chosen accent.
            MidnightTheme(dark = true, accent = com.pcremote.ui.theme.LocalMidnight.current.accentChoice,
                customAccent = com.pcremote.ui.theme.LocalMidnight.current.customAccent) {
                androidx.compose.runtime.CompositionLocalProvider(androidx.compose.ui.platform.LocalInspectionMode provides (switching != null)) {
                    StreamOverlay(state, acts, initialPage = open, initialX = androidx.compose.ui.unit.Dp(x.toFloat())) } }
        }
    }

    // ---- stress: long names, many of everything ----
    private val LONG = "The old tower under the desk in the upstairs office that nobody ever dares to turn off"
    private val EIGHT = (1..8).map { "$it: Acme UltraWide Professional 49-inch curved display on the left arm" }
    private val PCS17 = (1..17).map { com.pcremote.stream.OtherComputer("s$it", if (it == 1) LONG else if (it == 2) "書斎のとても長い名前のデスクトップコンピューター" else "Computer $it", if (it % 3 == 0) null else 1200 + it) }
    private val FAR = listOf(com.pcremote.stream.OtherComputer("r1", LONG, null, "person@server.long.domain.example"),
        com.pcremote.stream.OtherComputer("r2", "Den", null, "someone_else@another.server.long.domain.example"))

    private val HUGE = "a_really_long_file_name_".repeat(9).take(196) + ".mp4"
    private fun fs(n: Int, fail: String? = null) = object : com.pcremote.modes.FsSource {
        override val listProblem = fail
        override suspend fun list(path: String): List<com.pcremote.agent.FsEntry>? {
            if (fail != null) return null
            fun f(name: String, dir: Boolean = false, size: Long = 0) = com.pcremote.agent.FsEntry(name, "C:/x/$name", dir, size, 1_760_000_000)
            return if (n == 0) emptyList() else listOf(f(HUGE.dropLast(4), true), f(HUGE, size = 4_812_345_678_901), f("تقرير المبيعات السنوي النهائي.pdf", size = 1234),
                f("とても長い日本語のファイル名の資料まとめ最終版その二修正済み.docx", size = 98_765_432)) + (5..n).map { f("File $it.txt", size = it * 1000L) }
        }
        override suspend fun edit(m: com.pcremote.agent.Msg): String? = null
        override fun download(path: String): Any = Unit
    }
    private fun browse(n: Int, start: String = "C:/x", fail: String? = null): @Composable () -> Unit = {
        Box(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg)) {
            com.pcremote.modes.Browser(fs(n, fail), true, start = start, onUpload = { _, _ -> })
        }
    }
    private val noActs = object : com.pcremote.modes.TransferActs {
        override fun pause(id: String) {}
        override fun resume(id: String) {}
        override fun cancel(id: String) {}
        override fun clearFinished() {}
    }
    private fun transfers(many: Boolean): @Composable () -> Unit = {
        fun t(i: String, name: String, out: Boolean, s: com.pcremote.modes.Transfer.Status, done: Long = 0, speed: Double = 0.0, note: String = "", again: Boolean = true) =
            com.pcremote.modes.Transfer(i, name, out, 4_812_345_678, done, s, speed, note, again)
        val st = com.pcremote.modes.Transfer.Status.ACTIVE
        val list = if (!many) emptyList() else listOf(t("1", "Trip/$HUGE", true, st, 1_612_345_678, 123_456.0), t("2", "تقرير المبيعات السنوي النهائي.pdf", false, st, 4_812_345_678, 99_123_456.0),
            t("3", "Holiday.mp4", true, com.pcremote.modes.Transfer.Status.PAUSED, 912_345_678), t("4", "Refused.zip", true, com.pcremote.modes.Transfer.Status.FAILED, note = "Refused by the computer", again = false),
            t("5", "Dropped.zip", true, com.pcremote.modes.Transfer.Status.FAILED), t("6", HUGE, false, com.pcremote.modes.Transfer.Status.DONE, 4_812_345_678)) +
            (7..30).map { t("$it", "File $it.txt", true, com.pcremote.modes.Transfer.Status.QUEUED) }
        Box(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg)) { com.pcremote.modes.Transfers(list, noActs, {}, {}) }
    }
    private val MICS = listOf("" to "Automatic (earpiece)", "speaker" to "Speakerphone", "b" to "Bottom microphone", "t" to "Top microphone",
        "back" to "Back microphone", "h" to "Headset microphone", "u" to "USB: Blue Yeti Stereo Microphone", "bt" to "Bluetooth: WH-1000XM5")
        .map { com.pcremote.stream2.Source(it.first, it.second) }
    private val CAMS = listOf("" to "Automatic (front)", "0" to "Front camera", "1" to "Back camera", "2" to "Back camera 2", "3" to "External camera")
        .map { com.pcremote.stream2.Source(it.first, it.second) }

    /** Gives Settings the same microphones and cameras as [MICS] and [CAMS], through Android's own lists. */
    private fun fakeDevices() {
        val ctx = androidx.test.core.app.ApplicationProvider.getApplicationContext<android.content.Context>()
        val am = ctx.getSystemService(android.media.AudioManager::class.java)
        // Robolectric's builder has no address or product name, so these list by kind alone.
        fun dev(type: Int) = org.robolectric.shadows.AudioDeviceInfoBuilder.newBuilder().setType(type).build()
        org.robolectric.Shadows.shadowOf(am).setInputDevices(listOf(
            dev(android.media.AudioDeviceInfo.TYPE_BUILTIN_MIC), dev(android.media.AudioDeviceInfo.TYPE_WIRED_HEADSET),
            dev(android.media.AudioDeviceInfo.TYPE_USB_DEVICE), dev(android.media.AudioDeviceInfo.TYPE_BLUETOOTH_SCO)))
        val cm = ctx.getSystemService(android.hardware.camera2.CameraManager::class.java)
        val facings = listOf(android.hardware.camera2.CameraCharacteristics.LENS_FACING_FRONT, android.hardware.camera2.CameraCharacteristics.LENS_FACING_BACK,
            android.hardware.camera2.CameraCharacteristics.LENS_FACING_BACK, android.hardware.camera2.CameraCharacteristics.LENS_FACING_EXTERNAL)
        facings.forEachIndexed { i, facing ->
            val cc = org.robolectric.shadows.ShadowCameraCharacteristics.newCameraCharacteristics()
            val shadow = org.robolectric.shadow.api.Shadow.extract<org.robolectric.shadows.ShadowCameraCharacteristics>(cc)
            shadow.set(android.hardware.camera2.CameraCharacteristics.LENS_FACING, facing)
            shadow.set(android.hardware.camera2.CameraCharacteristics.SCALER_STREAM_CONFIGURATION_MAP,
                org.robolectric.shadows.StreamConfigurationMapBuilder.newBuilder()
                    .addOutputSize(android.graphics.ImageFormat.YUV_420_888, android.util.Size(1280, 720)).build())
            if ("$i" !in cm.cameraIdList) org.robolectric.Shadows.shadowOf(cm).addCamera("$i", cc)
        }
    }

    private fun devicesOpen(which: String): @Composable () -> Unit = {
        com.pcremote.settings.SettingsNav.section = 0; com.pcremote.ui.components.ReviewHint.open = "dropdown:$which"
        home(HomeTab.SETTINGS, cards, AccountUi(ready = true))()
    }

    private fun deviceTest(state: String): @Composable () -> Unit = {
        com.pcremote.settings.ReviewDeviceTest.state = state
        androidx.compose.runtime.DisposableEffect(state) { onDispose { com.pcremote.settings.ReviewDeviceTest.state = "" } }
        Column(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg).padding(16.dp)) {
            com.pcremote.settings.DeviceRow("Microphone", false, "", MICS[0].label, MICS.map { it.label }) {}
            com.pcremote.settings.DeviceRow("Camera", true, "", CAMS[0].label, CAMS.map { it.label }) {}
        }
    }

    @Composable private fun devicesAlone(top: Boolean) {
        com.pcremote.ui.components.ReviewHint.open = "dropdown:Microphone"
        Column(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg).padding(20.dp)) {
            if (!top) Spacer(Modifier.weight(1f))
            com.pcremote.ui.components.FlatDropdown("Microphone", MICS[0].label, MICS.map { it.label }, {}, Modifier.fillMaxWidth())
            com.pcremote.ui.components.FlatDropdown("Camera", CAMS[0].label, CAMS.map { it.label }, {}, Modifier.fillMaxWidth())
        }
    }

    private val cases: Map<String, @Composable () -> Unit> by lazy { linkedMapOf(
        "computers" to home(HomeTab.COMPUTERS, cards, AccountUi(ready = true)),
        "computers-signedin" to home(HomeTab.COMPUTERS, cards.take(2), signedIn, update = true),
        "computers-error" to home(HomeTab.COMPUTERS, cards.take(1), signedIn.copy(error = "Can't reach Secpar")),
        "computers-gone-menu" to { com.pcremote.ui.components.ReviewHint.open = "menu:Old laptop"; home(HomeTab.COMPUTERS, emptyList(), gone)() },
        "computers-gone-remove" to { com.pcremote.ui.components.ReviewHint.open = "remove:Old laptop"; home(HomeTab.COMPUTERS, emptyList(), gone)() },
        // Online: no Remove in its menu.
        "computers-gone-online" to { com.pcremote.ui.components.ReviewHint.open = "menu:Studio computer"; home(HomeTab.COMPUTERS, emptyList(), signedIn)() },
        // The host's owner ended the stream on purpose: a notice that clears itself, no Retry.
        "kick-computers" to home(HomeTab.COMPUTERS, cards.take(2), signedIn, kicked = "Studio computer"),
        "kick-computers-long" to home(HomeTab.COMPUTERS, cards.take(2), signedIn, kicked = "A really long computer name that goes on and on"),
        "kick-friends" to home(HomeTab.FRIENDS, cards, friendsFull, kicked = "Sam's PC"),
        "x-long-computers" to home(HomeTab.COMPUTERS, emptyList(), stressLong, update = true),
        "x-long-friend-chosen" to { HomeNav.chosen = id(21); home(HomeTab.COMPUTERS, emptyList(), stressLong)() },
        "x-long-saved" to home(HomeTab.COMPUTERS, listOf(card("z", long80, true, PrimaryAction.OPEN, locked = true)), signedIn.copy(computers = emptyList())),
        "x-long-friends" to { com.pcremote.ui.components.ReviewHint.friend = "riley_with_a_long_username_30_"; home(HomeTab.FRIENDS, emptyList(), stressLong)() },
        "x-long-account" to { com.pcremote.settings.SettingsNav.section = 1; home(HomeTab.SETTINGS, cards, stressLong)() },
        "x-many-computers" to home(HomeTab.COMPUTERS, emptyList(), stressMany),
        "x-many-friends" to home(HomeTab.FRIENDS, emptyList(), stressMany),
        "x-nothing" to home(HomeTab.COMPUTERS, emptyList(), signedIn.copy(computers = emptyList())),
        "x-loading" to home(HomeTab.COMPUTERS, emptyList(), signedIn.copy(computers = emptyList(), loading = true)),
        "x-loading-friends" to home(HomeTab.FRIENDS, emptyList(), signedIn.copy(loading = true)),
        "x-expired" to home(HomeTab.COMPUTERS, emptyList(), AccountUi(ready = true, error = "Signed out. Sign in again")),
        "x-signout-failed" to home(HomeTab.COMPUTERS, emptyList(), AccountUi(ready = true, error = AccountText.SIGN_OUT_FAILED)),
        "x-error-long" to home(HomeTab.FRIENDS, emptyList(), friendsFull.copy(error = "Enter a username, or username@server for someone on another server.")),
        "x-security" to securityPage(security),
        "x-security-down" to securityPage(securityDown),
        "computers-empty" to home(HomeTab.COMPUTERS, emptyList(), AccountUi(ready = true)),
        "friends-signedout" to home(HomeTab.FRIENDS, cards, AccountUi(ready = true)),
        "nearby" to nearby(null, ""),
        "nearby-waiting" to nearby("n2", ""),
        "nearby-denied" to nearby(null, "Not allowed on that computer"),
        "nearby-empty" to { Box(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg).padding(20.dp)) { NearbyList(emptyList(), null, "", {}) { _, _ -> } } },
        "nearby-ask" to { com.pcremote.modes.NearbyAsks.take(com.pcremote.agent.Msg.NearbyAsk("r1", "Kitchen laptop")); Box(Modifier.fillMaxSize()) { overlay(menu = false, perf = true)(); com.pcremote.modes.NearbyAskBanner(null, Modifier.align(androidx.compose.ui.Alignment.TopCenter).padding(top = 56.dp, start = 12.dp, end = 12.dp)) } },
        "friends-empty" to home(HomeTab.FRIENDS, cards, signedIn),
        "friends" to home(HomeTab.FRIENDS, cards, friendsFull.copy(note = AccountText.REQUEST_SENT)),
        "friends-many" to home(HomeTab.FRIENDS, cards, friendsMany),
        "photo-settings-general" to { com.pcremote.settings.SettingsNav.section = 1; home(HomeTab.SETTINGS, cards, photos())() },
        "photo-settings-none" to { com.pcremote.account.Avatars.note("player", null); com.pcremote.settings.SettingsNav.section = 1; home(HomeTab.SETTINGS, cards, signedIn)() },
        "photo-friends" to { home(HomeTab.FRIENDS, cards, photos())() },
        "photo-computers" to { home(HomeTab.COMPUTERS, cards.take(2), photos())() },
        "settings" to { com.pcremote.settings.SettingsNav.section = 0; home(HomeTab.SETTINGS, cards, AccountUi(ready = true))() },
        "settings-hint" to { com.pcremote.settings.SettingsNav.section = 0; com.pcremote.ui.components.ReviewHint.open = "Bitrate"; home(HomeTab.SETTINGS, cards, AccountUi(ready = true))() },
        "settings-general-hint" to { com.pcremote.settings.SettingsNav.section = 1; com.pcremote.ui.components.ReviewHint.open = "Auto-send logs"; home(HomeTab.SETTINGS, cards, signedIn, update = true)() },
        "settings-general" to { com.pcremote.settings.SettingsNav.section = 1; home(HomeTab.SETTINGS, cards, signedIn, update = true)() },
        *updateStates.flatMap { (k, v) -> listOf<Pair<String, @Composable () -> Unit>>(
            "updates-header-$k" to home(HomeTab.COMPUTERS, cards.take(2), signedIn, state = v),
            "updates-general-$k" to @Composable { com.pcremote.settings.SettingsNav.section = 1; home(HomeTab.SETTINGS, cards, signedIn, state = v)() },
            "updates-screen-$k" to @Composable { com.pcremote.update.UpdatesPage(v, {}, {}, {}) },
        ) }.toTypedArray(),
        "stream-closed" to overlay(menu = false, perf = false),
        "stream-bar" to overlay(menu = false, perf = true),
        // Full colour turned off or back on by the host: the fading line, bar closed and open.
        "stream-colour-off" to overlay(menu = false, perf = false, colour = "Full colour off · bitrate too low"),
        "stream-colour-off-bar" to overlay(menu = false, perf = true, colour = "Full colour off · host encoder too slow"),
        "stream-colour-on" to overlay(menu = false, perf = false, colour = "Full colour on"),
        // The Display menu with your other computers under the displays, and a switch on its way or failed.
        "stream-computers" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 150, screens = 2, others = OTHERS),
        "stream-computers-one-display" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 150, screens = 1, others = OTHERS.take(1)),
        "stream-computers-many" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 150, screens = 4,
            others = OTHERS + (1..5).map { com.pcremote.stream.OtherComputer("x$it", "Rack $it", null) }),
        "stream-computers-none" to overlay(menu = false, perf = true, screens = 1),
        "stream-switching" to overlay(menu = false, perf = true, screens = 1, others = OTHERS, switching = "Connecting to Living room PC…"),
        "stream-switching-closed" to overlay(menu = false, perf = false, screens = 1, others = OTHERS, switching = "Connecting to Living room PC…"),
        "stream-friends" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 150, screens = 2, others = OTHERS + FRIENDS),
        "stream-friends-only" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 150, screens = 1, others = FRIENDS.map { it.copy(connecting = it.id == "f2") }, switching = "Waiting for @riley_with_a_long_username_30"),
        "stream-friend-refused" to overlay(menu = false, perf = true, screens = 1, others = FRIENDS, note = "@riley did not allow it."),
        "stream-switch-failed" to overlay(menu = false, perf = true, screens = 1, others = OTHERS, note = "Could not connect to Living room PC"),
        "stream-quality" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.RESOLUTION, x = 90),
        "stream-more" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.MORE, x = 400),
        "stream-stats" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.STATS, x = 400),
        "stream-stats-old-host" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.STATS, x = 400, oldHost = true),
        // Pinned: with the bar open, closed, under another menu, and its own page with the pin lit.
        "stream-pinned" to overlay(menu = false, perf = true, pinned = true),
        "stream-pinned-closed" to overlay(menu = false, perf = false, pinned = true),
        "stream-pinned-quality" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.RESOLUTION, x = 90, pinned = true),
        "stream-pinned-page" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.STATS, x = 400, pinned = true),
        "stream-sound" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.AUDIO, x = 200),
        "stream-sound-bluetooth" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.AUDIO, x = 200, bluetooth = true),
        "stress-displays8" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 90, screens = 8, names = EIGHT, others = PCS17 + FAR),
        "stress-friends" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 90, others = FAR.mapIndexed { i, o -> o.copy(connecting = i == 0) }),
        "stress-pcs17" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 90, others = PCS17),
        "stress-bar" to overlay(menu = false, perf = true, screens = 8, names = EIGHT, others = PCS17) { rttHistory = listOf(1200, 1350, 9999) },
        "stress-waiting" to overlay(menu = false, perf = true, screens = 1, others = PCS17) { rttHistory = emptyList(); perfText = "" },
        "stress-switching" to overlay(menu = false, perf = true, screens = 1, others = PCS17, switching = "Connecting to $LONG…"),
        "stress-switching-closed" to overlay(menu = false, perf = false, screens = 1, others = PCS17, switching = "Connecting to $LONG…"),
        "stress-note" to overlay(menu = false, perf = true, note = "Could not connect to $LONG"),
        "stress-resize" to overlay(menu = false, perf = false) { resizeNotice = true },
        // Put away with Back, then on screen (the block stands for the phone's own keyboard), with Ctrl on for one key and Shift locked.
        "keys-away" to overlay(menu = false, perf = false) { tapKeyboard(); imeChanged(true); imeChanged(false) },
        "keys-up" to { Column(Modifier.fillMaxSize()) {
            Box(Modifier.weight(1f)) { overlay(menu = false, perf = true) { tapKeyboard(); imeChanged(true); bar.tap(com.pcremote.stream.Mod.CTRL, 0); bar.tap(com.pcremote.stream.Mod.SHIFT, 0); bar.tap(com.pcremote.stream.Mod.SHIFT, 100) }() }
            Box(Modifier.fillMaxWidth().weight(1f).background(Color(0xFF2B2F36)), contentAlignment = androidx.compose.ui.Alignment.Center) { androidx.compose.material3.Text("Phone keyboard", color = Color(0xFF9AA3AF)) }
        } },
        "stress-quality" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.RESOLUTION, x = 90),
        "stress-sound" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.AUDIO, x = 150),
        "stress-more" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.MORE, x = 400),
        "stress-pinned" to overlay(menu = false, perf = true, pinned = true),
        "stress-stats" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.STATS, x = 400),
        // The list a menu shows went empty while it was open.
        "stress-gone" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.DISPLAYS, x = 90),
        "stress-nearby" to { com.pcremote.modes.NearbyAsks.clear(); com.pcremote.modes.NearbyAsks.take(com.pcremote.agent.Msg.NearbyAsk("r2", LONG)); Box(Modifier.fillMaxSize()) { overlay(menu = false, perf = true)(); com.pcremote.modes.NearbyAskBanner(null, Modifier.align(androidx.compose.ui.Alignment.TopCenter).padding(top = 56.dp, start = 12.dp, end = 12.dp)) } },
        "stress-failed" to { com.pcremote.stream2.Failure(com.pcremote.stream2.StreamUi.Failed("busy", ""), {}) {} },
        "stress-sheet" to { Box(Modifier.fillMaxSize()) { overlay(menu = false, perf = true) { filesOffered = true; filesOpen = true }(); com.pcremote.modes.StreamFilesSheet("none", true) {} } },
        "files-browse" to browse(40),
        "files-empty" to browse(0),
        "files-root" to browse(3, start = ""),
        "files-denied" to browse(0, fail = "Access is denied. (os error 5)"),
        "files-transfers" to transfers(true),
        "files-transfers-empty" to transfers(false),
        "mode-gone" to { com.pcremote.modes.ModeScaffold(com.pcremote.R.string.pcr_mode_files, null, {}) {} },
        "mode-remote" to { com.pcremote.modes.RemoteScreen("none") {} },
        "keys-remote" to { Column(Modifier.fillMaxSize().background(com.pcremote.ui.theme.LocalMidnight.current.bg)) { RemoteBody {} } },
        "mode-pad" to { com.pcremote.modes.PadScreen("none") {} },
        "mode-pad-list" to { com.pcremote.ui.components.ReviewHint.open = "pad-layouts"; com.pcremote.modes.PadScreen("none") {} },
        "mode-sheet-failed" to { com.pcremote.ui.theme.MidnightTheme(dark = true) { Column(Modifier.background(Color(0xFF0B0F14)).padding(12.dp).fillMaxWidth(0.4f)) { com.pcremote.modes.FailedTransfer(com.pcremote.modes.Transfer("a", "$LONG.mkv", true, 9, 3, com.pcremote.modes.Transfer.Status.FAILED)) {} } } },
        "dropdown-mic-settings" to devicesOpen("Microphone"),
        // No dropdown open: the page with both tests as they look then.
        "device-test-on" to deviceTest("on"),
        "device-test-wait" to deviceTest("wait"),
        "device-test-quiet" to deviceTest("quiet"),
        "device-test-error" to deviceTest("error"),
        "dropdown-cam-settings" to devicesOpen("Camera"),
        "dropdown-none-settings" to devicesOpen(""),
        "dropdown-mic-stream" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.MIC_SOURCE, x = 200),
        "dropdown-cam-stream" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.CAM_SOURCE, x = 200),
        // The pickers alone, so every size shows them whatever the page scroll: near the top (list below)
        // and near the bottom (list above).
        // The custom accent's picker, open.
        "colour-picker" to { com.pcremote.settings.ColourPicker(0xFF3A7BD5, {}) {} },
        "dropdown-mic-top" to { devicesAlone(top = true) },
        "dropdown-mic-bottom" to { devicesAlone(top = false) },
        "cam-missing" to overlay(menu = false, perf = true, note = "Camera: not connected"),
        "cam-sources" to overlay(menu = false, perf = true, open = com.pcremote.stream.MenuPage.CAM_SOURCE, x = 200),
        "dropdown-access-friends" to { com.pcremote.ui.components.ReviewHint.open = "dropdown:"; com.pcremote.ui.components.ReviewHint.friend = "jamie"; home(HomeTab.FRIENDS, cards, friendsFull)() },
    ) }

    private fun render(device: String, qualifiers: String) {
        assumeTrue(System.getenv("SECPAR_SCREENS") != null)
        System.setProperty("roborazzi.test.record", "true")
        RuntimeEnvironment.setQualifiers(qualifiers)
        // SECPAR_SCREENS_FONT=1.3 or 2.0: the phone's font size setting.
        val font = System.getenv("SECPAR_SCREENS_FONT")?.toFloatOrNull() ?: 1f
        RuntimeEnvironment.setFontScale(font)
        val only = System.getenv("SECPAR_SCREENS_ONLY")?.split(',')
        // SECPAR_SCREENS_THEME=light|oled|dark and SECPAR_SCREENS_ACCENT=mint|blue|… render that look,
        // with Settings showing it chosen; files get the theme and accent in their names.
        val theme = System.getenv("SECPAR_SCREENS_THEME")?.let { t -> com.pcremote.settings.ThemeChoice.entries.firstOrNull { it.name.equals(t, true) } }
            ?: com.pcremote.settings.ThemeChoice.DARK
        // SECPAR_SCREENS_ACCENT=#rrggbb renders the custom accent with that colour.
        val hex = System.getenv("SECPAR_SCREENS_ACCENT")?.takeIf { it.startsWith("#") }?.removePrefix("#")?.toLongOrNull(16)?.let { it or 0xFF000000 }
        val accent = if (hex != null) com.pcremote.settings.AccentChoice.CUSTOM
            else System.getenv("SECPAR_SCREENS_ACCENT")?.let { a -> com.pcremote.settings.AccentChoice.entries.firstOrNull { it.name.equals(a, true) } }
            ?: com.pcremote.settings.AccentChoice.MINT
        val custom = hex ?: com.pcremote.ui.theme.Accents.CUSTOM_DEFAULT
        val look = if (theme == com.pcremote.settings.ThemeChoice.DARK && accent == com.pcremote.settings.AccentChoice.MINT) ""
            else "-${theme.name.lowercase()}-${if (hex != null) "%06x".format(hex and 0xFFFFFF) else accent.name.lowercase()}"
        SettingsModel.get(androidx.test.core.app.ApplicationProvider.getApplicationContext<android.content.Context>()).let { it.theme = theme; it.accent = accent; it.accentCustom = custom }
        for ((name, content) in cases) {
            if (only != null && only.none { name.startsWith(it) }) continue
            com.pcremote.ui.components.ReviewHint.open = ""; com.pcremote.ui.components.ReviewHint.friend = ""
            if (name.startsWith("dropdown")) fakeDevices()
            ActivityScenario.launch(ComponentActivity::class.java).use { scenario ->
                // An open Popup asks for a frame forever, so frames come from settle's clock, not at once.
                org.robolectric.shadows.ShadowChoreographer.setPaused(true)
                org.robolectric.shadows.ShadowChoreographer.setFrameDelay(java.time.Duration.ofMillis(16))
                scenario.onActivity { it.setContent { MidnightTheme(dark = theme != com.pcremote.settings.ThemeChoice.LIGHT,
                    oled = theme == com.pcremote.settings.ThemeChoice.OLED, accent = accent, customAccent = custom) { content() } } }
                settle(); Thread.sleep(50); settle()
                // A hint opens with a short animation: let the clock run past it.
                if (name.contains("hint")) settle(60)
                captureScreenRoboImage("build/screens/$name-$device$look${if (font == 1f) "" else "-x$font"}.png")
                // Launching the next screen needs frames at once again: close any popup first.
                scenario.onActivity { it.setContent {} }
                settle()
                org.robolectric.shadows.ShadowChoreographer.setPaused(false)
            }
        }
    }

    private fun settle(frames: Int = 12) = repeat(frames) { ShadowLooper.idleMainLooper(16, java.util.concurrent.TimeUnit.MILLISECONDS) }

    @Test fun phone() = render("phone", "w393dp-h852dp-port-xxhdpi")
    @Test fun tallPhone() { if (System.getenv("SECPAR_SCREENS_ONLY") != null) render("tall", "w393dp-h1700dp-port-xhdpi") }
    @Test fun tallSmall() { if (System.getenv("SECPAR_SCREENS_ONLY") != null) render("tallsmall", "w320dp-h1900dp-port-xhdpi") }
    @Test fun smallPhone() = render("small", "w320dp-h568dp-port-xhdpi")
    @Test fun landscape() = render("land", "w852dp-h393dp-land-xxhdpi")
    @Test fun smallLandscape() = render("smallland", "w640dp-h360dp-land-xhdpi")
    @Test fun dex() = render("dex", "w1280dp-h720dp-land-mdpi")
}
