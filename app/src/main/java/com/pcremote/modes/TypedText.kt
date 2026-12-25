package com.pcremote.modes

/**
 * What to type on the computer when the keyboard's text changes from [old] to [new]: first so many
 * backspaces, then the text. A keyboard that composes (Korean, pinyin, suggestions) rewrites what it
 * put there, so only the part that differs goes.
 */
internal fun typedChange(old: String, new: String): Pair<Int, String> {
    var same = 0
    while (same < old.length && same < new.length && old[same] == new[same]) same++
    // Never between the two halves of an emoji.
    if (same > 0 && old[same - 1].isHighSurrogate()) same--
    return old.codePointCount(same, old.length) to new.substring(same)
}
