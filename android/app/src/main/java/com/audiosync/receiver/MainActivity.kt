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
import java.net.DatagramSocket
import java.net.Inet4Address
import java.util.ArrayDeque
import java.util.Base64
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
    private lateinit var pairingUriEdit: EditText
    private lateinit var pairButton: Button
    private lateinit var pairingStatusText: TextView

    private var pendingStart: Intent? = null
    private val handler = Handler(Looper.getMainLooper())

    // Control-plane pairing state. The TLS/approval/session flow runs on a background thread;
    // UI updates are posted to the main thread via postPairingUi().
    @Volatile
    private var pairingInProgress = false
    @Volatile
    private var pairingCancelled = false
    @Volatile
    private var currentControlClient: ControlTlsClient? = null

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
        pairingUriEdit = findViewById<EditText>(R.id.editPairingUri)
        pairButton = findViewById<Button>(R.id.buttonPairConnect)
        pairingStatusText = findViewById<TextView>(R.id.textPairingStatus)

        portEdit.setText("29162")
        sessionEdit.setText("4153594E")
        passEdit.setText("audiosync-demo-passphrase")
        hostEdit.setText("")
        stopButton.isEnabled = false

        startButton.setOnClickListener { startReceiver() }
        stopButton.setOnClickListener { stopReceiver() }
        buttonDiscover.setOnClickListener { toggleDiscovery() }
        pairButton.setOnClickListener { startPairing() }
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
        cancelPairingIfNeeded()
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

        requestStartReceiverService(intent)
    }

    /** Starts ReceiverService, first asking for POST_NOTIFICATIONS on API 33+ when needed. */
    private fun requestStartReceiverService(intent: Intent) {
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
        if (cancelPairingIfNeeded()) {
            pairingStatusText.text = "已取消配对"
        }
        try {
            stopService(Intent(this, ReceiverService::class.java))
            statusText.text = "正在停止接收服务…"
        } catch (e: Exception) {
            statusText.text = "停止接收服务失败: " + (e.message ?: e.javaClass.simpleName)
        }
    }

    private fun cancelPairingIfNeeded(): Boolean {
        if (!pairingInProgress) return false
        pairingCancelled = true
        try {
            currentControlClient?.close()
        } catch (ignored: Exception) {
        }
        return true
    }

    private fun updateStatus() {
        val st = ReceiverService.state
        updateControlUi()
        val snap = st.snapshot
        statusText.text = when {
            snap != null -> {
                val sb = StringBuilder(formatSnapshot(snap, st.backend))
                if (!st.running) sb.append("\n--- 已停止 ---")
                if (st.message.isNotEmpty() && st.message != "已停止") sb.append('\n').append(st.message)
                sb.toString()
            }
            st.message.isNotEmpty() -> st.message
            else -> defaultIdleText()
        }
    }

    private fun updateControlUi() {
        val running = ReceiverService.state.running
        pairButton.isEnabled = !pairingInProgress
        startButton.isEnabled = !running && !pairingInProgress
        stopButton.isEnabled = running || pairingInProgress
    }

    private fun defaultIdleText(): String =
        "空闲。粘贴主机 QR 的 Pairing URI 后点击 Pair & connect（TLS 1.3 配对/审批/会话）；" +
            "或点击 Start 走旧的手动 UDP + passphrase 路径。通知栏可查看状态并 Stop。\n" +
            "协议: 20B header / AES-256-GCM / Opus 48k stereo 16bit\n" +
            "默认: port 29162, sessionId 0x4153594E, passphrase audiosync-demo-passphrase\n" +
            "Host 留空或 0.0.0.0 表示接受任意来源；也可用 Discover 发现 _audiosync._tcp 主机。" +
            "Rust JNI（libaudiosync_core.so）可用时优先使用原生接收核心，否则回退纯 Kotlin 接收。" +
            "服务使用 mediaPlayback 前台服务类型；Android 13+ 通知权限用于显示持续通知。"

    private fun formatSnapshot(s: AudioReceiver.Snapshot, backend: String = ""): String {
        val sb = StringBuilder()
        if (backend.isNotEmpty()) {
            sb.append("后端: ").append(if (backend == "rust") "Rust JNI (libaudiosync_core)" else "Kotlin (fallback)").append('\n')
        }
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

    // ---------- Control-plane pairing (TLS 1.3 + SPKI pin) ----------

    private fun startPairing() {
        if (pairingInProgress) return
        val uriText = pairingUriEdit.text.toString().trim()
        if (uriText.isEmpty()) {
            pairingStatusText.text = "请粘贴主机 QR 中的 Pairing URI"
            return
        }
        val pairing = try {
            PairingUri.parse(uriText)
        } catch (e: ControlException) {
            pairingStatusText.text = "Pairing URI 无效：" + formatPairingError(e)
            return
        }
        val expired = pairing.isExpired()
        val token = if (expired) null else pairing.token
        pairingInProgress = true
        pairingCancelled = false
        updateControlUi()
        pairingStatusText.text = if (expired) {
            "Pairing URI 已过期（exp=" + pairing.expiresAtUnix + "），尝试无 token 受信重连…"
        } else {
            "正在连接 " + pairing.host + ":" + pairing.port + "（TLS 1.3 + SPKI pin）…"
        }
        val thread = Thread({ runPairing(pairing, token) }, "audiosync-pair")
        thread.start()
    }

    private fun runPairing(pairing: PairingUri, token: String?) {
        var client: ControlTlsClient? = null
        try {
            if (pairingCancelled) return
            val identity = DeviceIdentity.loadOrCreate(filesDir)
            if (pairingCancelled) return
            val udpPort = allocateUdpPort()
            if (pairingCancelled) return
            val created = ControlTlsClient(pairing.host, pairing.port, pairing.hostId, identity)
            client = created
            currentControlClient = created
            if (pairingCancelled) return
            postPairingUi { pairingStatusText.text = "正在建立 TLS 1.3 控制连接（SPKI pin）…" }
            created.connect()
            if (pairingCancelled) return
            postPairingUi { pairingStatusText.text = "TLS 1.3 已连接，发送 RequestConnection…" }
            val approval = created.requestConnection(pairingDisplayName(), token)
            if (pairingCancelled) return
            val approvalMessage = "Waiting for host approval… 等待主机审批（approvalId=" + approval.approvalId + "）"
            postPairingUi { pairingStatusText.text = approvalMessage }
            var lastStatus: String? = null
            val outcome = created.watchApproval(approval.approvalId) { event ->
                if (event.status != lastStatus) {
                    lastStatus = event.status
                    val messageText = when (event.status) {
                        "pending" -> "Waiting for host approval… 等待主机审批…"
                        "approved" -> "主机已批准，正在创建会话…"
                        "denied" -> "主机已拒绝配对请求"
                        "expired" -> "审批请求已过期"
                        else -> "审批状态：" + event.status
                    }
                    postPairingUi { pairingStatusText.text = messageText }
                }
            }
            if (pairingCancelled) return
            when (outcome.status) {
                "approved" -> {
                    // proceed to CreateSession
                }
                "denied" -> throw ControlException("approval_denied", "主机拒绝了配对请求")
                "expired" -> throw ControlException("approval_expired", "审批请求已过期")
                else -> throw ControlException("approval_" + outcome.status, "审批未通过：" + outcome.status)
            }
            postPairingUi { pairingStatusText.text = "已批准，发送 CreateSession（UDP 端口 " + udpPort + "）…" }
            val grant = created.createSession(approval.approvalId, udpPort)
            if (pairingCancelled) return
            val secretB64 = Base64.getEncoder().encodeToString(grant.sessionSecret)
            val intent = Intent(this, ReceiverService::class.java)
                .setAction(ReceiverService.ACTION_START)
                .putExtra(ReceiverService.EXTRA_HOST, pairing.host)
                .putExtra(ReceiverService.EXTRA_PORT, udpPort)
                .putExtra(ReceiverService.EXTRA_SESSION_ID, grant.sessionId)
                .putExtra(ReceiverService.EXTRA_SESSION_SECRET_B64, secretB64)
            val successText = String.format(
                Locale.US,
                "会话已建立：sessionId=0x%08X，UDP 端口 %d，host %s。正在启动接收服务…",
                grant.sessionId,
                udpPort,
                pairing.host
            )
            postPairingUi {
                if (pairingCancelled) return@postPairingUi
                pairingStatusText.text = successText
                requestStartReceiverService(intent)
            }
        } catch (e: Exception) {
            if (!pairingCancelled) {
                val errorText = "Pair & connect 失败：" + formatPairingError(e)
                postPairingUi { pairingStatusText.text = errorText }
            } else {
                postPairingUi { pairingStatusText.text = "配对已取消" }
            }
        } finally {
            try {
                client?.close()
            } catch (ignored: Exception) {
            }
            if (currentControlClient === client) currentControlClient = null
            postPairingUi {
                pairingInProgress = false
                pairingCancelled = false
                updateControlUi()
            }
        }
    }

    private fun postPairingUi(action: () -> Unit) {
        handler.post {
            if (!isFinishing && !isDestroyed) action()
        }
    }

    private fun allocateUdpPort(): Int {
        var socket: DatagramSocket? = null
        try {
            socket = DatagramSocket(0)
            return socket.localPort
        } catch (e: Exception) {
            throw ControlException("udp_port_unavailable", "无法分配本机 UDP 端口：" + (e.message ?: e.javaClass.simpleName), e)
        } finally {
            try {
                socket?.close()
            } catch (ignored: Exception) {
            }
        }
    }

    private fun pairingDisplayName(): String {
        val model = (Build.MODEL ?: "").trim()
        val raw = if (model.isEmpty()) "Android" else "Android " + model
        val clean = raw.filter { !it.isISOControl() }.trim()
        if (clean.isEmpty()) return "Android"
        if (clean.codePointCount(0, clean.length) <= 128) return clean
        val end = clean.offsetByCodePoints(0, 128)
        val cut = clean.substring(0, end).trim()
        return if (cut.isEmpty()) "Android" else cut
    }

    private fun formatPairingError(e: Exception): String = when (e) {
        is ControlException -> e.code + ": " + (e.message ?: "control error")
        else -> e.message ?: e.javaClass.simpleName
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
