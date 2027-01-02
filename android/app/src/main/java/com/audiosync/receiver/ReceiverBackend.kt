package com.audiosync.receiver

/**
 * Common lifecycle surface for the pure-Kotlin media receiver and the Rust JNI receiver.
 * Both return AudioReceiver.Snapshot so ReceiverService and the UI stay compatible.
 */
interface ReceiverBackend {
    /** Short backend tag ("rust" or "kotlin") shown in the notification/status. */
    val backendName: String
        get() = "kotlin"

    fun start()

    fun stop()

    fun snapshot(): AudioReceiver.Snapshot
}
