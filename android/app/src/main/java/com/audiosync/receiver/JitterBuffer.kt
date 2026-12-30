package com.audiosync.receiver

/**
 * Small adaptive reorder/playout buffer (Kotlin port of C# JitterBuffer core semantics).
 * Missing frames at their playout deadline are returned as PLC markers. Sequence math is
 * 32-bit unsigned wrap-aware via Int difference.
 */
class JitterBuffer(
    private val frameMs: Int = Protocol.FRAME_MS,
    private val minTargetFrames: Int = 2,
    private val maxTargetFrames: Int = 12,
    initialTargetFrames: Int = 3
) {
    private data class Entry(
        val payload: ByteArray,
        val timestamp: Long,
        val flags: Int,
        val arrivalNanos: Long
    )

    data class Frame(
        val sequence: Long,
        val timestamp: Long,
        val payload: ByteArray?,
        val isPlc: Boolean
    )

    data class Stats(
        val received: Long,
        val duplicates: Long,
        val lateDropped: Long,
        val plcFrames: Long,
        val emitted: Long,
        val targetFrames: Int,
        val jitterMs: Double,
        val bufferedFrames: Int
    )

    private val buffer = HashMap<Long, Entry>()
    private var started = false
    private var nextSequence = 0L
    private var startSequence = 0L
    private var startTimeNanos = 0L
    private var targetFrames = initialTargetFrames
    private var jitterMs = 0.0
    private var haveLast = false
    private var lastArrivalNanos = 0L
    private var lastSequence = 0L
    private var received = 0L
    private var duplicates = 0L
    private var lateDropped = 0L
    private var plcFrames = 0L
    private var emitted = 0L

    private fun seqDiff(a: Long, b: Long): Int = (a - b).toInt()
    private fun isBefore(a: Long, b: Long): Boolean = seqDiff(a, b) < 0

    @Synchronized
    fun offer(sequence: Long, payload: ByteArray, timestamp: Long, flags: Int, arrivalNanos: Long): Boolean {
        val seq = sequence and 0xFFFFFFFFL
        if (started && isBefore(seq, nextSequence)) {
            lateDropped++
            return false
        }
        if (buffer.containsKey(seq)) {
            duplicates++
            return false
        }
        buffer[seq] = Entry(payload, timestamp, flags, arrivalNanos)
        received++
        updateJitter(seq, arrivalNanos)
        if (!started) tryStart(arrivalNanos)
        return true
    }

    private fun updateJitter(sequence: Long, arrivalNanos: Long) {
        if (haveLast) {
            val arrivalDeltaMs = (arrivalNanos - lastArrivalNanos) / 1_000_000.0
            val mediaDeltaMs = seqDiff(sequence, lastSequence).toDouble() * frameMs
            val sample = kotlin.math.abs(arrivalDeltaMs - mediaDeltaMs)
            jitterMs += (sample - jitterMs) / 16.0
            val desired = kotlin.math.ceil((2.0 * jitterMs + frameMs) / frameMs).toInt()
                .coerceIn(minTargetFrames, maxTargetFrames)
            if (desired > targetFrames) targetFrames = minOf(desired, targetFrames + 2)
            else if (desired < targetFrames - 1) targetFrames--
        }
        haveLast = true
        lastArrivalNanos = arrivalNanos
        lastSequence = sequence
    }

    private fun tryStart(nowNanos: Long) {
        if (buffer.isEmpty()) return
        var minSequence: Long? = null
        for (seq in buffer.keys) {
            val current = minSequence
            if (current == null || seqDiff(seq, current) < 0) minSequence = seq
        }
        val minSeq = minSequence ?: return
        val oldestArrival = buffer[minSeq]?.arrivalNanos ?: return
        val targetMs = targetFrames * frameMs
        val enoughPackets = buffer.size >= targetFrames
        val waitedLongEnough = (nowNanos - oldestArrival) >= targetMs * 1_000_000L
        if (!enoughPackets && !waitedLongEnough) return
        started = true
        nextSequence = minSeq
        startSequence = minSeq
        startTimeNanos = oldestArrival + targetMs * 1_000_000L
    }

    /** Returns the next frame when due; null when nothing is due yet or playout has not started. */
    @Synchronized
    fun tryPop(nowNanos: Long): Frame? {
        if (!started) {
            if (buffer.isNotEmpty()) tryStart(nowNanos)
            if (!started) return null
        }
        val dueNanos = startTimeNanos + seqDiff(nextSequence, startSequence).toLong() * frameMs * 1_000_000L
        if (nowNanos < dueNanos) return null
        val seq = nextSequence
        val entry = buffer.remove(seq)
        nextSequence = (nextSequence + 1) and 0xFFFFFFFFL
        emitted++
        return if (entry != null) {
            Frame(seq, entry.timestamp, entry.payload, false)
        } else {
            plcFrames++
            Frame(seq, 0L, null, true)
        }
    }

    @Synchronized
    fun bufferedFrames(): Int = buffer.size

    @Synchronized
    fun stats(): Stats = Stats(
        received = received,
        duplicates = duplicates,
        lateDropped = lateDropped,
        plcFrames = plcFrames,
        emitted = emitted,
        targetFrames = targetFrames,
        jitterMs = jitterMs,
        bufferedFrames = buffer.size
    )
}
