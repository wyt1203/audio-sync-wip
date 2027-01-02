# AudioSync — WIP

[![ci](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml/badge.svg)](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> **Status: WIP / 0.8.0-wip (prerelease).** Working foundation: protocol, crypto, jitter buffer, approval/pairing, real Opus+UDP audio (**WASAPI loopback capture verified with a real playing tone**; WASAPI playback path runs; audible playback not yet ear-verified), TLS 1.3 control-plane foundation, multi-receiver fan-out, UDP + mDNS discovery, trusted-device store, Android receiver prototype (foreground service, notification controls, NSD discovery) built in CI, and a Rust native core with control-plane↔audio glue (`host serve` / `listener connect`), trusted-device reconnect, mDNS advertise + `discover`, LAN mode, native egui desktop GUI, and an **Android control-plane client** (paste pairing URI → TLS 1.3 mutual auth + SPKI pin → approval → session → audio). New in 0.8.0-wip: **Android Rust JNI receive core** (UDP + AES-GCM/replay + jitter in Rust; MediaCodec/AudioTrack stay Kotlin; automatic fallback to the Kotlin path), **64 KiB AES-256-GCM benchmark** (≈1.16–1.22 GB/s quiet, 0 allocs; drops under 100% CPU contention), and first real startup/memory numbers (CLI `--help` median 8.7 ms, `host serve` listening 13 ms, host streaming peak WS ≈7.4 MiB; **GUI window-visible 352 ms median / 55–73 MB WS — over budget**). Next: GUI performance optimization, real-device Android verification, end-to-end latency measurements, Linux/macOS audio. Pre-release binaries: [v0.8.0-wip](https://github.com/wyt1203/audio-sync-wip/releases/tag/v0.8.0-wip). Star/watch to follow along.

**Hear your computer anywhere. Own the pipe.** AudioSync is an open, ultra-low-latency, end-to-end encrypted audio link between your devices — PC → phone, phone → PC, PC → PC, one listener or ten.

Everything the commercial tools charge for is free here: **unlimited receivers per host, manual + adaptive jitter buffer, unlimited session time, multi-stream routing (system audio + microphone), per-peer permissions, headless/CLI mode**, and an open protocol anyone can implement.

## Why another audio streaming app?

| Typical proprietary app (e.g. AudioRelay premium) | AudioSync |
|---|---|
| Multi-device connections behind a paywall | **Unlimited fan-out**, every receiver can pick its own streams |
| Custom buffer is a premium toggle | **Adaptive jitter buffer by default + fine-grained manual override**, with live jitter/loss/underrun telemetry |
| Session time or multi-session limits (`MobileSenderTimeLimit`, `MultiSessionLimit`) | **No artificial limits**, no time bombs, no ads, no account |
| One opaque audio stream | **Named pipelines/streams** (system audio, mic, app audio), per-peer direction permissions |
| Closed protocol, closed clients | **Open 20-byte media header + documented crypto/control plane**; reference clients and server are MIT |
| LAN only or cloud relay | LAN-first UDP, **WebRTC transport planned** for WAN/browser; self-host anything |

See [docs/PREMIUM-PARITY.md](docs/PREMIUM-PARITY.md) for the full feature-by-feature plan and [docs/PRIOR-ART.md](docs/PRIOR-ART.md) for the open-source landscape we learn from.

## Architecture in one picture

```
Host (Windows/macOS/Linux)                       Receiver (Windows/Android; iOS/macOS/Linux next)
┌──────────────────────────────────────┐         ┌──────────────────────────────────────┐
│ AudioCapture (WASAPI loopback / mic) │         │ UDP receive → JitterBuffer → Opus/PLC │
│   → resample 48 kHz → ring buffer    │  UDP    │   → AudioRender (Oboe/WASAPI/…)       │
│   → Opus 10/20 ms → seal AES-256-GCM ├────────►│                                      │
│   → fan-out to N approved receivers  │         │  NACK/feedback ← stats               │
│                                      │         │                                      │
│ Control: TLS 1.3 + framed JSON RPC     │◄───────►│ Control: TLS 1.3 + framed JSON RPC      │
│  discovery · pairing · approval ·    │  TCP    │  (mDNS/QR to find, host approves)    │
│  session mgmt · capabilities · stats │         │                                      │
└──────────────────────────────────────┘         └──────────────────────────────────────┘
```

- **Media**: 48 kHz, Opus (planned), 10 ms default / 20 ms fallback, 20-byte fixed header, AES-256-GCM, replay window 64, NACK + Opus PLC/FEC, adaptive jitter buffer 20–120 ms.
- **Identity**: self-signed ECDSA P-256 device certificate, `deviceId = SHA-256(SPKI DER)`, client pins host SPKI. Host explicitly approves each new device and grants `CanReceiveAudio` / `CanSendAudio` separately (5-minute timeout).
- **Transport abstraction**: `MediaTransport` so a WebRTC implementation (ICE/STUN/TURN, DTLS-SRTP, NetEq, GCC) can be plugged in later without changing the product.
- Details: [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) · [docs/PROTOCOL.md](docs/PROTOCOL.md) · [ROADMAP.md](ROADMAP.md).

## What works today (0.8.0-wip)

- `AudioSync.Core` (.NET 9, no external runtime deps):
  - 20-byte big-endian media header codec (version/type/flags/codec/frame duration/payload length/session/pipeline/stream/sequence/timestamp),
  - `ReplayWindow` (64-packet sliding window),
  - `MediaProtector`: HKDF-SHA256 per-session/per-direction keys + **AES-256-GCM** with header as AAD + replay rejection,
  - `JitterBuffer`: adaptive target frames from measured jitter, ordered playout, PLC markers, duplicate/late handling, NACK hints,
  - `HostApprovalGate`: 5-minute approval timeout, per-request features, approve/deny/expire/poll,
  - `PairingSession`: 6-digit code + 32-byte token, TTL, 5-attempt lockout, constant-time compare,
  - `DeviceIdentity`: `SHA-256(SPKI)` device IDs.
- `AudioSync.Cli`: `audiosync demo` runs the real UDP + AES-256-GCM wire path against a deterministic synthetic network clock and prints delivery/PLC/jitter stats.
- **`MediaFanOut`** (Core, M1): encode once, seal once per receiver — each target gets its own `MediaProtector` (per-session secret derived with HKDF), `sessionId`, `pipelineId/streamId`, independent `sequence`/timestamp. A seal/send failure for one target is counted and never blocks the others. Thread-safe per-target stats. Host CLI accepts multiple targets: `--to 127.0.0.1:29171,127.0.0.1:29172 --to 127.0.0.1:29173` (up to 64). Verified 1 host → 3 listeners, all 100/100 authenticated.
- **Discovery & trusted devices** (Control, M1): `DiscoveryBeaconCodec` (v/id/name/port/caps/ts JSON ≤1024 B), `DiscoveryBroadcaster` (UDP 59210, 5 s default), `DiscoveryListener` (dedupe/update/TTL expiry + events); `MdnsDiscovery` announces/browses `_audiosync._tcp` with TXT `v=1/id/name/caps` and SRV port via Makaretu.Dns.Multicast 0.27.0 (profile/TXT/SRV unit-tested; **live multicast on a real LAN not yet verified**); `TrustedDeviceStore` (atomic JSON persistence of deviceId/name/features/approvedAt/lastSeen, upsert/revoke/query, corrupt-file quarantine; not yet wired into approval decisions).
- **Android receiver prototype** (`android/`): single-Activity Kotlin app (XML UI) — UDP receive → 20-byte header → HKDF/AES-256-GCM/replay window → jitter buffer → `MediaCodec` `audio/opus` → `AudioTrack` 48 kHz stereo. Hosted in a **foreground service** (`ReceiverService`, `mediaPlayback` type, notification with live stats + Stop action, `PARTIAL_WAKE_LOCK`) with **NsdManager discovery of `_audiosync._tcp`**. **Control-plane client**: paste a pairing URI → generated ECDSA P-256 self-signed identity (persisted, `deviceId = SHA-256(SPKI)`) → **TLS 1.3 mutual auth with SPKI pin** → RequestConnection/WatchApproval/CreateSession → receives Opus/UDP audio using the session `sessionId` + 32-byte `sessionSecret` (legacy passphrase/UDP path kept). **Rust JNI receive core (0.8.0-wip)**: when `libaudiosync_core.so` is packaged (CI cross-compiles it for arm64-v8a/x86_64), `RustAudioReceiver` uses the Rust core for UDP + AES-GCM/replay + jitter + 10 ms frame/PLC output and keeps MediaCodec/AudioTrack in Kotlin; if the library is missing, the existing Kotlin receiver is used as fallback. JVM unit tests (19) run in CI; **Android 10+ required for TLS 1.3**; **not yet run on a real device/emulator**; MediaCodec has no explicit Opus PLC (silence fill). Use host `--lan` so the QR advertises a reachable LAN IPv4.
- **`AudioSync.Control`** (M1 foundation): `DeviceCredentials` (self-signed ECDSA P-256, 365-day validity, PEM export/load, deviceId = SHA-256(SPKI)), `DevicePin`, `TlsPeerValidator` (validity/ECDSA/self-signed chain + SPKI pin/allowlist), `TlsControl` (TLS 1.3 preferred, mandatory client cert, mutual pin verification; TLS 1.2 fallback on old Windows), `PairingQr`/`PairingOffer` (QR `audiosync://pair?...`, one-time token + 6-digit code + TTL), and `ControlClient`/`ControlServer` (4-byte length-prefixed JSON frames over TLS; RequestConnection, WatchApproval server-stream, CreateSession, local Approve/Deny wired to `HostApprovalGate`; gRPC/protobuf is a planned upgrade).
- **`AudioSync.Host`** — real audio path (M0): `host` captures Windows WASAPI loopback (or reads a 48k/16-bit/stereo WAV), resamples to 48 kHz stereo, encodes Opus 10 ms frames (Concentus, 128 kbps default), seals with the core crypto and sends over UDP; `listener` receives/authenticates, jitter-buffers, decodes with Opus PLC and plays through NAudio or writes a WAV. Cross-platform build with OS guards; headless CI proves the WAV/UDP/Opus path, real loopback/device playback awaits a machine with speakers/mic.
- Tests: **Rust 108 tests** across 9 crates (+1 ignored live-mDNS test; `cargo test --workspace --release`, fmt/clippy clean, zero-allocation assertions incl. raw AES-GCM, NIST AES-256-GCM vector, real Opus/WAV/UDP audio selftest, TLS handshake/pin tests, 13 real control-plane↔audio subprocess E2E tests incl. trusted reconnect + LAN mode, JNI receiver core 11 tests, GUI event/backend tests) + **Android JVM unit tests 19** (`ControlClientTest`: pairing URI, control frames, X.509 identity, SPKI pin) + **.NET 63 xUnit cases** (35 core + 9 host + 19 control). 7 TLS integration cases are skipped in the local Windows 10 sandbox (Schannel `AcquireCredentialsHandle 0x8009030D`) and are force-run in CI on Linux and Windows via the control self-test runner. CI: `ci.yml` (Ubuntu/Windows) + `rust.yml` (Ubuntu/Windows, incl. audio-selftest + GUI build/`--check`) + `android.yml` (Rust JNI cross-compile + JVM unit tests + debug APK) + manual `macos-manual.yml` + release workflow.


## Rust native core (0.8.0-wip) — the extreme-performance path

The C#/.NET prototype proved the protocol, security and product features. The performance-critical core now has a clean-room Rust implementation (`rust/`): **no GC, no heap allocations in steady-state hot paths, fixed-capacity buffers, caller-provided seal buffers, release profile with thin LTO + `panic=abort` + strip + codegen-units=1**.

| Crate | What it does | Verified |
|---|---|---|
| `audiosync-proto` | 20-byte media header encode/parse (zero-alloc), 64-packet replay window, `deviceId = SHA-256(SPKI)` | 6 tests |
| `audiosync-crypto` | HKDF-SHA256 per-direction keys, AES-256-GCM (header as AAD, nonce=sessionId‖0‖seq, 16 B tag), `seal_into`/`open_into`/`open_in_place`, replay, **`RawAes256Gcm` / `seal_raw_into` / `open_raw_into`** (caller-provided output, ciphertext‖tag, zero-alloc, NIST SP 800-38D vector) | 14 tests incl. GlobalAlloc zero-allocation assertions |
| `audiosync-jitter` | fixed-capacity ring jitter buffer (256 frames, 1200 B inline slots), adaptive target + manual override, PLC markers, NACK hints, EWMA jitter estimate | 12 tests; offer/pop zero-allocation and payload borrowed zero-copy |
| `audiosync-media` | `MediaFanOut`: encode once, seal per receiver (own secret/session/pipeline/stream/seq), send-callback failure isolation, thread-safe stats, `send_into` reuses caller buffer | 6 tests incl. 8×50 concurrency + zero-alloc steady-state |
| `audiosync-cli` (`audiosync-rs`) | `host` / `listen` (WAV or WASAPI loopback ↔ libopus 10 ms ↔ AES-GCM ↔ UDP); **`host serve`** (QR/TLS pairing, local approval, trusted-device auto-reconnect via `--identity-dir`/`--trusted-store`, `--mdns` advertise, `--lan` (auto-detect LAN IPv4, filters VPN/virtual NICs) / `--bind` / `--advertise-host` LAN mode, `--auto-approve` or stdin approve/deny) and **`listener connect`** (QR URI or host/port/token/host-id, token optional/expired-QR fallback for trusted reconnect); **`discover`** (mDNS browse `_audiosync._tcp`, `event: host/discover_finished`); `audio-selftest`; `demo`; `bench` (160 B seal/open, jitter, **64 KiB raw AES-256-GCM** `aes_gcm_64k_seal_into`/`open_into` with `--large-iters`); stdout machine events `event: <JSON>` | 20 tests (incl. 13 control↔audio subprocess E2E) |
| `audiosync-audio` | libopus via `audiopus` 0.3 (48 kHz stereo, 10 ms = 480 samples/ch, PLC on missing frames), strict 48 kHz/16-bit/stereo WAV reader/writer, Windows WASAPI loopback capture + playback (`wasapi` 0.29, `cfg(windows)`) | 6 tests + selftest |
| `audiosync-control` | ECDSA P-256 device credentials (rcgen), `deviceId = SHA-256(SPKI)`, **rustls 0.23 mutual TLS 1.3** with SPKI pin/allowlist verifier (mandatory client cert; `PeerPolicy::accept_any()` for first-time pairing only, still checks cert validity), QR `audiosync://pair?...`, `PairingOffer` (one-time token enforced server-side), `HostApprovalGate`, `TrustedDeviceStore` **wired into the server**: trusted devices skip pairing token and auto-approve with feature intersection, manual approvals persist automatically, `SessionGrant.peer_device_id`/`peer_addr`/`udp_port`, **mDNS discovery module** (`MdnsAdvertiser`/`browse`, `_audiosync._tcp.local.`, TXT `id`/`name`/`udpPort`) | 19 tests (+1 ignored live-mDNS test) |
| `audiosync-gui` | **Native desktop GUI** (egui/eframe 0.31.1, qrcode 0.14.1, no async runtime): Host page (loopback/WAV, control port, identity dir + trusted devices, mDNS advertise, LAN mode, pairing code + QR, Approve/Deny, stats/logs) and Connect page (QR URI, **mDNS Discover hosts** click-to-fill, host/port/host-id with optional token for trusted reconnect, WAV or `--device`); spawns `audiosync-rs` as a child process and parses `event: <JSON>`; `--backend`, `--check` | 14 tests; release binary ≈ 3.9 MiB; measured window-visible median 352 ms, WS 55–73 MB (over budget) |
| `audiosync-jni` (`audiosync_core`) | **Android Rust receive core**: `ReceiverCore` = UDP receive → `MediaProtector` (AES-256-GCM + replay) → fixed jitter buffer → 10 ms frame queue (kind 0 + Opus payload, kind 1 PLC, ≤10 tail PLC, bounded 256-frame queue); JNI exports `nativeStart`/`nativeLocalPort`/`nativePoll`/`nativeStats`/`nativeStop` for `com.audiosync.receiver.NativeCore`; pure Rust (no C deps), `cdylib` + `rlib` | 11 tests (host); cross-compiled for arm64-v8a/x86_64 in android.yml |

```bash
cd rust
cargo test --workspace --release
cargo run --release -p audiosync-cli -- audio-selftest          # real Opus + AES-GCM + UDP roundtrip
cargo run --release -p audiosync-cli -- demo --frames 120 --loss 3
cargo run --release -p audiosync-cli -- bench

# real Opus audio over UDP: one host -> N listeners (WAV or --loopback/--device on Windows)
cargo run --release -p audiosync-cli -- host --wav input.wav --passphrase audio-e2e-pass --to 127.0.0.1:29251,127.0.0.1:29252
cargo run --release -p audiosync-cli -- listen --port 29251 --passphrase audio-e2e-pass --out-wav recv1.wav --seconds 2.4

# control-plane driven (no shared passphrase): QR/TLS pairing -> local approval -> session -> Opus/UDP audio
cargo run --release -p audiosync-cli -- host serve --wav input.wav --control-port 29161
#   host prints an `event: {"type":"listening",...,"qr":"audiosync://pair?..."}` line and waits for approval.
#   type `approve` (or use --auto-approve); in another terminal:
cargo run --release -p audiosync-cli -- listener connect --qr "audiosync://pair?..." --out-wav recv.wav --seconds 3

# LAN + mDNS: advertise this host for phones/GUI on the same network; discover hosts
cargo run --release -p audiosync-cli -- host serve --wav input.wav --identity-dir host-id --mdns --lan
cargo run --release -p audiosync-cli -- discover --timeout 1500
# trusted reconnect: same listener identity dir + host identity dir (hostdir/trusted.json); token may be omitted
cargo run --release -p audiosync-cli -- listener connect --host 192.168.1.10 --control-port 29161 --host-id <64-hex> --identity-dir listener-id --out-wav recv.wav --seconds 3

# native desktop GUI (Host / Connect pages, mDNS Discover, LAN mode); release zips contain both binaries
cargo run --release -p audiosync-gui
```

Rust audio selftest (local, 0.5.0-wip): `sent_frames=100 authenticated=100 auth_failed=0 decoded_frames=100 plc_frames=0 output_frames=48000 duration_s=1.000 rms=5804.6` → PASS. Real host→2 listeners with a 1 s WAV: 100 Opus frames each, both `authenticated=100`, output WAV 48 kHz/16-bit/stereo, RMS ≈ 5598 (input 5792). `--loopback` initialises on Windows but captured 0 frames in the silent headless machine; `--device` playback and real loopback audio still need hardware verification. CMake 4.x builds of `audiopus_sys` need `CMAKE_POLICY_VERSION_MINIMUM=3.5` (set in CI).

Control-plane↔audio E2E (local, 0.6.0-wip): `host serve --auto-approve` + `listener connect` with a 1 s 48 kHz WAV → host `sentFrames=100 sentDatagrams=100 failedSends=0`; listener `authenticated=100 authFailed=0 decodedFrames=100 emitted=120 plcFrames=20`, output WAV 57,600 frames (1.2 s, 48 kHz/16-bit/stereo, RMS 5362 vs input 5792.4); both exit 0. The extra 20 PLC frames = 10 drain + 10 explicit end-of-stream tail (WIP limitation; no EOS packet yet). Native GUI release binary: 4,055,040 bytes (≈3.87 MiB), 14 tests; it spawns `audiosync-rs` as a child process and parses `event: <JSON>` lines. Desktop GUI first-frame/startup/latency are still unmeasured.

Trusted reconnect + mDNS (local, 0.7.0-wip): first pairing approves and persists `identity-dir/trusted.json`; a second `host serve` with the same identity dir auto-approves the same listener without `approval_requested` (host events: `listening`, `session_established` with real `peerDeviceId`, `stream_stats`, `finished`), listener receives 100 authenticated frames / 0 auth failures → 57,600-frame 1.2 s WAV; an unknown device without token is rejected with `invalid_pairing_token`. Real mDNS: `host serve --mdns --seconds 5` + `discover --timeout 1500` found the host with matching name/deviceId/port/addresses. Android: 19 JVM unit tests; a JVM control client completed TLS 1.3 handshake + CreateSession against the Rust host and decrypted 5/5 Opus UDP packets with the session secret (JDK SunJSSE harness, not an Android device).

0.8.0-wip measured snapshot (Windows 10 dev box, Intel i7-8700, 16 GiB; details in [docs/PERFORMANCE.md](docs/PERFORMANCE.md) §10): **WASAPI loopback** captured a real 2 s 440 Hz tone → 85 frames/85 authenticated, WAV peak 3746, RMS≈2407 (was 0 frames in silence); `listen --device` ran 200 frames/10 PLC without error (audible output not ear-verified). **64 KiB AES-256-GCM**: seal 1.16–1.22 GB/s, open 1.04–1.22 GB/s, 0 allocs in a quiet window (meets ≥1 GB/s); under 100% CPU load it drops to 0.22–0.82 GB/s. **CLI startup**: `--help` median 8.7 ms, `host serve` spawn→listening median 13.0 ms. **Memory**: host serve idle WS 7.49 MiB / streaming peak ≈7.4 MiB (within budgets); **GUI** window-visible median 352 ms (204–800 ms) and WorkingSet 55–73 MB / Private 99–121 MB — **exceeds the ≤150 ms window/≤20 MB idle budgets** (first-frame-present still unmeasured). Android JNI core: 11 host tests; not device-tested.

**Local snapshot** (Windows 10 dev box, release build, counting global allocator, single run — a smoke signal, not an acceptance gate):

- `seal_into`: ~258–310 ns/op at 160 B payload (~520–620 MB/s); `open_into`: ~360–380 ns/op (~420–440 MB/s); **0 allocations**.
- `jitter offer`: ~40–70 ns/op; `jitter pop`: ~8–11 ns/op; **0 allocations** (compare the .NET prototype; this is the hot-path budget win).
- `demo` 1 host → 3 listeners, 120 frames, 3% loss: 360 datagrams, 349 authenticated, 0 auth failures, 11 PLC frames, `result=OK`.
- Hard gates (first-frame startup, end-to-end audio latency, RSS/CPU, binary size, large-buffer AES ≥ 1 GB/s) are in [docs/PERFORMANCE.md](docs/PERFORMANCE.md). Startup/latency hardware measurements are **not done yet**; large-buffer AES-GCM throughput is not yet measured (the bench above is per 160 B datagram).

CI: `.github/workflows/rust.yml` runs `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test --workspace --release`, `audio-selftest`, `demo`, `bench`, builds the desktop GUI and runs `audiosync-gui --check` on Ubuntu and Windows; `android.yml` cross-compiles `audiosync-jni` for arm64-v8a/x86_64 with the NDK into `jniLibs`, runs JVM unit tests + builds the debug APK. Releases also package `audiosync-desktop-win-x64.zip` / `audiosync-desktop-linux-x64.zip` (CLI + GUI).

## Quick start

```bash
git clone https://github.com/wyt1203/audio-sync-wip.git
cd audio-sync-wip
dotnet test -c Release
dotnet run --project src/AudioSync.Cli -c Release -- demo --frames 120 --loss 0.03
```

Expected tail:

```
frames=120 sent=116 simulated_loss=4 received=116 auth_or_replay_failures=0
playout: delivered=116 plc=4 total=120 jitter_buffer_target=3 jitter_ms=1.4 buffered=0
```

Real audio path (Opus + UDP + WAV):

```bash
# deterministic in-memory/real-UDP Opus roundtrip (no hardware needed)
dotnet run --project src/AudioSync.Host -c Release -- selftest

# two-process PC→PC: host sends a 48k/16-bit/stereo WAV over UDP; listener writes what it decoded
# (use --loopback / --device on Windows to use real audio devices)
dotnet run --project src/AudioSync.Host -c Release -- host --wav input.wav --to 127.0.0.1:29162
dotnet run --project src/AudioSync.Host -c Release -- listener --port 29162 --out-wav received.wav --seconds 2.2
```

`--loopback` and `--device` are implemented but not yet verified on hardware in our headless environment; `--wav`/`selftest` are covered by tests.

Fan-out (one host → many listeners, free forever):

```bash
# start N listeners on different ports (each writes its own WAV)
dotnet run --project src/AudioSync.Host -c Release -- listener --port 29171 --out-wav l1.wav --seconds 3 --passphrase fanout-demo
#... repeat for 29172, 29173
dotnet run --project src/AudioSync.Host -c Release -- host --passphrase fanout-demo --wav input.wav --to 127.0.0.1:29171,127.0.0.1:29172 --to 127.0.0.1:29173
```

Android debug APK is built by the `android` workflow (artifact `audiosync-receiver-debug`).

### Rust desktop quick start (0.6.0-wip)

```bash
cd rust
cargo run --release -p audiosync-cli -- audio-selftest
# Host: pick WAV or --loopback; prints QR + 6-digit code + token, waits for approval
cargo run --release -p audiosync-cli -- host serve --wav input.wav --control-port 29161
# in the host terminal type: approve        (or add --auto-approve for unattended tests)
# Listener: paste the printed QR URI (or pass --host/--control-port/--token/--host-id)
cargo run --release -p audiosync-cli -- listener connect --qr "audiosync://pair?..." --out-wav received.wav --seconds 3
# Native desktop GUI (spawns audiosync-rs; release zips contain both binaries)
cargo run --release -p audiosync-gui
```

Release zips `audiosync-desktop-win-x64.zip` and `audiosync-desktop-linux-x64.zip` contain both `audiosync-rs` and `audiosync-gui`.

## Repository layout

```
src/AudioSync.Core/       protocol, crypto, jitter buffer, approval, pairing
src/AudioSync.Cli/        `audiosync` demo/selftest CLI
src/AudioSync.Host/       real audio path: WASAPI loopback/WAV → Opus → UDP → jitter/PLC → WAV/NAudio
src/AudioSync.Control/    device identity, TLS 1.3 SPKI-pinned channel, QR pairing, approval channel
src/AudioSync.Control.Tests/  control-plane tests
tests/AudioSync.Core.Tests/   xUnit tests
tests/AudioSync.Host.Tests/   xUnit tests + local reflection runner
rust/                     Rust native core: proto, crypto, jitter, media fan-out, audio (libopus/WASAPI), control (TLS/identity/approval/trusted/mDNS), JNI receive core (Android), CLI (`audiosync-rs`), desktop GUI (`audiosync-gui`)
android/                  Android receiver prototype (Kotlin, Gradle, MediaCodec/AudioTrack, control-plane client, Rust JNI receiver + Kotlin fallback, JVM tests)
docs/                     architecture, protocol, performance budgets, premium parity, prior art, security
scripts/                  startup/latency measurement scripts
.github/workflows/        ci, rust, release, codeql, android, macos-manual
```

## Roadmap (short)

- **M0 (done in 0.1.0-wip except hardware verification)**: real Opus (Concentus) + WASAPI loopback capture + playback + two-process PC→PC demo (`AudioSync.Host`); hardware loopback/playback still to verify on a machine with audio devices.
- **Rust path (0.8.0-wip)**: Android Rust JNI receive core (UDP+crypto+jitter; Kotlin MediaCodec/AudioTrack; fallback), WASAPI loopback verified with a real tone, 64 KiB AES-GCM bench (≥1 GB/s quiet), first startup/memory measurements (host CLI ~9–13 ms, host ~7.5 MiB; **GUI 352 ms / 55–73 MB over budget**), 108 Rust tests + 19 Android JVM tests; next: GUI performance optimization, real-device verification, end-to-end latency, Linux/macOS audio.
- **M1**: finish control plane (TLS 1.3 + framed JSON now → gRPC/protobuf later), host approval UI/CLI, wire discovery + trusted devices into CLI/UI, reconnect, **multi-receiver fan-out** (core + host CLI done; dynamic join with control sessions pending), adaptive + manual jitter buffer, diagnostics, Android receiver.
- **M2**: Android receiver (Oboe) + Android mic sender, multi-stream (system + mic), macOS/Linux capture, packaging & installers.
- **M3**: WebRTC media for WAN/browser, multi-peer sessions, virtual audio devices (later), iOS receiver.

Full milestone + acceptance metrics: [ROADMAP.md](ROADMAP.md). Research that feeds this: [docs/PRIOR-ART.md](docs/PRIOR-ART.md).

## Security

AudioRelay-style design lessons are documented in [docs/PROTOCOL.md](docs/PROTOCOL.md) §8. This project will never ship a mode that sends plaintext audio over the network. Report vulnerabilities via [SECURITY.md](SECURITY.md).

## License

MIT © 2026 AudioSync contributors. Third-party prior art is referenced for ideas only; see [docs/PRIOR-ART.md](docs/PRIOR-ART.md) for licenses of projects we do **not** copy code from.

> Note: repository currently lives under `wyt1203` while the `XueyuanPang` account is being connected; it will move there once available.
