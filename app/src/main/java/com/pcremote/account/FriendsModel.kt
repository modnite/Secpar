package com.pcremote.account

/** What the Friends page says about one friend. Wording matches desktop/src/account.rs. */
enum class FriendLabel { FRIEND, ACCEPT, REQUEST_SENT }

object FriendsModel {
    /** Avatar colours, the desktop's eight (design::AVATAR_TINTS): light tints, never the logo's orange. */
    val AVATAR_TINTS = longArrayOf(0xFF0AFFB6, 0xFF7DD3FC, 0xFFC4B5FD, 0xFFFCA5A5, 0xFFFDE68A, 0xFF5EEAD4, 0xFFF9A8D4, 0xFFBEF264)

    /** Each person keeps one colour, picked from their name with FNV-1a, so desktop and Android agree. */
    fun avatarTint(handle: String): Long {
        var h = 0x811c9dc5L
        for (b in handle.trimStart('@').lowercase().toByteArray(Charsets.UTF_8)) {
            h = ((h xor (b.toLong() and 0xFF)) * 0x01000193L) and 0xFFFFFFFFL
        }
        return AVATAR_TINTS[(h % AVATAR_TINTS.size).toInt()]
    }

    const val SIGN_IN_PROMPT = "Sign in to add friends."
    const val USERNAME_HINT = "Add by username"
    const val ADD = "Add"
    const val EMPTY = "No friends yet"
    const val BLOCKED_HEADING = "Blocked people"
    const val UNBLOCK = "Unblock"
    const val BLOCK = "Block"
    const val REMOVE = "Remove friend"
    const val CANCEL_REQUEST = "Cancel request"
    const val ACCEPT = "Accept"

    /** The state shown at the right of a row. */
    fun label(friend: Friend, ownId: String): FriendLabel = when {
        friend.accepted -> FriendLabel.FRIEND
        friend.pending && friend.requester != ownId -> FriendLabel.ACCEPT
        else -> FriendLabel.REQUEST_SENT
    }

    fun labelText(label: FriendLabel) = when (label) {
        FriendLabel.FRIEND -> "Friend"
        FriendLabel.ACCEPT -> ACCEPT
        FriendLabel.REQUEST_SENT -> "Request sent"
    }

    /** The second item of the row menu. */
    fun removeText(friend: Friend) = if (friend.pending) CANCEL_REQUEST else REMOVE

    /** The letter in the avatar. */
    fun initial(handle: String): String = handle.firstOrNull { !it.isWhitespace() }?.uppercase() ?: "?"

    /** Tells people which name to give their friends. */
    fun youAre(handle: String) = "You are @$handle"

    const val SHOW_ME = "Show me in search"
    const val FIND_PEOPLE = "Find people"
    const val SEARCH_HINT = "Search by username"
    const val NO_ONE = "No one found"
    const val NOTIFY = "Notify me of requests"
    const val ALLOW = "Accept"
    const val DENY = "Decline"
    const val ADD_FRIEND = "Add a friend"

    /** What this friend may do on the computers you host. Same wording as desktop. */
    fun summary(friend: Friend) =
        "${if (friend.connect == "always") "Any time" else "Ask first"} · ${control(friend)}"

    private fun control(friend: Friend) = when {
        friend.keyboard && friend.mouse -> "Keyboard and mouse"
        friend.keyboard -> "Keyboard only"
        friend.mouse -> "Mouse only"
        else -> "View only"
    }

    /** The state shown at the right of a search result. Null means an Add button. */
    fun personLabel(entry: DirectoryEntry): String? = when (entry.relation) {
        "none" -> null
        "friend" -> "Friend"
        "requested" -> "Request sent"
        else -> "Sent you a request"
    }

    /**
     * The people to show for the typed text. Someone on another server is in no directory here:
     * name@server is offered as typed, as on the desktop. So is a whole username the directory
     * does not list once it has [answered]: people can hide from search and still be added by name.
     */
    fun people(query: String, found: List<DirectoryEntry>, friends: List<Friend>, ownId: String,
        answered: Boolean = false, ownHandle: String = ""): List<DirectoryEntry> {
        val typed = query.trim().removePrefix("@").lowercase()
        if ('@' !in typed && (found.isNotEmpty() || !answered || typed == ownHandle.lowercase())) return found
        if (AccountText.cleanUsername(typed) == null) return emptyList()
        val friend = friends.firstOrNull { it.handle.equals(typed, ignoreCase = true) }
        val relation = if (friend == null) "none" else when (label(friend, ownId)) {
            FriendLabel.FRIEND -> "friend"
            FriendLabel.REQUEST_SENT -> "requested"
            FriendLabel.ACCEPT -> "asked"
        }
        return listOf(DirectoryEntry(typed, "", relation))
    }

    /** Requests this account has to answer as the owner of the computer. */
    fun waiting(requests: List<ConnectionRequest>, ownId: String) = requests.filter { it.owner == ownId && it.state == "pending" }

    fun requestText(request: ConnectionRequest) = "@${request.guestHandle} wants to use ${request.computerName ?: "your computer"}"

    /** Add stays off until there is something to add. */
    fun canAdd(username: String, working: Boolean) = !working && username.isNotBlank()
}
