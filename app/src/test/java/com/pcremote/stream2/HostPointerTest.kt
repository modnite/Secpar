package com.pcremote.stream2

import org.junit.Assert.*
import org.junit.Test

class HostPointerTest {
    @Test fun scalesShapeAndHotSpot() {
        assertArrayEquals(intArrayOf(48, 48, 12, 24), HostPointer.size(32, 32, 8, 16, 1.5f))
        assertArrayEquals(intArrayOf(16, 16, 4, 8), HostPointer.size(32, 32, 8, 16, 0.5f))
    }
    @Test fun capsTheSizeAndKeepsTheHotSpotInside() {
        val s = HostPointer.size(64, 32, 63, 31, 16f)
        assertEquals(256, s[0]); assertEquals(128, s[1])
        assertTrue(s[2] < s[0] && s[3] < s[1])
        val bad = HostPointer.size(4, 4, 99, -5, 1f)
        assertArrayEquals(intArrayOf(4, 4, 3, 0), bad)
    }
    @Test fun standardNamesMapToThisDevicesPointers() {
        assertEquals(android.view.PointerIcon.TYPE_TEXT, HostPointer.systemType("text"))
        assertEquals(android.view.PointerIcon.TYPE_HORIZONTAL_DOUBLE_ARROW, HostPointer.systemType("ew-resize"))
        assertNull(HostPointer.systemType("an-app-cursor"))
        assertNull(HostPointer.systemType(null))
    }
    @Test fun stepsAreCoarseEnoughToCache() {
        assertEquals(HostPointer.step(1.01f), HostPointer.step(1.04f))
        assertEquals(8, HostPointer.step(1f))
        assertEquals(1, HostPointer.step(0f))
        assertEquals(128, HostPointer.step(100f))
    }
}
