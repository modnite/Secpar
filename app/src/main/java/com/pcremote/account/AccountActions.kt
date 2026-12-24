package com.pcremote.account

/** What the Computers and Friends tabs can ask of the account. Defaults do nothing, for fixtures. */
class AccountActions(
    /** Email, password, and a callback that gets null on success or the words to show. */
    val signIn: (String, String, (String?) -> Unit) -> Unit = { _, _, _ -> },
    /** The second step of a sign-in: the ticket the password gave, the code, and the same kind of callback. */
    val twoStep: (String, String, (String?) -> Unit) -> Unit = { _, _, _ -> },
    /** register, resend, verify, forgot or reset, with its fields. */
    val auth: (String, Map<String, String>, (String?) -> Unit) -> Unit = { _, _, _ -> },
    val cancelSignIn: () -> Unit = {},
    /** Use another account server (null: Secpar's), then the callback: null, or the words to show. */
    val setServer: (String?, (String?) -> Unit) -> Unit = { _, _ -> },
    val signOut: () -> Unit = {},
    val refresh: () -> Unit = {},
    val connect: (OwnedComputer) -> Unit = {},
    /** Takes a computer that is gone off the account. */
    val removeComputer: (OwnedComputer) -> Unit = {},
    /** Lock, sleep, restart and the like; connects through the account first when needed. */
    val power: (OwnedComputer, com.pcremote.agent.Msg) -> Unit = { _, _ -> },
    val cancelConnect: () -> Unit = {},
    val dismissError: () -> Unit = {},
    /** The error banner's Retry: what failed, once more. */
    val retry: () -> Unit = {},
    val friend: (FriendAction, String) -> Unit = { _, _ -> },
    val note: (String) -> Unit = {},
    val search: (String) -> Unit = {},
    /** With a callback that gets null, or the words to show. */
    val setVisible: (Boolean, (String?) -> Unit) -> Unit = { _, _ -> },
    /** A new profile photo (from Avatars.prepare), or null to remove it, and a callback with null or the words to show. */
    val setPhoto: (ByteArray?, (String?) -> Unit) -> Unit = { _, _ -> },
    val friendSetting: (String, String?, String?) -> Unit = { _, _, _ -> },
    val friendInput: (String, Boolean?, Boolean?) -> Unit = { _, _, _ -> },
    val friendBrowse: (String, Boolean) -> Unit = { _, _ -> },
    val friendMic: (String, Boolean) -> Unit = { _, _ -> },
    val friendCam: (String, Boolean) -> Unit = { _, _ -> },
    val answer: (Answer, String) -> Unit = { _, _ -> },
    /** Ask to use a friend's computer with these permissions. */
    val connectFriend: (FriendComputer, List<String>, com.pcremote.nav.Mode) -> Unit = { _, _, _ -> },
    val cancelFriendConnect: () -> Unit = {},
    /** Turn request notifications on or off. */
    val setAlerts: (Boolean) -> Unit = {},
)
