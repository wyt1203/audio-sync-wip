# Changelog

## [0.8.0-wip] — 2027-01-03

- **Android Rust JNI receive core**: new `audiosync-jni` crate (`audiosync_core`, cdylib+rlib, pure Rust, `jni` 0.21): `ReceiverCore` = UDP receive → MediaProtector (AES-256-GCM + replay) → fixed jitter buffer → 10 ms frame queue (kind 0 + Opus payload, kind 1 PLC, ≤10 tail PLC, 256-frame bounded queue) with stats; JNI exports `nativeStart`/`nativeLocalPort`/`nativePoll`/`nativeStats`/`nativeStop` for `com.audiosync.receiver.NativeCore`; 11 host tests. Android: `NativeCore.kt`, `RustAudioReceiver.kt` (nativePoll frames → MediaCodec → AudioTrack), `ReceiverBackend`, `ReceiverService` prefers Rust core when `libaudiosync_core.so` is loaded and falls back to the Kotlin receiver otherwise. `android.yml` cross-compiles arm64-v8a/x86_64 with the NDK (installs NDK 26.3.11579264 if absent) into `jniLibs` (gitignored). Not yet device-tested.
- **Crypto/bench**: `RawAes256Gcm` + `seal_raw_into`/`open_raw_into` (ciphertext‖tag, caller buffer, zero-alloc, NIST SP 800-38D vector, tamper/too-small tests; crypto 14 tests); CLI `bench` adds 64 KiB `aes_gcm_64k_seal_into`/`aes_gcm_64k_open_into` (+ `--large-iters`, default 2000). Quiet window: seal 1.16–1.22 GB/s, open 1.04–1.22 GB/s, 0 allocs/op (meets ≥1 GB/s); at 100% system load drops to 0.22–0.82 GB/s (shared dev-box CPU contention; AES-NI/PCLMULQDQ enabled, no VAES).
- **First real measurements (Windows 10, i7-8700, 16 GiB; docs/PERFORMANCE.md §10)**: CLI `--help` median 8.69 ms (p95 11.7 ms, n=30); `discover --timeout 1` median 13.81 ms; `host serve` spawn→listening median 13.0 ms (10–20 ms, n=10); `host serve` idle WS 7.49 MiB / Private 1.46 MiB, streaming peak WS ≈7.4 MiB (within budgets). **GUI**: process start→main window visible median 352 ms (204–800 ms, n=8), WS 55–73 MB / Private 99–121 MB — over the 150 ms/20 MB budgets; first-frame-present still unmeasured.
- **WASAPI hardware verification**: loopback capture during real playback of a 2 s 440 Hz tone → 85 frames / 85 authenticated / 0 auth failures, WAV peak 3746, RMS≈2407 (previously 0 frames in silence; loopback seems to deliver only while audio is active); `listen --device` ran 200 frames + 10 PLC, exit 0 (audible output not ear-verified).
- **Tests**: Rust 108 tests across 9 crates (+1 ignored live-mDNS test); Android JVM 19; fmt/clippy clean.
- **Limitations**: Android JNI not device-tested; NDK cross-compile only verified in CI; GUI over memory/startup budgets; end-to-end latency still unmeasured; 64 KiB AES throughput not stable under full CPU load.

## [0.7.0-wip] — 2027-01-03

- **Trusted-device reconnect**: `ControlServer` now integrates `TrustedDeviceStore` (`set_trusted_store`): devices approved once are persisted automatically (`identity-dir/trusted.json` by default, or `--trusted-store`), reconnect without a pairing token and are auto-approved with feature intersection (must include CanReceiveAudio); unknown devices still need a valid one-time token + local approval; `SessionGrant.peer_device_id` added. Control crate: 19 tests (+1 ignored).
- **CLI discovery & LAN**: `audiosync-rs discover [--timeout ms]` (mDNS browse `_audiosync._tcp`, `event: host/discover_finished`); `host serve --mdns` advertises via mDNS; `host serve --lan` (bind 0.0.0.0 + auto-detected LAN IPv4; uses `if-addrs` and filters VPN/virtual NICs because the default route may be a WARP tunnel; override with `--advertise-host`), `--bind`, `--advertise-host`; `listening` event adds `advertiseHost`; `listener connect` accepts no token / expired QR for trusted reconnect. 13 real subprocess E2E tests in CLI (20 total).
- **Desktop GUI**: Host page gains mDNS advertise + LAN-mode checkboxes and shows trusted-device persistence hint; Connect page gains **Discover hosts (mDNS)** with click-to-fill and optional token for trusted reconnect. Still 14 tests.
- **Android control-plane client**: paste pairing URI → generated ECDSA P-256 self-signed identity persisted in `filesDir/identity.json` → TLS 1.3 mutual auth with SPKI pin → RequestConnection/WatchApproval/CreateSession → receive Opus/UDP audio using the session `sessionId` + 32-byte `sessionSecret`; legacy passphrase path kept. 19 JVM unit tests (pairing URI, control frames, X.509 cert, SPKI pin); Android 10+ required for TLS 1.3; not yet run on a device.
- **CI**: `android.yml` now runs `gradle -p android testDebugUnitTest` before building the APK.
- **Limitations**: WASAPI loopback/playback still not hardware-verified; mDNS discover is a one-shot browse; Android control flow verified only with a JVM harness against the Rust host (no device/emulator); startup/latency/RSS/CPU remain unmeasured targets; tail PLC frames still added at end of stream.

## [0.6.0-wip] — 2027-01-02

- **Control-plane ↔ audio glue (CLI)**: `audiosync-rs host serve` (QR/TLS pairing → pairing-token check → local approval → session → Opus/UDP send) and `listener connect` (QR URI or host/port/token/host-id → TLS pin → request → approval watch → session → receive → WAV/playback); stdout machine events are `event: <JSON>` lines, human logs on stderr; `--identity-dir` persists identity.crt/identity.key; `--auto-approve` or stdin `approve [id]` / `deny [id]` / `quit`; 6 real subprocess tests (auto-approve E2E, stdin approve, deny, wrong pairing token, EOF with/without pending). Local E2E: 1 s WAV → 100 frames, 100 authenticated, 0 auth failures, output 57,600 frames (1.2 s, 20 PLC tail frames), RMS 5362 vs input 5792.4.
- **Control crate extensions**: `ControlServer::set_pairing_offer` (one-time pairing token enforced, `invalid_pairing_token`), `pending_approvals()`, `SessionGrant.peer_addr`/`udp_port` (`udpPort=0` rejected), `PeerPolicy::accept_any()` for first-time pairing only (still validates cert parse/ECDSA/validity, mandatory client cert, rustls handshake signatures), mDNS `discovery` module (`MdnsAdvertiser`/`browse`, `_audiosync._tcp.local.`, TXT `id`/`name`/`udpPort`, mdns-sd 0.23.1); 16 tests (+1 ignored live-mDNS test).
- **Native desktop GUI** (`audiosync-gui`, new crate): egui/eframe 0.31.1 + qrcode 0.14.1; Host page (loopback/WAV, control port, pairing code + QR, Approve/Deny, session/stats/logs) and Connect page (QR URI or host/port/token/host-id, WAV or `--device`); spawns `audiosync-rs` as a child process and parses `event: <JSON>`; `--backend`, `--check`; 14 tests; release binary 4,055,040 bytes (≈3.87 MiB).
- **CI / release**: `rust.yml` builds the GUI and runs `audiosync-gui --check`; `release.yml` adds `gui-build` producing `audiosync-desktop-win-x64.zip` and `audiosync-desktop-linux-x64.zip` (CLI + GUI). Rust workspace: 82 tests across 8 crates (+1 ignored).
- **Limitations**: WASAPI `--loopback`/`--device` still not hardware-verified; mDNS module not yet wired into CLI auto-discovery; Android unchanged (no control channel yet); startup/latency/RSS/CPU remain unmeasured targets; end-of-stream tail adds 20 PLC frames (drain + flush).

## [0.5.0-wip] — 2027-01-02

- **Rust audio** (`audiosync-audio` + CLI `host`/`listen`/`audio-selftest`): real libopus via `audiopus` 0.3 (48 kHz stereo, 10 ms, PLC), strict WAV I/O, Windows WASAPI loopback capture + playback (`wasapi` 0.29), multi-target `host --to`, real UDP Opus end-to-end; selftest PASS, 6+7 tests. `--loopback` initialised but silent in the headless test box; `--device` not hardware-verified.
- **Rust control plane** (`audiosync-control`): rcgen ECDSA P-256 device credentials (365 d), SPKI deviceId, rustls 0.23 mutual TLS 1.3 with SPKI pin/allowlist verifier (mandatory client cert), QR pairing payload, PairingOffer (code/token/TTL/lockout), HostApprovalGate, TrustedDeviceStore, control frames + minimal TLS RequestConnection→Approve→WatchApproval→CreateSession; 11 tests.
- **Android**: foreground service `ReceiverService` (mediaPlayback FGS, notification + Stop action, PARTIAL_WAKE_LOCK), POST_NOTIFICATIONS flow, NsdManager `_audiosync._tcp` discovery with clickable host list.
- **CI**: `rust.yml` now builds libopus via CMake (`CMAKE_POLICY_VERSION_MINIMUM=3.5`), runs `audio-selftest`; release Rust binaries include audio/control (host/listen).
- Rust workspace: 57 tests across 7 crates.

## [0.4.0-wip] — 2026-12-30

- **Rust native core** (`rust/`, workspace with glob members):
  - `audiosync-proto`: zero-alloc 20-byte MediaHeader, replay window, device identity.
  - `audiosync-crypto`: HKDF-SHA256 per-direction keys, AES-256-GCM (AAD=header), zero-alloc seal_into/open_into/open_in_place, replay.
  - `audiosync-jitter`: fixed-capacity ring buffer, zero-alloc offer/pop, PLC markers, NACK hints, adaptive target.
  - `audiosync-media`: MediaFanOut per-target keys/session/seq, failure isolation, thread-safe stats, zero-alloc send_into.
  - `audiosync-cli` (`audiosync-rs`): demo (real UDP + AES-GCM + N receivers + synthetic clock) and bench (seal/open + jitter ns/op + allocator counts).
  - 38 tests pass locally; fmt/clippy clean; zero-allocation assertions on hot paths.
- `docs/PERFORMANCE.md` + `scripts/measure_android_startup.ps1` / `measure_latency_template.py`: hard performance gates and measurement methodology (targets, not yet measured numbers).
- `.github/workflows/rust.yml` (Ubuntu/Windows: fmt, clippy, tests, demo, bench); release workflow adds Rust CLI x64 binaries (Windows/Linux).

## [0.3.0-wip] — 2026-12-30

Pre-release foundation with unlimited fan-out, UDP + mDNS discovery, trusted-device store, and an Android receiver prototype.

- Multi-receiver fan-out (encode once → unlimited receivers), UDP + mDNS discovery, trusted-device store, Android receiver prototype built in CI.
- CI: Ubuntu/Windows on push/PR; macOS tests moved to manual `macos-manual.yml`; Android build in `android.yml`. Release `v0.3.0-wip` published (13 assets: 6 host binaries, 6 RID binaries, receiver debug APK).
- Local runner status: Core 31/31, Host 8/8, Control 6/6 pass; 7 Control TLS integration tests skipped on this Windows 10 sandbox (run on Linux/Windows CI).
- Next: control-plane↔media glue (`host serve` / `listener connect`), host UI, hardware verification.

## [0.2.0-wip] — 2026-12-30

First public pre-release tag (`v0.2.0-wip`, GitHub prerelease on `main`).

- Published six self-contained single-file binaries: `audiosync-linux-x64`, `audiosync-linux-arm64`, `audiosync-osx-x64`, `audiosync-osx-arm64`, `audiosync-win-x64.exe`, `audiosync-win-arm64.exe`.
- Feature set as described under 0.1.0-wip (Core + Host + Control). Local runner checks: Core 31/31, Host 8/8, Control 6/6 pass; 7 Control TLS integration tests are skipped on this Windows 10 sandbox (Schannel 0x8009030D) and are intended to run in CI.

## [0.1.0-wip] — 2026-12-30

Initial public foundation.

- AudioSync.Core: 20-byte media header, replay window, HKDF-SHA256 + AES-256-GCM media protection with header AAD, anti-replay, adaptive jitter buffer with PLC markers and NACK hints, host approval gate (5-min timeout, feature bits), pairing sessions (TTL, 5-attempt lockout), deviceId = SHA-256(SPKI).
- AudioSync.Cli: `audiosync demo` — real UDP loopback + AES-256-GCM with deterministic playout clock; prints delivery/PLC/jitter stats.
- Tests: 31 xUnit cases (protocol, crypto, anti-replay, jitter/PLC, approval, pairing, identity).
- CI: GitHub Actions for ubuntu/windows/macos; release workflow for self-contained binaries on tags; CodeQL; Dependabot.
- AudioSync.Host (M0, WIP): real Opus via Concentus 2.2.3; `host` (WASAPI loopback or 48k/16-bit/stereo WAV → 48 kHz stereo → Opus 10 ms → AES-256-GCM → UDP) and `listener` (UDP → auth/jitter → Opus decode/PLC → NAudio playback or WAV). 8 host tests + selftest pass locally; hardware loopback/playback not yet verified headless.
- AudioSync.Control (M1 foundation): `DeviceCredentials` (self-signed ECDSA P-256, 365 days, PEM), `DevicePin`/`TlsPeerValidator` (SPKI pin/allowlist + validity/ECDSA checks), `TlsControl` (mTLS, server requires client cert, mutual pinning, TLS 1.3 preferred), `PairingQr`/`PairingOffer` (audiosync://pair QR, one-time token, 6-digit code, TTL), `ControlClient`/`ControlServer` (4-byte length-prefixed JSON frames over TLS: RequestConnection, WatchApproval server stream, CreateSession; local Approve/Deny wired to HostApprovalGate). 6 unit tests pass locally; 7 TLS integration tests force-run in CI.
- Docs: README, architecture, wire protocol draft, roadmap, premium parity, prior art, security, contributing.
