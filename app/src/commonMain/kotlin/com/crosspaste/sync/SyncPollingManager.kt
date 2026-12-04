package com.crosspaste.sync

import com.crosspaste.utils.DateUtils.nowEpochMilliseconds
import io.github.oshai.kotlinlogging.KotlinLogging
import kotlinx.atomicfu.atomic
import kotlinx.atomicfu.update
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Job
import kotlinx.coroutines.delay
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.sync.Mutex
import kotlinx.coroutines.sync.withLock
import kotlin.coroutines.cancellation.CancellationException
import kotlin.math.min
import kotlin.time.Duration.Companion.milliseconds

class SyncPollingManager(
    private val syncHandlerScope: CoroutineScope,
    // Injectable so tests can drive the schedule on virtual time.
    private val now: () -> Long = { nowEpochMilliseconds() },
) {
    companion object {
        private const val DEFAULT_POLL_INTERVAL = 60000L
        private const val RETRY_BASE_DELAY = 500L
        private const val MAX_RETRY_POWER = 10

        // Check every second if we need to execute earlier
        private const val CHECK_INTERVAL = 1000L
    }

    private val logger = KotlinLogging.logger {}

    private val nextExecutionTime = atomic(0L)
    private val failTimeRef = atomic(0)
    private val stateVersionRef = atomic(0)

    private val stateMutex = Mutex()

    // @VisibleForTesting
    internal val currentFailCount: Int
        get() = failTimeRef.value

    suspend fun reset() {
        stateMutex.withLock {
            failTimeRef.value = 0
            stateVersionRef.update { it + 1 }
            // Update next execution time immediately
            updateNextExecutionTimeInternal()
        }
    }

    /**
     * Clears the failure count for a fast-reconnect attempt without pushing an
     * already-scheduled earlier poll further into the future.
     */
    suspend fun resetBackoffPreservingEarlierDeadline() {
        stateMutex.withLock {
            failTimeRef.value = 0
            stateVersionRef.update { it + 1 }
            updateNextExecutionTimeInternal(preserveEarlierDeadline = true)
        }
    }

    suspend fun fail() {
        stateMutex.withLock {
            failTimeRef.update { it + 1 }
            stateVersionRef.update { it + 1 }
            // Recalculate time immediately on failure
            updateNextExecutionTimeInternal()
        }
    }

    /**
     * Advances to the next backoff step after a failed fast-reconnect attempt,
     * keeping whichever is earlier between the newly computed backoff deadline
     * and any already-scheduled future poll.
     */
    suspend fun failPreservingEarlierDeadline() {
        stateMutex.withLock {
            failTimeRef.update { it + 1 }
            stateVersionRef.update { it + 1 }
            updateNextExecutionTimeInternal(preserveEarlierDeadline = true)
        }
    }

    private fun updateNextExecutionTimeInternal(preserveEarlierDeadline: Boolean = false) {
        val currentFailTime = failTimeRef.value
        val delayTime =
            if (currentFailTime > 0) {
                val power = min(MAX_RETRY_POWER, currentFailTime)
                RETRY_BASE_DELAY + min(RETRY_BASE_DELAY * (1L shl power), DEFAULT_POLL_INTERVAL)
            } else {
                DEFAULT_POLL_INTERVAL
            }

        val currentNow = now()
        val newTime = currentNow + delayTime
        val existing = nextExecutionTime.value
        val updatedTime =
            if (preserveEarlierDeadline && existing > currentNow) {
                min(existing, newTime)
            } else {
                newTime
            }
        nextExecutionTime.value = updatedTime
    }

    fun startPollingResolve(action: suspend () -> Unit): Job =
        syncHandlerScope.launch {
            while (isActive) {
                try {
                    waitForNextExecution()
                    action()
                } catch (e: CancellationException) {
                    // Honor cancellation: rethrow so the loop terminates
                    // immediately instead of spinning and re-emitting Resolve
                    // events into a cancelled scope.
                    throw e
                } catch (e: Throwable) {
                    logger.error(e) { "polling error" }
                }
            }
        }

    private suspend fun waitForNextExecution() {
        val currentNextExecution = nextExecutionTime.value
        if (currentNextExecution <= now()) {
            stateMutex.withLock {
                if (nextExecutionTime.value <= now()) {
                    updateNextExecutionTimeInternal()
                }
            }
        }

        while (nextExecutionTime.value > now()) {
            // Use shorter check intervals to respond to state changes
            val waitTime =
                min(
                    CHECK_INTERVAL,
                    nextExecutionTime.value - now(),
                )
            if (waitTime > 0) {
                delay(waitTime.milliseconds)
            }
        }
    }
}
