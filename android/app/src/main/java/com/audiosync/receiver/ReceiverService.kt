package com.audiosync.receiver

import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.Handler
import android.os.IBinder
import android.os.Looper
import android.os.PowerManager
import java.util.Base64

/**
 * Foreground service that owns the UDP/Opus/AudioTrack receiver. It keeps the audio path alive and
 * shows an ongoing notification (with a Stop action). Started from MainActivity (visible), so the
 * Android 14+ foreground-service start restrictions are respected; manifest declares
 * foregroundServiceType="mediaPlayback" and FOREGROUND_SERVICE_MEDIA_PLAYBACK.
 */
class ReceiverService : Service() {
    data class ServiceState(
        val running: Boolean,
        val snapshot: AudioReceiver.Snapshot?,
        val message: String,
        val backend: String = ""
    )

    private var receiver: ReceiverBackend? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var foregroundStarted = false
    private lateinit var notificationManager: NotificationManager
    private val handler = Handler(Looper.getMainLooper())

    private val ticker = object : Runnable {
        override fun run() {
            val r = receiver
            if (r == null) return
            publishSnapshot(r.snapshot(), r.backendName)
            updateNotification()
            handler.postDelayed(this, 500L)
        }
    }

    override fun onCreate() {
        super.onCreate()
        notificationManager = getSystemService(Context.NOTIFICATION_SERVICE) as NotificationManager
        createChannel()
    }

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        val action = intent?.action
        if (action == ACTION_STOP) {
            val backend = receiver?.backendName ?: state.backend
            val snap = stopReceiverOnly()
            state = ServiceState(false, snap, "已停止", backend)
            removeForeground()
            stopSelf()
            return START_NOT_STICKY
        }
        if (action != ACTION_START) {
            stopSelf()
            return START_NOT_STICKY
        }

        // Must call startForeground within 5 s after startForegroundService(), even if extras are bad.
        state = ServiceState(true, null, "正在启动…")
        if (!beginForeground()) return START_NOT_STICKY
        val startIntent = intent ?: return START_NOT_STICKY
        val host = startIntent.getStringExtra(EXTRA_HOST) ?: ""
        val port = startIntent.getIntExtra(EXTRA_PORT, Protocol.DEFAULT_PORT)
        val sessionId = startIntent.getLongExtra(EXTRA_SESSION_ID, Protocol.DEFAULT_SESSION_ID)
        val passphrase = startIntent.getStringExtra(EXTRA_PASSPHRASE) ?: ""
        val sessionSecretB64 = startIntent.getStringExtra(EXTRA_SESSION_SECRET_B64)
        if (port !in 1..65535 || (passphrase.isEmpty() && sessionSecretB64 == null)) {
            state = ServiceState(false, null, "启动失败：端口或凭据无效")
            removeForeground()
            stopSelf()
            return START_NOT_STICKY
        }
        try {
            if (sessionSecretB64 != null) {
                // Control-plane session: 32-byte sessionSecret from CreateSessionResult (standard base64).
                val secret = try {
                    Base64.getDecoder().decode(sessionSecretB64)
                } catch (e: IllegalArgumentException) {
                    null
                }
                if (secret == null || secret.size != 32) {
                    state = ServiceState(false, null, "启动失败：会话密钥无效（需要 32 字节标准 Base64）")
                    removeForeground()
                    stopSelf()
                    return START_NOT_STICKY
                }
                startReceiverWithSecret(host, port, sessionId, secret)
            } else {
                startReceiver(host, port, sessionId, passphrase)
            }
        } catch (e: Exception) {
            state = ServiceState(false, null, "启动失败：" + (e.message ?: e.javaClass.simpleName))
            removeForeground()
            stopSelf()
            return START_NOT_STICKY
        }
        return START_NOT_STICKY
    }

    private fun startReceiver(host: String, port: Int, sessionId: Long, passphrase: String) {
        // Manual mode: same SHA-256(passphrase) derivation as AudioReceiver's legacy constructor.
        val secret = Protocol.deriveSecret(passphrase)
        startReceiverInternal(host, port, sessionId, secret)
    }

    private fun startReceiverWithSecret(host: String, port: Int, sessionId: Long, secret: ByteArray) {
        startReceiverInternal(host, port, sessionId, secret)
    }

    /**
     * Prefers the Rust JNI receiver whenever libaudiosync_core.so was loaded; otherwise falls back
     * to the pure-Kotlin AudioReceiver. Both backends take the same 32-byte raw secret and share
     * AudioReceiver.Snapshot / ReceiverBackend, so notification, Stop and WakeLock logic is shared.
     */
    private fun startReceiverInternal(host: String, port: Int, sessionId: Long, secret: ByteArray) {
        // Starting a new session replaces the previous one.
        stopReceiverOnly()
        state = ServiceState(true, null, "正在启动 UDP " + port + "…")
        acquireWakeLock()
        val r: ReceiverBackend = if (NativeCore.available) {
            RustAudioReceiver(host, port, sessionId, secret)
        } else {
            AudioReceiver(host, port, sessionId, secret)
        }
        receiver = r
        state = ServiceState(true, null, "正在启动 UDP " + port + "…", r.backendName)
        r.start()
        handler.removeCallbacks(ticker)
        handler.post(ticker)
    }

    /** Stops the AudioReceiver/wake lock; returns the last snapshot. Does not change foreground state. */
    private fun stopReceiverOnly(): AudioReceiver.Snapshot? {
        handler.removeCallbacks(ticker)
        val r = receiver
        receiver = null
        val snap = if (r != null) {
            val s = r.snapshot()
            r.stop()
            s
        } else {
            null
        }
        releaseWakeLock()
        return snap
    }

    private fun publishSnapshot(snap: AudioReceiver.Snapshot, backend: String = "") {
        state = ServiceState(true, snap, "", backend)
    }

    private fun beginForeground(): Boolean {
        createChannel()
        val notification = buildNotification()
        try {
            if (Build.VERSION.SDK_INT >= 29) {
                startForeground(
                    NOTIFICATION_ID,
                    notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK
                )
            } else {
                startForeground(NOTIFICATION_ID, notification)
            }
            foregroundStarted = true
            return true
        } catch (e: Exception) {
            foregroundStarted = false
            state = ServiceState(false, null, "前台服务启动失败: " + (e.message ?: e.javaClass.simpleName))
            removeForeground()
            stopSelf()
            return false
        }
    }

    private fun removeForeground() {
        handler.removeCallbacks(ticker)
        if (foregroundStarted) {
            try {
                stopForeground(Service.STOP_FOREGROUND_REMOVE)
            } catch (ignored: Exception) {
            }
            foregroundStarted = false
        }
        try {
            notificationManager.cancel(NOTIFICATION_ID)
        } catch (ignored: Exception) {
        }
    }

    private fun createChannel() {
        val channel = NotificationChannel(
            CHANNEL_ID,
            "AudioSync 接收",
            NotificationManager.IMPORTANCE_LOW
        )
        channel.description = "AudioSync 音频接收状态与停止操作"
        channel.setShowBadge(false)
        notificationManager.createNotificationChannel(channel)
    }

    private fun buildNotification(): Notification {
        val st = state
        val snap = st.snapshot
        val backendLabel = when (st.backend) {
            "rust" -> " · Rust JNI"
            "kotlin" -> " · Kotlin"
            else -> ""
        }
        val text = when {
            snap != null -> "收包 " + snap.datagrams +
                " | 认证失败 " + snap.authFailed +
                " | PLC " + snap.plcFrames +
                " | buffer " + snap.buffered + "/" + snap.targetFrames +
                (if (snap.lastError != null) " | " + snap.lastError else "")
            st.message.isNotEmpty() -> st.message
            else -> "正在启动…"
        }
        val openIntent = PendingIntent.getActivity(
            this,
            0,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val stopIntent = PendingIntent.getService(
            this,
            1,
            Intent(this, ReceiverService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE
        )
        val builder = Notification.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_stat_audio)
            .setContentTitle("AudioSync 接收中" + backendLabel)
            .setContentText(text)
            .setContentIntent(openIntent)
            .setOngoing(true)
            .setOnlyAlertOnce(true)
            .setCategory(Notification.CATEGORY_SERVICE)
            .addAction(android.R.drawable.ic_menu_close_clear_cancel, "Stop", stopIntent)
        if (Build.VERSION.SDK_INT >= 31) {
            builder.setForegroundServiceBehavior(Notification.FOREGROUND_SERVICE_IMMEDIATE)
        }
        return builder.build()
    }

    private fun updateNotification() {
        if (!foregroundStarted) return
        try {
            notificationManager.notify(NOTIFICATION_ID, buildNotification())
        } catch (ignored: Exception) {
            // Android 13+ may deny POST_NOTIFICATIONS; the foreground service still runs.
        }
    }

    private fun acquireWakeLock() {
        if (wakeLock != null) return
        try {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "audiosync:receiver-service").apply {
                setReferenceCounted(false)
                acquire()
            }
        } catch (ignored: Exception) {
            wakeLock = null
        }
    }

    private fun releaseWakeLock() {
        try {
            wakeLock?.release()
        } catch (ignored: Exception) {
        }
        wakeLock = null
    }

    override fun onDestroy() {
        handler.removeCallbacks(ticker)
        val backend = receiver?.backendName ?: state.backend
        if (receiver != null) {
            val snap = stopReceiverOnly()
            state = ServiceState(false, snap, "已停止", backend)
        } else if (state.running) {
            state = ServiceState(false, null, "已停止", backend)
        }
        removeForeground()
        super.onDestroy()
    }

    companion object {
        const val ACTION_START = "com.audiosync.receiver.action.START"
        const val ACTION_STOP = "com.audiosync.receiver.action.STOP"
        const val EXTRA_HOST = "host"
        const val EXTRA_PORT = "port"
        const val EXTRA_SESSION_ID = "sessionId"
        const val EXTRA_PASSPHRASE = "passphrase"
        const val EXTRA_SESSION_SECRET_B64 = "sessionSecretB64"
        private const val CHANNEL_ID = "audiosync_receiver"
        private const val NOTIFICATION_ID = 1001

        /** Static state bridge read by MainActivity (framework-only, no LocalBroadcastManager dependency). */
        @Volatile
        var state: ServiceState = ServiceState(false, null, "")
    }
}
