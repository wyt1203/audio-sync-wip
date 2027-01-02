package com.audiosync.receiver

import android.Manifest
import android.app.Activity
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.nsd.NsdManager
import android.net.nsd.NsdServiceInfo
import android.os.Build
import android.os.Bundle
import android.os.Handler
import android.os.Looper
import android.widget.Button
import android.widget.EditText
import android.widget.LinearLayout
import android.widget.TextView
import java.net.Inet4Address
import java.util.ArrayDeque
import java.util.Locale

class MainActivity : Activity() {
    private lateinit var hostEdit: EditText
    private lateinit var portEdit: EditText
    private lateinit var sessionEdit: EditText
    private lateinit var passEdit: EditText
    private lateinit var startButton: Button
    private lateinit var stopButton: Button
    private lateinit var statusText: TextView
    private lateinit var buttonDiscover: Button
    private lateinit var textDiscovery: TextView
    private lateinit var discoveryList: LinearLayout

    private var pendingStart: Intent? = null
    private val handler = Handler(Looper.getMainLooper())

    // NsdManager discovery state (all mutated on the main thread).
    private var nsdManager: NsdManager? = null
    private var discovering = false
    private val discoveredHosts = LinkedHashMap<String, DiscoveredHost>()
    private val resolveQueue = ArrayDeque<NsdServiceInfo>()
    private val queuedNames = HashSet<String>()
    private var resolveInFlight = false
    private var resolveToken = 0
    private var discoveryStatus = "尚未发现主机。点击 Discover 搜索 _audiosync._tcp"

    private data class DiscoveredHost(val name: String, val host: String, val port: Int)

    private val pollRunnable = object : Runnable {
        override fun run() {
            updateStatus()
            handler.postDelayed(this, 250L)
        }
    }

    private val discoveryListener = object : NsdManager.DiscoveryListener {
        override fun onDiscoveryStarted(regType: String) {
            runOnUiThread {
                if (discovering) {
                    discoveryStatus = "正在发现 " + SERVICE_TYPE + "…"
                    updateDiscoveryUi()
                }
            }
        }

        override fun onServiceFound(serviceInfo: NsdServiceInfo) {
            runOnUiThread {
                if (discovering) handleServiceFound(serviceInfo)
            }
        }

        override fun onServiceLost(serviceInfo: NsdServiceInfo) {
            runOnUiThread {
                if (discovering) handleServiceLost(serviceInfo)
            }
        }

        override fun onDiscoveryStopped(serviceType: String) {
            runOnUiThread {
                if (discovering) {
                    discovering = false
                    discoveryStatus = "发现已停止"
                    updateDiscoveryUi()
                }
            }
        }

        override fun onStartDiscoveryFailed(serviceType: String, errorCode: Int) {
            runOnUiThread {
                discovering = false
                resolveToken++
                resolveInFlight = false
                discoveryStatus = "启动发现失败 (code=" + errorCode + ")"
                updateDiscoveryUi()
            }
        }

        override fun onStopDiscoveryFailed(serviceType: String, errorCode: Int) {
            runOnUiThread {
                discoveryStatus = "停止发现失败 (code=" + errorCode + ")"
                updateDiscoveryUi()
            }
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
        buttonDiscover = findViewById<Button>(R.id.buttonDiscover)
        textDiscovery = findViewById<TextView>(R.id.textDiscovery)
        discoveryList = findViewById<LinearLayout>(R.id.discoveryList)

        portEdit.setText("29162")
        sessionEdit.setText("4153594E")
        passEdit.setText("audiosync-demo-passphrase")
        hostEdit.setText("")
        stopButton.isEnabled = false

        startButton.setOnClickListener { startReceiver() }
        stopButton.setOnClickListener { stopReceiver() }
        buttonDiscover.setOnClickListener { toggleDiscovery() }
        nsdManager = getSystemService(Context.NSD_SERVICE) as? NsdManager
        updateDiscoveryUi()
        updateStatus()
    }

    override fun onResume() {
        super.onResume()
        updateStatus()
        handler.removeCallbacks(pollRunnable)
        handler.post(pollRunnable)
    }

    override fun onPause() {
        handler.removeCallbacks(pollRunnable)
        super.onPause()
    }

    override fun onDestroy() {
        if (discovering) stopDiscovery()
        handler.removeCallbacks(pollRunnable)
        super.onDestroy()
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

        val intent = Intent(this, ReceiverService::class.java)
            .setAction(ReceiverService.ACTION_START)
            .putExtra(ReceiverService.EXTRA_HOST, host)
            .putExtra(ReceiverService.EXTRA_PORT, port)
            .putExtra(ReceiverService.EXTRA_SESSION_ID, sessionId)
            .putExtra(ReceiverService.EXTRA_PASSPHRASE, passphrase)

        if (Build.VERSION.SDK_INT >= 33 &&
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) != PackageManager.PERMISSION_GRANTED
        ) {
            pendingStart = intent
            statusText.text = "请求通知权限…（拒绝后服务仍可运行，但通知可能不显示）"
            requestPermissions(arrayOf(Manifest.permission.POST_NOTIFICATIONS), REQUEST_POST_NOTIFICATIONS)
            return
        }
        launchReceiverService(intent)
    }

    override fun onRequestPermissionsResult(
        requestCode: Int,
        permissions: Array<out String>,
        grantResults: IntArray
    ) {
        super.onRequestPermissionsResult(requestCode, permissions, grantResults)
        if (requestCode == REQUEST_POST_NOTIFICATIONS) {
            val intent = pendingStart
            pendingStart = null
            if (intent != null) launchReceiverService(intent)
        }
    }

    private fun launchReceiverService(intent: Intent) {
        try {
            startForegroundService(intent)
            statusText.text = "正在启动接收服务…"
        } catch (e: Exception) {
            statusText.text = "启动接收服务失败: " + (e.message ?: e.javaClass.simpleName)
        }
    }

    private fun stopReceiver() {
        try {
            stopService(Intent(this, ReceiverService::class.java))
            statusText.text = "正在停止接收服务…"
        } catch (e: Exception) {
            statusText.text = "停止接收服务失败: " + (e.message ?: e.javaClass.simpleName)
        }
    }

    private fun updateStatus() {
        val st = ReceiverService.state
        startButton.isEnabled = !st.running
        stopButton.isEnabled = st.running
        val snap = st.snapshot
        statusText.text = when {
            snap != null -> {
                val sb = StringBuilder(formatSnapshot(snap))
                if (!st.running) sb.append("\n--- 已停止 ---")
                if (st.message.isNotEmpty() && st.message != "已停止") sb.append('\n').append(st.message)
                sb.toString()
            }
            st.message.isNotEmpty() -> st.message
            else -> defaultIdleText()
        }
    }

    private fun defaultIdleText(): String =
        "空闲。点击 Start 启动前台服务并监听 UDP；通知栏可查看状态并 Stop。\n" +
            "协议: 20B header / AES-256-GCM / Opus 48k stereo 16bit\n" +
            "默认: port 29162, sessionId 0x4153594E, passphrase audiosync-demo-passphrase\n" +
            "Host 留空或 0.0.0.0 表示接受任意来源；也可用 Discover 发现 _audiosync._tcp 主机。" +
            "服务使用 mediaPlayback 前台服务类型；Android 13+ 通知权限用于显示持续通知。"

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

    // ---------- NsdManager discovery (_audiosync._tcp) ----------

    private fun toggleDiscovery() {
        if (discovering) stopDiscovery() else startDiscovery()
    }

    private fun startDiscovery() {
        val nm = nsdManager
        if (nm == null) {
            discoveryStatus = "NsdManager 不可用"
            updateDiscoveryUi()
            return
        }
        discoveredHosts.clear()
        rebuildDiscoveryList()
        resolveQueue.clear()
        queuedNames.clear()
        resolveInFlight = false
        resolveToken++
        discovering = true
        discoveryStatus = "正在发现 " + SERVICE_TYPE + "…"
        updateDiscoveryUi()
        try {
            nm.discoverServices(SERVICE_TYPE, NsdManager.PROTOCOL_DNS_SD, discoveryListener)
        } catch (e: Exception) {
            discovering = false
            discoveryStatus = "启动发现失败: " + (e.message ?: e.javaClass.simpleName)
            updateDiscoveryUi()
        }
    }

    private fun stopDiscovery() {
        if (!discovering) return
        discovering = false
        resolveToken++
        resolveInFlight = false
        resolveQueue.clear()
        queuedNames.clear()
        try {
            nsdManager?.stopServiceDiscovery(discoveryListener)
        } catch (ignored: Exception) {
        }
        discoveryStatus = "发现已停止（保留列表，点击条目填入）"
        updateDiscoveryUi()
    }

    private fun handleServiceFound(serviceInfo: NsdServiceInfo) {
        if (!discovering) return
        val name = serviceInfo.serviceName ?: return
        if (discoveredHosts.containsKey(name) || queuedNames.contains(name)) return
        queuedNames.add(name)
        resolveQueue.add(serviceInfo)
        discoveryStatus = "发现 " + name + "，解析中…"
        updateDiscoveryUi()
        processResolveQueue()
    }

    private fun handleServiceLost(serviceInfo: NsdServiceInfo) {
        val name = serviceInfo.serviceName ?: return
        val removed = discoveredHosts.remove(name)
        val queued = queuedNames.remove(name)
        resolveQueue.removeAll { it.serviceName == name }
        if (removed != null || queued) {
            rebuildDiscoveryList()
            discoveryStatus = "服务离开: " + name
            updateDiscoveryUi()
        }
    }

    /** Resolve one service at a time (Android 12+ limits concurrent resolves); 5 s timeout per item. */
    private fun processResolveQueue() {
        if (resolveInFlight) return
        val nm = nsdManager
        if (nm == null) {
            resolveQueue.clear()
            queuedNames.clear()
            resolveInFlight = false
            discoveryStatus = "NsdManager 不可用"
            updateDiscoveryUi()
            return
        }
        while (!resolveInFlight) {
            val info = resolveQueue.poll() ?: return
            val name = info.serviceName ?: continue
            if (!discovering || discoveredHosts.containsKey(name)) {
                queuedNames.remove(name)
                continue
            }
            resolveInFlight = true
            val token = ++resolveToken
            discoveryStatus = "解析 " + name + "…"
            updateDiscoveryUi()
            val timeout = Runnable {
                if (resolveInFlight && resolveToken == token) {
                    resolveInFlight = false
                    queuedNames.remove(name)
                    resolveToken++
                    discoveryStatus = "解析超时: " + name
                    updateDiscoveryUi()
                    processResolveQueue()
                }
            }
            handler.postDelayed(timeout, RESOLVE_TIMEOUT_MS)
            try {
                nm.resolveService(info, object : NsdManager.ResolveListener {
                    override fun onResolveFailed(serviceInfo: NsdServiceInfo, errorCode: Int) {
                        runOnUiThread {
                            if (resolveInFlight && resolveToken == token) {
                                handler.removeCallbacks(timeout)
                                resolveInFlight = false
                                resolveToken++
                                queuedNames.remove(name)
                                discoveryStatus = "解析失败(" + errorCode + "): " + name
                                updateDiscoveryUi()
                                processResolveQueue()
                            }
                        }
                    }

                    override fun onServiceResolved(serviceInfo: NsdServiceInfo) {
                        runOnUiThread {
                            if (resolveInFlight && resolveToken == token) {
                                handler.removeCallbacks(timeout)
                                resolveInFlight = false
                                resolveToken++
                                queuedNames.remove(name)
                                val resolvedName = serviceInfo.serviceName ?: name
                                val host = extractHost(serviceInfo)
                                val p = serviceInfo.port
                                if (host != null && p in 1..65535) {
                                    discoveredHosts[resolvedName] = DiscoveredHost(resolvedName, host, p)
                                    discoveryStatus = "发现主机: " + resolvedName + " " + host + ":" + p
                                } else {
                                    discoveryStatus = "解析无有效地址: " + resolvedName
                                }
                                rebuildDiscoveryList()
                                updateDiscoveryUi()
                                processResolveQueue()
                            }
                        }
                    }
                })
                return
            } catch (e: Exception) {
                handler.removeCallbacks(timeout)
                resolveInFlight = false
                resolveToken++
                queuedNames.remove(name)
                discoveryStatus = "解析异常: " + (e.message ?: e.javaClass.simpleName) + " (" + name + ")"
                updateDiscoveryUi()
            }
        }
    }

    @Suppress("DEPRECATION")
    private fun extractHost(info: NsdServiceInfo): String? {
        if (Build.VERSION.SDK_INT >= 34) {
            try {
                val list = info.hostAddresses
                val pick = list.firstOrNull { it is Inet4Address } ?: list.firstOrNull()
                if (pick != null) return pick.hostAddress
            } catch (ignored: Exception) {
            }
        }
        return try {
            info.host?.hostAddress
        } catch (ignored: Exception) {
            null
        }
    }

    private fun rebuildDiscoveryList() {
        discoveryList.removeAllViews()
        for (h in discoveredHosts.values) {
            val b = Button(this)
            b.text = h.name + "\n" + h.host + ":" + h.port
            b.isAllCaps = false
            b.setOnClickListener {
                hostEdit.setText(h.host)
                portEdit.setText(h.port.toString())
                statusText.text = "已填入主机 " + h.name + " (" + h.host + ":" + h.port + ")"
            }
            discoveryList.addView(
                b,
                LinearLayout.LayoutParams(LinearLayout.LayoutParams.MATCH_PARENT, LinearLayout.LayoutParams.WRAP_CONTENT)
            )
        }
    }

    private fun updateDiscoveryUi() {
        buttonDiscover.text = if (discovering) "Stop Discover" else "Discover LAN hosts"
        textDiscovery.text = if (discoveredHosts.isNotEmpty()) {
            discoveryStatus + "\n点击下方条目填入 host/port"
        } else {
            discoveryStatus
        }
    }

    companion object {
        private const val REQUEST_POST_NOTIFICATIONS = 1001
        private const val SERVICE_TYPE = "_audiosync._tcp"
        private const val RESOLVE_TIMEOUT_MS = 5000L
    }
}
