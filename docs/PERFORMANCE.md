# AudioSync 性能预算与测量方法（开屏 / 启动 / 延迟 / 内存 / CPU）

> 状态：**性能工程规范（task-23）**。本文中的“≤ / ≥”数值均为**预算硬目标（gates）**，不是已测结果。
> 当前仓库的 .NET 9 原型与进行中的 Rust 原生核心**尚未提供可引用的性能基线数据**；任何未经本文方法测得的数字不得写入 README、Release 或对外材料。
> 相关脚本：`scripts/measure_android_startup.ps1`、`scripts/measure_latency_template.py`。协议与帧格式见 `docs/PROTOCOL.md`。

## 1. 指标定义与硬目标

### 1.1 开屏首帧 / 启动

| 指标 | 口径（必须按此边界报告） | 硬目标 |
|---|---|---|
| 桌面开屏首帧（冷） | Windows/macOS/Linux 桌面宿主：从进程创建（CreateProcess / execve，ETW/QPC 或进程启动时间）到**首帧 UI 实际呈现**（PresentMon 的 first present / DWM 帧 / macOS first frame）。真冷 = 重启或清空文件缓存后首次启动；进程冷 = 应用未运行、无后台进程（须注明是哪一种） | **≤ 150 ms** |
| 桌面开屏首帧（热） | 进程和窗口仍在（如最小化到托盘/后台窗口），从再次显示窗口/激活到首帧呈现 | **≤ 60 ms** |
| Android 冷启动 | 中端参考机（4 GB RAM、Snapdragon 6/7 系或同级、Android 11+，须记录型号/SoC/RAM/系统版本；禁止用旗舰机冒充中端机）：`am force-stop` 后 `am start -W` 的 `TotalTime`；首帧精确值另用 gfxinfo/Perfetto 验证（`am start -W` 是 display 计时，不等于首帧 present） | **≤ 500 ms** |
| Android 热启动 | 进程/Activity 仍在（HOME 后重新进入，`am start -W` 的 `LaunchState: HOT/WARM` 或 visual；若系统杀进程变成 COLD 则该次作废并记录） | **≤ 200 ms** |
| 核心就绪 | 原生核心初始化入口开始 → 音频引擎、密钥/加解密上下文、编解码器、环形缓冲已就绪且可接收命令（不含 UI 首帧、不含网络/设备打开）；同时记录“进程启动→核心就绪”作为辅助 | **≤ 30 ms** |

- 首帧测量必须与业务里程碑对齐：UI 不得用“先显示空壳窗口、再懒加载全部内容”规避；核心就绪不得靠推迟初始化到串流开始时“作弊”（首次 Start 延迟另有 1.3 约束）。
- 每个环境至少 **10 次**启动样本；报告中位数与 p95，并写明冷/热/真冷/进程冷、显示器刷新率（首帧受 vsync 影响时记录）、电源模式、是否插电、后台占用。

### 1.2 端到端音频延迟与 Start 延迟（不含蓝牙）

| 指标 | 口径 | 硬目标 |
|---|---|---|
| 有线 LAN 端到端延迟 | 48 kHz、48 kbps–128 kbps Opus、5 ms 或 10 ms 帧；1 GbE 直连/交换机，同一子网；**不含蓝牙**；从宿主采集回调得到 PCM 的时刻到接收端音频渲染回调/模拟输出的时刻（或等效的电平环回脉冲测量），包含采集缓冲、Opus 编解码、AES-GCM、网络、抖动缓冲、播放缓冲。**p50 / p95 均需 ≥500 个有效脉冲样本** | **5/10 ms 帧：p50 ≤ 30 ms，p95 ≤ 50 ms** |
| Wi-Fi 端到端延迟 | 同上有线口径；5 GHz 802.11ac/ax、同一 AP、信号 ≥ -60 dBm、无蓝牙共存干扰；记录信道/距离/厂商 | **p50 ≤ 50 ms，p95 ≤ 90 ms** |
| Start 到首帧音频 | 用户点击 Start/触发连接 → 接收端真正输出第一帧音频（完成会话/控制握手、采集启动、首包到达、解码、AudioTrack/render 写入）；不含蓝牙 | **≤ 250 ms** |

- 以上仅覆盖**软件路径**；蓝牙编解码/传输延迟不计入目标，但报告中必须注明“不含蓝牙”。
- 抖动缓冲初始 target（例如 3×10 ms）属于软件延迟的一部分，必须在报告中给出；不得用无限增大缓冲来“压”p95 之外的其他指标（也要看 p50）。
- 采样规则：同一配置至少 **500** 个配对样本（建议 1000+）；报告 p50、p95、min、max、均值、样本数、丢包/PLC 次数；p50/p95 采用最近秩（nearest-rank：第 ceil(p/100×N) 个排序样本）。先预热 30 s，再连续记录；有线与 Wi-Fi 分开测。
- 测量方式（两种都保留）：
  1. **电平/声学脉冲环回（权威验收）**：脚本生成 1 kHz、20 ms 脉冲，每 250 ms 一次；宿主播放该脉冲（参考通道）同时接收端输出被同一录音设备录下（捕获通道）；同框录回（同一 WAV、双通道），比较同一脉冲的起始时刻差。默认 150 s ≈ 596 个脉冲（≥500）。电气环回（3.5 mm/虚拟声卡分线或 USB 声卡回环）排除空气与扬声器/麦克风延迟，适合“软件路径”；声学录制（扬声器→麦克风）代表用户真实体验，但包含空气/器件延迟，需单独注明。
  2. **软件时间戳/序列号探针（回归）**：在每个音频帧携带/记录 sequence 与宿主单调时钟（QPC）及接收端单调时钟；同一台测试机可通过同源时钟或 PTP/精确时间戳对齐，比较宿主采集回调→接收端 render 回调；仅用于 CI 回归与定位，验收优先用同框脉冲。记录采样率、帧长、target buffer、网络配置、设备型号。
- `scripts/measure_latency_template.py` 提供脉冲 WAV 生成与双通道录音分析模板：阈值起点检测实现简单，生产验收建议将阈值检测替换为互相关/模板匹配；脚本在样本 < `--min-samples` 时以非零退出（默认 500）。

### 1.3 资源预算

| 指标 | 口径 | 硬目标 |
|---|---|---|
| 空闲 RSS | 宿主/核心进程启动完成并空闲 60 s 后，无会话、无活跃采集/网络；RSS（Linux `/proc/pid/status VmRSS`；Windows 用 Working Set，须注明 Working Set 与 Private Working Set；macOS `ps -o rss`） | **≤ 20 MB** |
| 串流 RSS | 48 kHz stereo、Opus、10 ms、1 个 receiver、连续串流 5 min 后的稳定 RSS（记录峰值）；与空闲同一进程/同一构建 | **≤ 40 MB** |
| 单核 CPU | **100% = 一个逻辑核**；稳态串流（同上）期间进程 CPU 时间增量 / 墙钟时间，持续 ≥5 min；空闲另行报告；同时报告整机归一化值（÷ 逻辑核数）以免混淆 | **≤ 2%**（流式稳态；空闲应显著更低） |
| Android 解码 CPU | 中端参考机，单核占比；`dumpsys cpuinfo` / Perfetto / simpleperf 统计 Opus 解码路径或整进程；同时报告设备总 CPU%（除以核数） | **≤ 2%**（单核口径；离屏/亮屏条件注明） |
| 二进制大小 | 桌面宿主 Release、strip、LTO 后的可执行文件；包含 egui 原生 UI、静态链接的音频/crypto/Opus（不含 OS 系统库、不含安装器/调试符号）；Android APK 与 Rust `.so` 单独报告，不得混入同一 8 MB 口径 | **≤ 8 MB** |
| 热路径零分配 | 稳态下音频采集回调、AES-GCM 加解密、抖动缓冲入队/出队、Opus 编解码、UDP 收发路径中，**每帧/每包堆分配次数 = 0**（不含启动、重连、日志、错误恢复、UI）；用计数 GlobalAlloc 在预热后 ≥10,000 帧上验证 | **0 次分配**（另要求无锁/无 tokio/无格式化日志/无系统调用阻塞） |
| AES-GCM 吞吐 | 单核，AES-256-GCM，x86_64 具备 AES-NI（须记录 CPU 型号/指令集；ARM 单独报告）；至少测 ≥1 MiB 大 buffer 与 1200 B 报文模式；报告 seal 与 open 吞吐（或明确合计口径），预热后取多次中位数 | **≥ 1 GB/s** |

- “空闲/串流”必须同一 Release 构建；Release 不得含调试日志热路径、未 strip 符号或 debug allocator。
- RSS/CPU 数据需附：OS 版本、CPU 型号/核数、内存、显卡/合成器、显示分辨率、电源模式（高性能/省电）、构建 commit/版本、是否接电、是否有后台进程。
- 没有达到门槛的构建不得标记为“性能达标”；预算用于硬门槛，不能用平均值掩盖 p95/峰值。

## 2. 测量方法

### 2.1 Rust CLI bench 与 GlobalAlloc 计数（核心路径）

- **微基准**：用 `criterion`（或 `divan`）建 `benches/`：AES-256-GCM（seal/open，1 MiB 与 1200 B）、HKDF（仅会话建立，不计入每包热路径）、Opus 编解码（5/10/20 ms）、JitterBuffer offer/pop、MediaHeader 解析、ReplayWindow、UDP 收发。固定 CPU、`--release`、关闭并行/频率漂移干扰；先 warmup，报告 median 与分布；结果存 `target/perf/*.json`。
- **零分配验证**：在独立 bench/test 二进制安装自定义 `#[global_allocator]`（计数 alloc/dealloc/realloc 的次数与字节数），预热 ≥1000 帧后清零计数，跑 ≥10,000 帧的“收包→认证→jitter→Opus 解码→PCM 入环形缓冲”路径；断言计数为 0。注意：(1) 不能用 `println!`/`format!`/`Vec` 扩容测热路径；(2) 错误路径与日志不在零分配口径内，但必须单独统计其频率；(3) 用同 crate feature 做 CI 断言，避免 debug 构建误报。
- **音频线程隔离检查**：音频线程不进入 tokio runtime、不拿互斥锁、不做 DNS/IPC 阻塞调用；只用 lock-free SPSC 环形队列与预分配缓冲；可用 `tracing` 关闭级别的编译期 feature、`#[inline(always)]` 的紧循环与 ETW/Perfetto 看是否阻塞。
- **CPU/内存**：bench 进程用 `GetProcessTimes`（Windows）或 `getrusage` 测自身 CPU；RSS 用 OS 采样（Linux `/proc/self/status`，Windows Working Set API）。不要用 `Instant` 在热路径内频繁打点（会污染延迟）。
- **AES-GCM**：启用硬件加速（RustCrypto `aes-gcm` 的 AES-NI/ARMv8 后端，或 `ring`/`aws-lc-rs` 等，须记录版本与 CPU 特性）；检查未走软件表实现；分别测 1 MiB 与 1200 B 的 seal/open，确认 ≥1 GB/s；记录是否开启 `aes-ni`、目标 CPU 架构（`target-cpu=native` 不得用于公共分发，除非按 CPU 分支构建）。
- **Opus**：绑定 libopus（非纯 Rust 重写）并复用编码器/解码器实例；测量时包含 PLC、FEC、DTX 开关影响；不要每次编解码分配 `Vec`。
- **CI 推荐**：criterion 回归门（允许阈值 ±10% 噪声带）、GlobalAlloc=0 断言、二进制体积检查（`cargo bloat`/文件大小）；真实设备/Wi-Fi/启动测量放自托管 runner 或手工，不在 shared GitHub runner 上宣称延迟达标。

### 2.2 Android 启动测量

- 脚本：`scripts/measure_android_startup.ps1`（PowerShell 5.1+，调用 `adb`）。
  - 参数：`-Package com.audiosync.receiver -Activity .MainActivity -Serial <device> -Runs 10 -ColdSettleMs 1500 -HotHomeSettleMs 1500 -JsonOut startup.json`。
  - 冷：每轮 `adb shell am force-stop <pkg>` → 等待 → `adb shell am start -W -n <component>`；解析 `TotalTime`/`WaitTime`/`LaunchState`。
  - 热：预热启动一次 → `input keyevent KEYCODE_HOME` → 等待 → 每轮 HOME 后 `am start -W`；若显示 `COLD` 则该轮不算热启动，应记录并剔除/重测。
  - 输出每组 count、median、p95、min、max、mean 与 LaunchState 分布；可选 JSON。
- **首帧精确验证**：`am start -W` 的 `TotalTime` 是系统“显示 Activity”口径，不是首帧呈现（present）时间；Medium 验收需补充：
  - `adb shell dumpsys gfxinfo <pkg> reset` → 冷启动 → `adb shell dumpsys gfxinfo <pkg> framestats | head` 查看首帧/慢帧；
  - 或 Perfetto trace（`am trace-ipc`/`perfetto`；抓 `sched`/`gfx`/`view`/`SurfaceFlinger`/`Choreographer`），确认 first frame present；记录刷新率与是否掉帧。
  - `am start -W` 在 Android 14+ 有 `LaunchState` 字段（COLD/WARM/HOT）；旧版本无该字段时记为 UNKNOWN。
- **安装与设备准备**：固定屏幕方向/分辨率、关闭省电与自动亮度、清理后台、插电、等系统 idle；中端机型号/SoC/RAM/Android 版本/构建指纹记录。每轮前 `am force-stop` 并停留 ≥1.5 s；不要用调试器附加；使用 release/optimized 构建（debug APK 只用于功能验证，不作为性能验收）。
- **采样**：启动每类至少 10 次（推荐 30），报告 median/p95；脚本默认 10；不得只报最好一次。

### 2.3 Windows 启动里程碑与 ETW

- **启动里程碑**：在进程内用 `QueryPerformanceCounter`/`Instant` 记录：`process_start`（ETL 的 CreateProcess/ImageLoad 时间或入口最早点）→ `core_init_start` → `core_ready` → `window_created` → `first_present`。把 milestones 写入 ETW（Manifest/EventSource 或自定义 provider）或高精度日志；仅写时间戳到预分配缓冲，避免测量代码在启动/热路径分配。
- **ETW/WPA**：用 Windows Performance Recorder（WPR）录 `CPU`/`DiskIO`/`FileIO`/`Latency`/`Power`/`GPU` 或 `xperf -on latency+proc_thread+loader+...`，WPA 分析进程启动到首帧的 CPU/IO 阻塞、DLL load、ReadyBoot 影响；不依赖 Task Manager 的粗粒度启动页。
- **首帧**：PresentMon（`PresentMon.exe -process_name audiosync.exe -output_file ...`）取 first present/帧时间；Windows 也需记录显示器刷新率、窗口是否先显示空壳；若 egui 初始化后延迟首帧，单独统计。
- **冷/热**：真冷需要重启或清空系统文件缓存/Standby list（记录方法）；进程冷 = 进程未运行但文件缓存热（更快）；热 = 进程/窗口仍在（托盘/后台显示）。每种至少 10 次，注明口径。
- **CPU/内存**：Windows 用 `Get-Counter '\Process(<name>)\Working Set` 与 `Working Set - Private`、`% Processor Time`，或用 WPA/ETW/Process Explorer；CPU 单核口径用进程 CPU 时间增量/墙钟；串流至少 5 min，空闲 60 s。Android/Windows 的工具数字不可直接互比。

### 2.4 延迟：脉冲同框 / 录回（≥500 样本）

- **推荐硬件**：同一台电脑上用双通道声卡/录音接口：通道 A 接宿主参考脉冲（或宿主输出电平分线），通道 B 接接收端输出（或同一扬声器/麦克风声学回录）。两个通道同一采样时钟，避免时钟漂移；48 kHz、16-bit（或更高，分析脚本目前只支持 16-bit WAV）。
- **流程**：
  1. `python scripts/measure_latency_template.py generate --out pulse.wav --duration 150 --interval-ms 250 --pulse-ms 20` → 至少约 596 个脉冲（≥500；按 150 s、250 ms、1 s 起始计算约 596）。
  2. 宿主播放 `pulse.wav`，接收端对该输入做完整软件路径（采集→编码→加密→网络→解密→jitter→Opus 解码→AudioTrack/渲染）；同时用双通道声卡录制 `capture.wav`（ch0=宿主参考，ch1=接收端输出）。先预热 30 s，再录 ≥150 s；有线 LAN/Wi-Fi 分别重复。
  3. `python scripts/measure_latency_template.py analyze --wav capture.wav --min-samples 500 --json-out latency-wifi.json`；比较 ch0/ch1 中每个脉冲的起始差 → p50/p95/min/max/样本数。若样本 <500 或延迟为负占多数，脚本会报错/警告。
  4. 记录：帧长（5/10 ms）、Opus 码率/FEC/DTX、jitter target、网络类型/AP/信号、设备/OS/版本、是否蓝牙（必须为否）、捕获方式（电气/声学）、是否同框、样本数。
- **注意事项**：阈值起点检测易受环境噪声/回声影响，模板仅作骨架；正式验收应使用互相关/模板匹配，或使用同一音频接口的硬件时间戳；声学回录包含空气与扬声器/麦克风延迟，不能当作“软件路径”数值；蓝牙路径禁止用于验收，但可附加报告。
- **Start→首帧音频**：从点击 Start（UI 事件时间戳）到接收端第一帧解码 PCM 写入渲染/出声的时间差；用同一 PC 的屏幕录屏（高帧率）+ 声音录回，或软件事件时间戳（需同源时钟）；至少 10 次，报告 p50/max；含会话建立、首包、抖动缓冲启动（初始 target）与播放器启动，不含蓝牙。

### 2.5 内存 / CPU 工具速查

- **Windows**：Task Manager/Resource Monitor；`Get-Counter`（Working Set/Private Working Set/% Processor Time）；WPR/WPA ETW（CPU Usage、VirtualAlloc、Heap）；`Get-Process` 的 `TotalProcessorTime` 差分算单核 CPU；PresentMon 首帧；`time` 不适合高分辨率。
- **Linux**：`/proc/<pid>/status`（VmRSS/VmHWM）、`/proc/<pid>/stat`（utime/stime 差分）、`pidstat -p <pid> 1`、`perf stat`、`heaptrack`/`valgrind --tool=massif`、`perf record -g`、`strace -c`（定位热路径 syscall）；`taskset` 绑核减少调度噪声。
- **macOS**：`ps -o rss`、`powermetrics`、`Instruments`（Time Profiler/Allocations/Leaks）、`sample`；AVAudioEngine 需用 Instruments 看实时线程。
- **Android**：`adb shell dumpsys meminfo <pkg>`（TOTAL PSS/RSS、Java Heap、Native Heap、Graphics；对比空闲/串流）、`adb shell dumpsys cpuinfo`、Perfetto（`sched`、`cpu`、`power`）、`simpleperf record -p <pid>`/`simpleperf report`、`am start -W` + gfxinfo/Perfetto 首帧、`adb shell top -H -p <pid>` 看线程 CPU；Android 的 PSS 与桌面 RSS 不同，分别报告，不混用阈值。
- **通用**：每次只测一个变量；固定电源计划/频率/温度/后台；记录构建 fingerprint 与 commit；至少 3 次重复并报告中位数；对异常值（OEM 杀后台、系统更新、Wi-Fi 切换）记录并重测；不得裁剪/隐藏差样本。

## 3. Rust 核心优化清单（目标达成手段）

### 3.1 实时与内存

- **零 GC/零热路径分配**：所有 PCM/Opus/加密/网络缓冲在启动或会话建立时预分配；用固定容量 `Vec::with_capacity`/`Box<[u8]>`、对象池、`SmallVec`（仅冷路径）；禁止 `format!`/`println!`/`log` 宏在热路径格式化；错误计数用 `AtomicU64`。
- **无锁 SPSC**：采集线程→编码线程→网络线程、网络线程→解码线程→音频回调之间用有界 SPSC ring（如 `ringbuf`/自研 cache-line 对齐环形队列）；满时采用“丢弃最旧/静音保持”策略并计数；避免假共享（`CachePadded`）；音频回调只做无锁 pop + AudioTrack/AAudio/Oboe 写入。
- **音频线程不经 tokio**：tokio 仅用于控制面（TLS/JSON RPC、发现、审批）；音频线程为 OS 独占线程，禁止 async/.await、禁止跨 runtime 调度；Windows 用 MMCSS “Pro Audio”/实时优先级，Android 用 Oboe/AAudio 高性能模式 + 预分配缓冲；不要在回调内打日志/加锁/系统调用/内存分配/panic。
- **零拷贝**：网络收包读取直接复用预分配 `[u8; 2048]`/buffer pool；Opus/加密用切片 `&[u8]`/`&mut [u8]` 就地/原地（或双缓冲）处理；避免 `Vec<u8>` 每包复制、避免 `to_vec()`；与 ASIO/WASAPI/Oboe 的缓冲零拷贝对接；UDP fan-out 编码一次、只对每目标重新 seal（已有 .NET 设计语义，Rust 延续）。
- **5 ms 帧**：有线/低延迟模式提供 5 ms 帧（10 ms 默认，20 ms 弱网回退）；帧越小，固定延迟越低但每包开销变大；必须通过 bench 验证 5 ms 下 CPU 仍 ≤2% 且 p95 达标。
- **抖动缓冲预分配**：固定容量环形/数组槽（按 sequence 索引），无 `HashMap` 每包插入；目标帧自适应逻辑 O(1)；PLC/FEC 时复用预分配解码器状态。
- **Opus**：libopus 编码/解码器会话级创建并复用；避免每帧重建；DTX/FEC 策略按网络调整；解码 PLC 用 libopus（Android 端避免 MediaCodec 静音填充的局限）。

### 3.2 加密与 CPU

- **AES-GCM ≥1 GB/s**：采用 AES-NI/ARMv8 硬件加速实现（如 `aes-gcm` crate 启用 `aes-ni`/`armv8` 后端，或 `ring`/`aws-lc-rs`；按实测选择），AES-256-GCM；HKDF-SHA256 仅在会话建立/方向派生时执行，不进入每包路径；nonce 由 sessionId+sequence 构造，禁止重复 nonce；避免每包创建 `Cipher`/分配。
- **CPU 预算**：单核 ≤2% 需要 uname：热路径无 syscall/无日志/无分配；Opus 复杂度适度；10,000 帧计数器验证；对 5 ms 帧重新测 CPU；开 LTO/优化；用 `perf`/WPA/Perfetto 定位热点。
- **二进制 ≤8 MB**：Release profile：`lto = "thin"/"fat"`（测编译时间与体积）、`codegen-units = 1`、`opt-level = 3`、`panic = "abort"`、`strip = true`（或 `"symbols"`）；精简 feature（避免 wgpu/reqwest 等重依赖；egui 用轻量后端，例如 glow，按平台实测）；移除调试符号/未用图标/本地化；`cargo bloat`/`cargo tree` 审计。注意 `panic = "abort"` 必须与 FFI/错误处理设计一致（跨 FFI 不 unwind）；Android `cdylib` 用 NDK strip/`--gc-sections`。
- **egui 原生 UI 懒加载**：先启动核心/托盘或最小窗口；UI 首次打开再初始化 egui/字体/纹理，后续保持；不得在核心就绪前加载全部 UI/字体；托盘/窗口显示路径不得同步初始化网络/dns；首帧前避免磁盘/大资源加载；字体/图标按需或子集化。
- **无 GC/无异常控制流**：Rust 无 GC，但要避免 `panic`/`unwrap` 在热路径，避免 `Box<dyn Error>`/动态分发热点；错误用 `Result`/计数，错误路径才分配日志。
- **Android 专项**：Rust 核心编译为 `cdylib`（NDK，arm64-v8a/armeabi-v7a/x86_64），JNI 桥只做边界拷贝/零拷贝；AAudio/Oboe 回调内零分配；启用 **Baseline Profiles**（`profileinstaller` + Macrobenchmark 生成 `baseline-prof.txt`，R8 优化）与 release `isMinifyEnabled=true`/`shrinkResources`；减少启动路径类加载；用 Startup Profiles（`startup-prof.txt`，Android 12+）加速首帧；避免 Application/Activity 里做重初始化；按 targetSdk 处理前台服务限制。
- **平台构建**：Windows `/LTCG` 等价 LTO；`/OPT:REF`、`/OPT:ICF`、Release；不要用 debug 构建测性能；Android release APK 与 debug APK 分开报告；Cargo 用 `--release` 并开 `debug = false`（`debug = 1` 会增大二进制）。
- **回归门禁**：在 CI 或 nightly 中自动跑 AES bench、零分配断言、二进制体积检查；设备相关指标（启动、延迟、RSS、CPU、Android 解码）用固定设备/自托管 runner 或人工测量并归档原始 JSON/Perfetto trace。

## 4. 当前 .NET 原型基线说明（不虚报）

- 仓库目前是 **.NET 9 原型（0.3.0-wip）**；功能验证包括：媒体头/重放/AES-GCM/HKDF、jitter buffer、Opus+UDP（Concentus）、多接收端 fan-out（1→3 各 100/100 认证）、发现、控制面 TLS、Android 接收端原型。**这些是正确性/功能验证，不是性能基线。**
- 截至本文撰写：仓库内**没有**启动首帧、端到端延迟、RSS、CPU、AES-GCM 吞吐、零分配或二进制体积的测量数据/脚本化结果；`README.md` 明确标注 WIP/硬件未验证，`ROADMAP.md` 中 M0 的延迟验收（wired LAN p50 ≤50 ms）和 M1 的 CPU/24h 验收仍是未勾选项（[ ]）。因此：
  - 不得引用第三方/主观体验数字充当基线；
  - 不得把 `am start -W` 的预算直接当作当前 Android 原型实测结果（当前 APK 是 debug/功能构建）；
  - 不得把 .NET 原型与 Rust 核心的数字混在同一基线表（运行时、构建类型、ABI 不同）。
- 待 Rust 核心落地后，用同一测量脚本/方法建立 **Rust 基线**（记录 commit、Release 构建、设备/OS、样本数），再以本文硬目标判定；.NET 原型仅作功能参考与迁移对照。任何“已达标”结论必须附原始数据（JSON/CSV/WAV/Perfetto trace/ETW 文件）。

## 5. 快速运行与验收清单

1. 生成脉冲并录制/分析：见 `2.4`；检查样本数 ≥500、p50/p95、网络配置（Wired/Wi-Fi 5 GHz）、否蓝牙。
2. Android 启动：`powershell -ExecutionPolicy Bypass -File scripts/measure_android_startup.ps1 -Serial <serial> -Runs 10 -JsonOut startup.json`；用 release 构建、中端参考机；再用 gfxinfo/Perfetto 校验首帧。
3. 报告每个指标：数值（median/p95/min/max）、样本数、环境（CPU/RAM/OS/设备/电源/网络/帧长/target buffer）、构建 commit、原始数据路径；未测的写“未测”，不填目标值冒充实测。
4. 验收门：`docs/PERFORMANCE.md` 第 1 节全部硬目标 + 第 2 节方法可复现；CI 仅做 bench/零分配/体积回归，硬件指标需设备证据。

## 6. 局限与待办

- 当前无 Rust 代码/构建产物，本文的 bench、ETW provider、egui 懒加载、Baseline Profiles 等为落地规范与待办，不是已有实现。
- `scripts/measure_android_startup.ps1` 未在真实 Android 设备上运行验证（本机无 adb 设备）；`am start -W` 不提供精确 first-frame present，需 gfxinfo/Perfetto 补充。
- `scripts/measure_latency_template.py` 是阈值起点检测模板，未用真实录音验证；生产验收应增加互相关/校准、声学与电气口径分离、时钟漂移处理。
- Android 解码 CPU、RSS/CPU 在 Windows/Linux/macOS 与 Android 的度量口径不同（PSS vs RSS、单核 vs 整机），报告必须注明，禁止跨平台直接比较数字。
- 下一步：Rust 核心落地后补 `benches/`、GlobalAlloc 计数测试、二进制体积 CI 门、ETW milestone provider、egui 懒加载与 Android Baseline Profiles 实测。

## 6. Rust 核心本地快照（0.4.0-wip，2026-12-30；仅烟测，不等于门槛验收）

环境：Windows 10 开发机、release 构建（thin LTO、codegen-units=1、panic=abort、strip）、计数 GlobalAlloc、单次运行。

| 测量 | 结果 |
|---|---|
| `seal_into`（160 B payload） | 258–310 ns/op；约 520–620 MB/s；0 allocs/op |
| `open_into`（160 B payload） | 360–382 ns/op；约 420–441 MB/s；0 allocs/op |
| `jitter offer` | 约 39–70 ns/op；0 allocs/op |
| `jitter pop` | 约 7.6–11.2 ns/op；0 allocs/op |
| `demo` 1 host → 3 listeners（120 帧、3% 丢包、合成时钟、真实 UDP loopback + AES-GCM） | 360 datagrams；349 authenticated；0 auth failures；11 PLC；result=OK |

说明：以上是单机单次开发快照，未在受控基准环境复测；大 buffer（≥1 MiB）AES-GCM ≥1 GB/s 的门槛尚未测量（当前只测 160 B 单包）；开屏/启动/端到端音频延迟/RSS/CPU/二进制大小尚无实测，仍需在 Rust 音频/UI 落地后按 §1–§2 方法验收。

## 7. Rust 音频链路（0.5.0-wip）已验证与未验证

- 已验证（本地、release）：`audio-selftest` 1 s 440 Hz 立体声 sine → libopus 10 ms 帧 → AES-256-GCM → 真实 UDP loopback → 抖动缓冲 → 解码 → WAV 校验：`sent_frames=100 authenticated=100 auth_failed=0 decoded_frames=100 plc_frames=0 output_frames=48000 duration_s=1.000 rms=5804.6` → PASS；CLI `host`（WAV 输入）→ 2 个 `listen` 进程：每个 100 帧、`authenticated=100`、输出 WAV 48 kHz/16-bit/stereo、RMS≈5598（输入 5792）。
- 未验证/限制：`--loopback` 在本无播放环境初始化成功但读到 0 帧；`--device` 出声未做硬件验证；端到端音频延迟（采集回调→接收渲染）尚无硬件时间戳数据；开屏/启动/RSS/CPU/大 buffer AES 仍待按 §1–§2 测量。Rust 音频路径使用 10 ms 帧、初始抖动缓冲 target=3 帧（30 ms），并包含编解码/重采样前的 WAV 严格格式要求（48 kHz/16-bit/stereo）。

## 8. 控制面↔音频贯通与桌面 GUI（0.6.0-wip）

- 已验证（本地 release，Windows 10 开发机）：`host serve --auto-approve` + `listener connect --qr ...` 真实 TLS 1.3 配对/审批/建会话 + Opus/UDP：1 s 48 kHz/16-bit/stereo WAV 输入 → host `sentFrames=100 sentDatagrams=100 failedSends=0`；listener `authenticated=100 authFailed=0 decodedFrames=100 emitted=120 plcFrames=20`，输出 WAV 57,600 帧/1.2 s，RMS 5362（输入 5792.4），两端 exit 0。尾帧 20 帧 PLC = 10 帧排空 + 10 帧显式 flush（WIP 限制）。
- GUI：`audiosync-gui` release 4,055,040 B（≈3.87 MiB），启动 `audiosync-rs` 子进程，`--check` 在 CI 冒烟；14 个单测（事件解析/后端查找/参数构造/QR）。未做 GUI 首帧/启动时间测量。
- 仍未验证：WASAPI `--loopback`/`--device` 硬件采集与播放；mDNS 真实局域网发现（live 测试 `#[ignore]`）；开屏/启动/端到端延迟/RSS/CPU/大 buffer AES-GCM 等门槛仍无硬件测量数据。

## 9. 受信重连、mDNS 与 Android 控制面（0.7.0-wip）

- 受信重连（本地 release 实测）：首次配对审批后写入 `identity-dir/trusted.json`；同身份目录再次 `host serve` 时，同 listener 身份无需 token 自动 approved（host 无 `approval_requested`，`session_established.peerDeviceId` 为真实客户端 id），音频照常：`authenticated=100 authFailed=0`，输出 57,600 帧（1.2 s）WAV；未知设备无 token 被拒 `invalid_pairing_token`。
- mDNS：`host serve --mdns --seconds 5` 与 `discover --timeout 1500` 在同机真实发现该主机（name/deviceId/port/addresses 匹配）；自动化测试只断言 discover 事件与退出码，不依赖发现结果。
- LAN 模式：`host serve --lan` 实测绑定 `0.0.0.0:<port>` 并通告真实局域网 IPv4（192.168.0.108，来自 if-addrs 枚举并过滤 WARP/虚拟网卡；UDP 路由探测会误选 WARP 172.16.0.2）；listener 经该 LAN IP 连接成功：100 帧认证/0 失败，`udpTarget=192.168.0.108:<port>`，输出 1.2 s WAV。启发式选网卡可能选错，需 `--advertise-host` 覆盖；跨机器还需防火墙放行 TCP 控制端口与 UDP 音频端口。
- Android：19 个 JVM 单测；JVM 控制客户端（JDK SunJSSE，非 Android 设备）对 Rust `host serve` 完成 TLS 1.3 握手、RequestConnection→approved→CreateSession，并用返回 secret 解密 5/5 个 Opus UDP 包。真机 TLS1.3/PKCS12 KeyManager、前台服务、通知与播放未验证。
- 性能门槛（开屏/启动/端到端延迟/RSS/CPU/大 buffer AES）仍无硬件测量数据；以上均为功能验证，不作为性能结论。

## 10. 本机实测快照（0.8.0-wip，Windows 10 开发机）

> 测试机：Intel Core i7-8700 @ 3.20 GHz（6 核 12 线程；AES-NI/PCLMULQDQ 可用，无 VAES）、16 GiB RAM、Windows 10 Pro for Workstations 19045.6466 x64、rustc 1.101.0 x86_64-pc-windows-msvc、release profile（opt-level=3, lto=thin, codegen-units=1）。以下为开发机单机实测，**不是**验收环境（非目标中端机、非安静隔离环境），数值随负载波动。

### 10.1 WASAPI 硬件路径（首次验证）
- **loopback 真实音频采集**：默认输出设备播放 2 s 440 Hz 立体声 16-bit 音调（幅度 12000，`System.Media.SoundPlayer`）同时 `audiosync-rs host --loopback --seconds 4 --to 127.0.0.1:29271`；listener WAV 结果：host `sent_frames=85 sent_datagrams=85 failed_sends=0`；listener `authenticated=85 auth_failed=0 decoded_frames=85 emitted=95 plc_frames=10 output_frames=45600`（0.95 s WAV），WAV 峰值 **3746**、抽样 RMS **≈2407** → 证明 WASAPI 环回抓到了真实非静音系统音频（此前在无声环境为 0 帧）。注意：4 s 窗口内只收到 85 帧，环回在静音期间似乎不送包，静音/时长行为仍需专项验证。
- **device 播放路径**：`listen --device` 接收 2 s WAV 会话：`datagrams=200 authenticated=200 auth_failed=0 decoded_frames=200 emitted=210 plc_frames=10 output_frames=100800`，退出码 0 → WASAPI 播放初始化并消费完所有帧无报错；**未用耳朵确认实际出声**。

### 10.2 大 buffer AES-256-GCM 与 160 B 热路径（单线程，计数 GlobalAlloc）
- 64 KiB（65536 B 明文，AAD 空）：安静窗口 seal **1,157–1,196 MB/s**（54.8–56.6 µs/op），open **1,042–1,220 MB/s**（53.7–54.9 µs/op），**0 allocs/op** → 达到 ≥1 GB/s 门槛（十进制 1 GB/s）。
- 160 B 小包（同次）：`seal_into` 238.0 ns/op（672.3 MB/s），`open_into` 354.2 ns/op（451.7 MB/s），`jitter_offer` 26.9 ns/op，`jitter_pop` 5.6 ns/op，全部 0 allocs/op。
- 负载敏感性（如实）：系统约 44% 负载时连续 5 次 64 KiB：seal 815–1083 MB/s（中位 1000），open 751–1115 MB/s（中位 950）；整机 100% 并发负载时 10 次：seal 219–749 MB/s（中位 383），open 216–823 MB/s（中位 408）→ **满载下不能稳定保持 ≥1 GB/s**；瓶颈是共享开发机 CPU 竞争/降频（AES-NI 已启用，无 VAES）。

### 10.3 启动与内存
- CLI（Python `perf_counter`，热运行）：`audiosync-rs --help` spawn→exit n=30，中位 **8.69 ms**，p95 **11.7 ms**（lead 独立复测 n=15 中位 8.7 ms）；`discover --timeout 1` 中位 **13.81 ms**，p95 17.3 ms。
- 控制核心就绪：`host serve --wav --control-port 0` 从进程启动到输出 `listening` 事件（含身份加载/生成、TLS 配置、TCP 绑定、QR 生成）n=10：中位 **13.0 ms**（10.0–20.1 ms）→ 低于 ≤30 ms 核心就绪预算；但此时尚未打开 Opus/音频设备，不是完整音频引擎就绪口径。
- Rust host 内存（PowerShell `Get-Process` 快照）：空闲 `host serve` WorkingSet **7.49 MiB**、Private **1.46 MiB**、PeakWS≈7.50 MiB；串流 `host --wav`（1 s 输入，3 次）峰值 WorkingSet **≈7.4 MiB**、Private **1.76–1.79 MiB** → 满足空闲 ≤20 MB / 串流 ≤40 MB 预算。
- **桌面 GUI（未达标）**：`audiosync-gui` 进程启动到主窗口可见（Win32 `IsWindowVisible` + 窗口 >200×100，标题 "AudioSync"，1193×756；**不是首帧呈现**）n=8：中位 **352 ms**（204–800 ms）；WorkingSet **55–73 MB**、Private **99–121 MB** → 明显超过空闲 ≤20 MB 预算，窗口可见时间也高于 150 ms 冷启动/60 ms 热启动预算；GUI 需要优化（egui/glow 依赖与初始化开销）或改用更轻的原生 UI；真正首帧呈现仍需 PresentMon/ETW 测量。

### 10.4 仍未测量的门槛
- 端到端音频延迟（采集回调→接收渲染/模拟输出）无硬件时间戳或电气环回数据；Wi-Fi/LAN 延迟分布、Start→首帧、Android 冷/热启动与真机 CPU/RSS 均未测；Android JNI 路径未在真机验证。
