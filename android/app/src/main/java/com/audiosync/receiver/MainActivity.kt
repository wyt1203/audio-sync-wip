package com.audiosync.receiver

import android.app.Activity
import android.content.Context
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.os.PowerManager
import android.widget.Button
import android.widget.EditText
import android.widget.TextView
import java.util.Locale

class MainActivity : Activity() {
    private lateinit var hostEdit: EditText
    private lateinit var portEdit: EditText
    private lateinit var sessionEdit: EditText
    private lateinit var passEdit: EditText
    private lateinit var startButton: Button
    private lateinit var stopButton: Button
    private lateinit var statusText: TextView

    private var receiver: AudioReceiver? = null
    private var wakeLock: PowerManager.WakeLock? = null
    private var lastStatus: String = ""

    private val handler = Handler(Looper.getMainLooper())
    private val pollRunnable = object : Runnable {
        override fun run() {
            updateStatus()
            if (receiver != null) handler.postDelayed(this, 250L)
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        setContentView(R.layout.activity_main)
        hostEdit = findViewById<EditText>(R.id.editHost)
        portEdit = findViewById<EditText>(R.id.editPort)
        sessionEdit = findViewById<EditText>(R.id.editSession)
        passEdit = findViewById<EditText>(R.id.editPassphrase)
        startButton = findViewById<Button>(R.id.buttonStart)
        stopButton = findViewById<Button>(R.id.buttonStop)
        statusText = findViewById<TextView>(R.id.textStatus)

        portEdit.setText("29162")
        sessionEdit.setText("4153594E")
        passEdit.setText("audiosync-demo-passphrase")
        hostEdit.setText("")
        stopButton.isEnabled = false

        startButton.setOnClickListener { startReceiver() }
        stopButton.setOnClickListener { stopReceiver() }
        updateStatus()
    }

    private fun startReceiver() {
        val host = hostEdit.text.toString().trim()
        val port = portEdit.text.toString().trim().toIntOrNull()
        if (port == null || port !in 1..65535) {
            statusText.text = "端口无效，应为 1..65535"
            return
        }
        val sessionId = parseSessionId(sessionEdit.text.toString())
        if (sessionId == null) {
            statusText.text = "sessionId 无效：输入 8 位十六进制（如 4153594E 或 0x4153594E）或十进制无符号 32 位整数"
            return
        }
        val passphrase = passEdit.text.toString()
        if (passphrase.isEmpty()) {
            statusText.text = "passphrase 不能为空"
            return
        }

        stopReceiverInternal(false)
        lastStatus = ""
        receiver = AudioReceiver(host, port, sessionId, passphrase).also { it.start() }
        acquireWakeLock()
        startButton.isEnabled = false
        stopButton.isEnabled = true
        handler.removeCallbacks(pollRunnable)
        handler.post(pollRunnable)
    }

    private fun stopReceiver() {
        stopReceiverInternal(true)
    }

    private fun stopReceiverInternal(updateUi: Boolean) {
        handler.removeCallbacks(pollRunnable)
        val r = receiver
        if (r != null) {
            val snap = r.snapshot()
            r.stop()
            lastStatus = formatSnapshot(snap) + "\n--- 已停止 ---"
        }
        receiver = null
        releaseWakeLock()
        if (updateUi) {
            startButton.isEnabled = true
            stopButton.isEnabled = false
            updateStatus()
        }
    }

    private fun acquireWakeLock() {
        if (wakeLock != null) return
        try {
            val pm = getSystemService(Context.POWER_SERVICE) as PowerManager
            wakeLock = pm.newWakeLock(PowerManager.PARTIAL_WAKE_LOCK, "audiosync:receiver").apply {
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

    private fun updateStatus() {
        val r = receiver
        if (r == null) {
            statusText.text = if (lastStatus.isNotEmpty()) lastStatus else defaultIdleText()
            return
        }
        statusText.text = formatSnapshot(r.snapshot())
    }

    private fun defaultIdleText(): String =
        "空闲。点击 Start 开始监听 UDP 并播放。\n" +
            "协议: 20B header / AES-256-GCM / Opus 48k stereo 16bit\n" +
            "默认: port 29162, sessionId 0x4153594E, passphrase audiosync-demo-passphrase\n" +
            "Host 留空或 0.0.0.0 表示接受任意来源；也可填发送端 IP/主机名做来源过滤。"

    private fun formatSnapshot(s: AudioReceiver.Snapshot): String {
        val sb = StringBuilder()
        sb.append("状态: ").append(s.state).append('\n')
        sb.append("解码器: ").append(s.decoderStatus).append('\n')
        sb.append("收包: ").append(s.datagrams)
            .append("  | 认证通过: ").append(s.authenticated)
            .append("  | 认证失败: ").append(s.authFailed)
            .append("  | 忽略: ").append(s.ignored).append('\n')
        sb.append("音频包: ").append(s.audioPackets)
            .append("  | 解码帧: ").append(s.decodedFrames)
            .append("  | PLC/静音帧: ").append(s.plcFrames).append('\n')
        sb.append("迟到丢弃: ").append(s.lateDropped)
            .append("  | 重复: ").append(s.duplicates).append('\n')
        sb.append("buffer: ").append(s.buffered).append(" 帧 (target ").append(s.targetFrames).append(" 帧)")
            .append("  | jitter: ").append(String.format(Locale.US, "%.1f", s.jitterMs)).append(" ms\n")
        sb.append("已出队: ").append(s.emitted).append('\n')
        if (s.lastError != null) sb.append("最近错误: ").append(s.lastError).append('\n')
        return sb.toString()
    }

    /** Accepts 0x-prefixed hex, 8-hex-digit (e.g. 4153594E), or decimal uint32. */
    private fun parseSessionId(text: String): Long? {
        val s = text.trim()
        if (s.isEmpty()) return null
        val value: Long = try {
            when {
                s.startsWith("0x", ignoreCase = true) -> s.substring(2).toLong(16)
                Regex("^[0-9a-fA-F]{8}\$").matches(s) -> s.toLong(16)
                Regex("^[0-9]+\$").matches(s) -> s.toLong(10)
                else -> return null
            }
        } catch (ignored: NumberFormatException) {
            return null
        }
        return value.takeIf { it in 0L..0xFFFFFFFFL }
    }

    override fun onDestroy() {
        stopReceiverInternal(false)
        super.onDestroy()
    }
}
