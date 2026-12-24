package com.pcremote.modes

import org.junit.Assert.assertEquals
import org.junit.Test

class TypedTextTest {
    @Test fun composedTextIsTypedOnce() {
        assertEquals(0 to "h", typedChange("", "h"))
        assertEquals(0 to "e", typedChange("h", "he"))
        assertEquals(0 to "", typedChange("he", "he"))
        assertEquals(0 to " ", typedChange("hello", "hello "))
    }

    @Test fun aRewrittenWordReplacesItself() {
        assertEquals(2 to "你", typedChange("ni", "你"))
        assertEquals(1 to "하", typedChange("ㅎ", "하"))
        assertEquals(2 to "he ", typedChange("teh", "the "))
        assertEquals(1 to "", typedChange("ab", "a"))
    }

    @Test fun emojiAreWhole() {
        assertEquals(1 to "😁", typedChange("😀", "😁"))
    }
}
