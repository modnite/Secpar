package com.pcremote.home

import com.pcremote.account.FriendComputer
import com.pcremote.account.OwnedComputer
import com.pcremote.agent.AgentState
import com.pcremote.agent.PairedPc
import com.pcremote.nav.Mode

enum class PrimaryAction { OPEN, WAKE, OFFLINE_HELP, CHECKING }

data class PcCardUi(
    val id: String,
    val name: String,
    val online: Boolean,
    val streaming: Boolean,
    val modes: List<Mode>,
    val primary: PrimaryAction,
    /** The host advertises power actions. */
    val canPower: Boolean = false,
    /** Showing its lock or sign-in screen. */
    val locked: Boolean = false,
    /** The host can type a PIN on its lock screen. */
    val canUnlock: Boolean = false,
    val os: String = "",
    /** Certificate fingerprint of the paired computer; ties a saved card to its account entry. */
    val fingerprint: String = "",
)

object HomeModel {
    private fun capModes(caps: Set<String>) = buildList {
        if ("stream" in caps) add(Mode.SCREEN)
        if ("input" in caps) add(Mode.REMOTE)
        if ("media" in caps) add(Mode.MEDIA)
        if ("input" in caps) add(Mode.SLIDES)
        if ("pad" in caps) add(Mode.PAD)
        if ("files" in caps) add(Mode.FILES)
    }

    fun cards(agents: List<PairedPc>, live: Map<String, AgentState>, streaming: Map<String, Boolean>, locked: Map<String, Boolean> = emptyMap()): List<PcCardUi> =
        agents.map { pc ->
            val st = live[pc.id]
            val online = st is AgentState.Online
            val primary = when {
                online -> PrimaryAction.OPEN
                st == null || st is AgentState.Connecting -> PrimaryAction.CHECKING
                pc.macs.isNotEmpty() -> PrimaryAction.WAKE
                else -> PrimaryAction.OFFLINE_HELP
            }
            PcCardUi(pc.id, pc.name, online, streaming[pc.id] == true, (st as? AgentState.Online)?.caps.orEmpty().let(::capModes), primary,
                canPower = st is AgentState.Online && "power" in st.caps,
                locked = online && locked[pc.id] == true,
                canUnlock = st is AgentState.Online && "unlock" in st.caps,
                os = (st as? AgentState.Online)?.pc?.os.orEmpty(),
                fingerprint = pc.fingerprint)
        }
}

/** What a computer card says about the computer. */
enum class ComputerStatus { ONLINE, OFFLINE, STREAMING, LOCKED, CHECKING, HOST_UPDATE_REQUIRED }

/** One entry of the Computers list: a saved computer, or an account computer not saved here yet. */
sealed interface ComputerRow {
    val key: String
    data class Saved(val card: PcCardUi) : ComputerRow { override val key get() = "saved:" + card.id }
    data class FromAccount(val computer: OwnedComputer) : ComputerRow { override val key get() = "account:" + computer.id }
    /** A computer a friend shares. */
    data class Friends(val computer: FriendComputer) : ComputerRow { override val key get() = "friend:" + computer.id }
}

object ComputerList {
    /**
     * Saved computers first, then account computers that are not already saved here. An account
     * computer counts as saved when a card carries the same certificate fingerprint.
     */
    fun rows(cards: List<PcCardUi>, owned: List<OwnedComputer>, shared: List<FriendComputer> = emptyList()): List<ComputerRow> {
        val known = cards.mapNotNull { it.fingerprint.takeIf(String::isNotEmpty) }.toSet()
        // One tile per computer: an installation enrolled twice keeps its name. A computer paired on this
        // phone stands for it first, then the account record that is online and linked.
        // An old pairing on this phone that is offline gives way to the account's record of the same
        // computer when that one is online.
        val onlineOwned = owned.filter { it.online }.map { it.name.lowercase() }.toSet()
        // A computer paired here directly gives way to the same computer listed through a friend.
        val friendNames = shared.map { it.name.lowercase() }.toSet()
        val shownCards = cards.filter { (it.online || it.name.lowercase() !in onlineOwned) && it.name.lowercase() !in friendNames }
        val names = shownCards.map { it.name.lowercase() }.toMutableSet()
        val accountRows = owned.filter { it.certificateFp == null || it.certificateFp !in known || shownCards.none { c -> c.fingerprint == it.certificateFp } }
            .sortedByDescending { (if (it.online) 2 else 0) + (if (it.linked) 1 else 0) }
            .filter { names.add(it.name.lowercase()) }
        return shownCards.map { ComputerRow.Saved(it) } +
            accountRows.map { ComputerRow.FromAccount(it) } +
            shared.filter { s -> cards.none { it.id == s.id } && owned.none { it.id == s.id } }.map { ComputerRow.Friends(it) }
    }

    /**
     * The row of the chosen computer. One computer can change between this phone's row and the account's while
     * it goes on or offline; its key changes then, so its name finds it again instead of another computer.
     */
    fun chosen(rows: List<ComputerRow>, key: String?, name: String?): ComputerRow? =
        if (key == null) null else rows.firstOrNull { it.key == key }
            ?: rows.firstOrNull { it !is ComputerRow.Friends && !key.startsWith("friend:") && rowName(it).equals(name, ignoreCase = true) }

    fun rowName(row: ComputerRow) = when (row) {
        is ComputerRow.Saved -> row.card.name
        is ComputerRow.FromAccount -> row.computer.name
        is ComputerRow.Friends -> row.computer.name
    }

    /** Who is using a computer paired on this phone, from the account's record of the same computer. */
    fun viewers(card: PcCardUi, owned: List<OwnedComputer>): List<String> =
        (owned.firstOrNull { it.online && card.fingerprint.isNotEmpty() && it.certificateFp == card.fingerprint }
            ?: owned.firstOrNull { it.online && it.name.equals(card.name, ignoreCase = true) })?.viewers.orEmpty()

    /** A mode a friend's card offers, and the permissions to ask for when it is opened. */
    data class FriendTile(val mode: Mode, val permissions: List<String>)

    /**
     * What a friend's card can open. The owner's grant decides. Controllers need nothing from the owner's
     * keyboard and mouse settings. Remote and Slides need those. Files only sends to the computer. Media stays
     * owner only: the host never lets a friend drive its media, so it is not offered.
     */
    fun friendTiles(c: FriendComputer): List<FriendTile> = buildList {
        add(FriendTile(Mode.PAD, listOf("gamepad")))
        // Files opens as an upload page: the host never lets a friend browse, so only sending works.
        // Browsing comes along only when the owner allows it; older hosts refuse a grant that asks.
        add(FriendTile(Mode.FILES, if (c.browse) listOf("files", "browse") else listOf("files")))
        if (c.keyboard || c.mouse) add(FriendTile(Mode.REMOTE, listOfNotNull("keyboard".takeIf { c.keyboard }, "mouse".takeIf { c.mouse })))
        if (c.keyboard) add(FriendTile(Mode.SLIDES, listOf("keyboard")))
    }

    /**
     * What a tap on a friend's computer asks for. Keyboard and mouse are always asked for: the account
     * service keeps only what the owner allows now, and the host follows later changes live.
     */
    fun connectPermissions(c: FriendComputer): List<String> =
        // The microphone only when the owner allows it: a service that predates it refuses the name.
        listOf("view", "audio", "gamepad", "clipboard", "keyboard", "mouse") + listOfNotNull("mic".takeIf { c.mic }, "cam".takeIf { c.cam })

    /** What the owner lets you do on a friend's computer, in the words of the Friends page. */
    fun access(c: FriendComputer): String {
        val control = when {
            c.keyboard && c.mouse -> "Keyboard and mouse"
            c.keyboard -> "Keyboard only"
            c.mouse -> "Mouse only"
            else -> "View only"
        }
        return "${if (c.connect == "always") "Any time" else "Ask first"} · $control"
    }

    fun status(card: PcCardUi): ComputerStatus = when {
        card.locked -> ComputerStatus.LOCKED
        card.streaming -> ComputerStatus.STREAMING
        card.online -> ComputerStatus.ONLINE
        card.primary == PrimaryAction.CHECKING -> ComputerStatus.CHECKING
        else -> ComputerStatus.OFFLINE
    }

    fun status(c: OwnedComputer): ComputerStatus = when {
        !c.linked -> ComputerStatus.HOST_UPDATE_REQUIRED
        c.online -> ComputerStatus.ONLINE
        else -> ComputerStatus.OFFLINE
    }

    fun platform(raw: String): String = when (raw.lowercase()) {
        "windows" -> "Windows"
        "linux" -> "Linux"
        "macos" -> "macOS"
        else -> raw
    }
}
