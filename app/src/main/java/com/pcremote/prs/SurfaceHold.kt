package com.pcremote.prs

import android.view.Surface
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * One decoder or renderer draws on a view at a time, and the one before lets go on its own threads,
 * which takes a slow driver a few hundred milliseconds. The next one waits for that instead of
 * failing, which was taken for a format this device can't decode.
 */
internal class SurfaceHold private constructor(private val view: Any, private val before: CountDownLatch?) {
    private val freed = CountDownLatch(1)

    /** Waits until whoever drew here before has let go. False when that took too long. */
    fun await(ms: Long = 1_500): Boolean = before?.await(ms, TimeUnit.MILLISECONDS) ?: true

    fun free() { freed.countDown(); holders.remove(view, freed) }

    companion object {
        private val holders = ConcurrentHashMap<Any, CountDownLatch>()

        fun take(view: Surface): SurfaceHold = takeKey(view)

        fun takeKey(view: Any): SurfaceHold = synchronized(holders) {
            SurfaceHold(view, holders[view]).also { holders[view] = it.freed }
        }
    }
}
