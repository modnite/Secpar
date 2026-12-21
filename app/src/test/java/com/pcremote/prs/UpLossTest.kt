package com.pcremote.prs

import org.junit.Assert.assertEquals
import org.junit.Test
import java.nio.ByteBuffer

class UpLossTest {
    private fun answer(received: Int, high: Int) = ByteBuffer.allocate(24).putLong(0).putLong(0).putInt(received).putInt(high).array()

    @Test fun countsOnlyWhatWentMissingOnTheMainPath() {
        val loss = UpLoss()
        loss.onAnswer(answer(10, 9))
        assertEquals(-1f, loss.pct())
        loss.sentTest(15)
        // 10..29 sent, 15 a path test, 20 and 21 lost: 17 of 19 arrived.
        loss.onAnswer(answer(27, 29))
        assertEquals((2 * 1000 / 19) / 10f, loss.pct())
    }

    @Test fun olderHostsSendNothing() {
        val loss = UpLoss()
        loss.onAnswer(ByteArray(16)); loss.onAnswer(ByteArray(16))
        assertEquals(-1f, loss.pct())
    }
}
