# Changelog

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
