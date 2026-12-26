package garden.vayne.chorus.ui

import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.runBlocking
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test

/**
 * Pure coroutine/state tests for [DelayedFocusGuard] and [runReturnFocus] (used by both
 * [DualLines] and [RemapSheet]). Live Compose modifiers, ViewTreeObserver hooks, Material
 * bottom-sheet window transitions, and TalkBack accessibility-focus swipes require a device.
 */
class ReturnFocusTest {
    private class Harness(
        var target: Any? = Any(),
        var windowFocus: Boolean = true,
        var screenAlive: Boolean = true,
        var active: Boolean = true,
    ) {
        var focused = false
        var requests = 0
        var clears = 0
        var firstCallbacks = 0
        var targetDetached = 0
        var envDetached = 0
        var delayWaitedEarly = false
        private var targetListener: ((Boolean) -> Unit)? = null
        private var focusMoved: (() -> Unit)? = null
        private var windowFocusListener: ((Boolean) -> Unit)? = null
        private var screenChanged: (() -> Unit)? = null

        fun focusTarget(on: Boolean) {
            focused = on
            targetListener?.invoke(on)
        }

        fun moveViewFocus() { focusMoved?.invoke() }

        fun changeWindowFocus(hasFocus: Boolean) {
            windowFocus = hasFocus
            windowFocusListener?.invoke(hasFocus)
        }

        fun triggerScreenChanged() { screenChanged?.invoke() }

        suspend fun run(
            reader: Boolean = true,
            keyboard: Boolean = false,
            alwaysFirst: Boolean = false,
            onWait: suspend (CompletableDeferred<Unit>) -> Unit = {},
            prepare: suspend (Int) -> Boolean = { false },
            onBetweenFrames: () -> Unit = {},
        ) {
            var frames = 0
            runReturnFocus(
                target = { target },
                isFocused = { focused },
                attachTargetFocus = { _, listener ->
                    targetListener = listener
                    { targetListener = null; targetDetached++ }
                },
                attachEnv = { moved, win, scr ->
                    focusMoved = moved
                    windowFocusListener = win
                    screenChanged = scr
                    {
                        focusMoved = null
                        windowFocusListener = null
                        screenChanged = null
                        envDetached++
                    }
                },
                hasWindowFocus = { windowFocus },
                isScreenAlive = { screenAlive },
                stillActive = { active },
                requestFocus = { requests++; focusTarget(true) },
                clearFocus = { clears++; focusTarget(false) },
                awaitFrame = {
                    frames++
                    if (frames == 3) onBetweenFrames()
                },
                waitDelay = { _, cancelled ->
                    onWait(cancelled)
                    delayWaitedEarly = cancelled.isCompleted
                },
                reader = reader,
                keyboard = keyboard,
                alwaysFirst = alwaysFirst,
                delayMs = 600L,
                prepareTarget = { prepare(frames) },
                onFirst = { firstCallbacks++ },
            )
        }
    }

    @Test fun lazyCardScrollOnlyForFocusAfterTheNewLayout() = runBlocking {
        for (reader in listOf(false, true)) for (keyboard in listOf(false, true)) {
            val frames = mutableListOf<Int>()
            val h = Harness(target = null)
            h.run(reader, keyboard, prepare = { frame ->
                frames.add(frame)
                h.target = Any()
                true
            })
            assertEquals(if (reader || keyboard) listOf(1) else emptyList(), frames)
            assertEquals(if (reader) 2 else if (keyboard) 1 else 0, h.requests)
        }
    }

    @Test fun screenReaderRunsBothMovesWhenNothingInterrupts() = runBlocking {
        val h = Harness()
        h.run(reader = true)
        assertEquals(2, h.requests)
        assertEquals(1, h.clears)
        assertEquals(1, h.firstCallbacks)
        assertEquals(1, h.targetDetached)
        assertEquals(1, h.envDetached)
        assertFalse(h.delayWaitedEarly)
    }

    @Test fun keyboardOnlyAndTouchOnlyAndAlwaysFirstModes() = runBlocking {
        val touch = Harness()
        touch.run(reader = false, keyboard = false, alwaysFirst = false)
        assertEquals(0, touch.requests)
        assertEquals(0, touch.firstCallbacks)

        val key = Harness()
        key.run(reader = false, keyboard = true)
        assertEquals(1, key.requests)
        assertEquals(0, key.clears)
        assertEquals(1, key.firstCallbacks)

        val remap = Harness()
        remap.run(reader = false, keyboard = false, alwaysFirst = true)
        assertEquals(1, remap.requests)
        assertEquals(0, remap.clears)
        assertEquals(1, remap.firstCallbacks)
    }

    @Test fun movingFocusAwayFromTargetCancelsDelayedMoveImmediately() = runBlocking {
        val h = Harness()
        h.run(onWait = { cancelled ->
            h.focusTarget(false)
            assertTrue(cancelled.isCompleted)
        })
        assertEquals(1, h.requests)
        assertEquals(0, h.clears)
        assertTrue(h.delayWaitedEarly)
        assertEquals(1, h.targetDetached)
        assertEquals(1, h.envDetached)
    }

    @Test fun movingViewFocusDuringWaitCancelsDelayedMoveImmediately() = runBlocking {
        val h = Harness()
        h.run(onWait = { cancelled ->
            h.moveViewFocus()
            assertTrue(cancelled.isCompleted)
        })
        assertEquals(1, h.requests)
        assertEquals(0, h.clears)
        assertTrue(h.delayWaitedEarly)
    }

    @Test fun windowFocusTransitionsCancelOnlyWhenLostOrStillAbsent() = runBlocking {
        // Dismissing sheet: starts false, gains window focus, stays focused -> second move runs
        val settling = Harness(windowFocus = false)
        settling.run(onWait = { settling.changeWindowFocus(true) })
        assertEquals(2, settling.requests)
        assertEquals(1, settling.clears)

        // Another drawer/dialog opens over it after window focus arrived -> cancelled
        val covered = Harness(windowFocus = true)
        covered.run(onWait = { cancelled ->
            covered.changeWindowFocus(false)
            assertTrue(cancelled.isCompleted)
        })
        assertEquals(1, covered.requests)
        assertEquals(0, covered.clears)

        // Never gained window focus -> cancelled before clearFocus
        val neverFocused = Harness(windowFocus = false)
        neverFocused.run()
        assertEquals(1, neverFocused.requests)
        assertEquals(0, neverFocused.clears)
    }

    @Test fun screenOrTargetChangesCancelDelayedMove() = runBlocking {
        val paused = Harness()
        paused.run(onWait = { paused.triggerScreenChanged() })
        assertEquals(1 to 0, paused.requests to paused.clears)

        val closed = Harness()
        closed.run(onWait = { closed.active = false })
        assertEquals(1 to 0, closed.requests to closed.clears)

        val gone = Harness()
        gone.run(onWait = { gone.target = null })
        assertEquals(1 to 0, gone.requests to gone.clears)

        val replaced = Harness()
        replaced.run(onWait = { replaced.target = Any() })
        assertEquals(1 to 0, replaced.requests to replaced.clears)

        // Screen changed during the frame between clearFocus and the second requestFocus
        val midSettle = Harness()
        midSettle.run(onBetweenFrames = { midSettle.active = false })
        assertEquals(1 to 1, midSettle.requests to midSettle.clears)
    }

    @Test fun clearFocusClearingTargetFocusDoesNotCancelSecondRequestFocus() = runBlocking {
        val guard = DelayedFocusGuard()
        guard.arm(true)
        guard.onTargetFocusChanged(true)
        guard.startWaiting()
        assertTrue(guard.beginSecondMove(true))
        // clearFocus fires onTargetFocusChanged(false) while Settling
        guard.onTargetFocusChanged(false)
        assertFalse(guard.isCancelled)
        assertTrue(guard.finishSecondMove(true))
        assertEquals(DelayedFocusGuard.Phase.Done, guard.phase)
    }
}
