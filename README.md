# AudioSync — WIP

[![ci](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml/badge.svg)](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> **Status: WIP / 0.3.0-wip (prerelease).** Working foundation: protocol, crypto, jitter buffer, approval/pairing, real Opus+UDP audio (WAV-verified; WASAPI loopback/playback implemented, hardware not yet verified), TLS 1.3 control-plane foundation, **multi-receiver fan-out (encode once → unlimited receivers)**, **UDP + mDNS discovery**, **trusted-device store**, and an **Android receiver prototype** built in CI. Next: control-plane↔media glue (`host serve` / `listener connect`), host UI, hardware verification. Pre-release binaries: [v0.3.0-wip](https://github.com/wyt1203/audio-sync-wip/releases/tag/v0.3.0-wip). Star/watch to follow along.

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

## What works today (0.1.0-wip)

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
- **Android receiver prototype** (`android/`): single-Activity Kotlin app (XML UI) — UDP receive → 20-byte header → HKDF/AES-256-GCM/replay window → jitter buffer → `MediaCodec` `audio/opus` → `AudioTrack` 48 kHz stereo. Defaults align with Host (`29162`, sessionId `0x4153594E`, passphrase `audiosync-demo-passphrase`). Built by `.github/workflows/android.yml` into a debug APK artifact. Limitations: MediaCodec has no explicit Opus PLC (silence fill), no foreground service/notification/NSD/control channel yet, **not yet run on a device**.
- **`AudioSync.Control`** (M1 foundation): `DeviceCredentials` (self-signed ECDSA P-256, 365-day validity, PEM export/load, deviceId = SHA-256(SPKI)), `DevicePin`, `TlsPeerValidator` (validity/ECDSA/self-signed chain + SPKI pin/allowlist), `TlsControl` (TLS 1.3 preferred, mandatory client cert, mutual pin verification; TLS 1.2 fallback on old Windows), `PairingQr`/`PairingOffer` (QR `audiosync://pair?...`, one-time token + 6-digit code + TTL), and `ControlClient`/`ControlServer` (4-byte length-prefixed JSON frames over TLS; RequestConnection, WatchApproval server-stream, CreateSession, local Approve/Deny wired to `HostApprovalGate`; gRPC/protobuf is a planned upgrade).
- **`AudioSync.Host`** — real audio path (M0): `host` captures Windows WASAPI loopback (or reads a 48k/16-bit/stereo WAV), resamples to 48 kHz stereo, encodes Opus 10 ms frames (Concentus, 128 kbps default), seals with the core crypto and sends over UDP; `listener` receives/authenticates, jitter-buffers, decodes with Opus PLC and plays through NAudio or writes a WAV. Cross-platform build with OS guards; headless CI proves the WAV/UDP/Opus path, real loopback/device playback awaits a machine with speakers/mic.
- Tests: 63 xUnit cases (35 core + 9 host + 19 control) covering codec, crypto, anti-replay, jitter/PLC, approval, pairing, Opus encode/decode + PLC, WAV validation, UDP loopback, fan-out, ECDSA/SPKI pinning, QR/token pairing, control frames, TLS/approval integration, UDP discovery, mDNS profile/TXT/SRV and trusted-device persistence. 7 TLS integration cases are skipped in the local Windows 10 sandbox (Schannel `AcquireCredentialsHandle 0x8009030D`) and are force-run in CI on Linux and Windows via the control self-test runner. CI runs on GitHub Actions for Linux/Windows (`ci.yml`) + CLI/Host self-tests; macOS runtime tests moved to the manual `macos-manual.yml` workflow because GitHub-hosted macOS runners were being queue-cancelled (release jobs cross-publish osx-x64/osx-arm64 from Linux). A separate workflow builds the Android debug APK (artifact `audiosync-receiver-debug`, ~0.8 MB).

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

## Repository layout

```
src/AudioSync.Core/       protocol, crypto, jitter buffer, approval, pairing
src/AudioSync.Cli/        `audiosync` demo/selftest CLI
src/AudioSync.Host/       real audio path: WASAPI loopback/WAV → Opus → UDP → jitter/PLC → WAV/NAudio
src/AudioSync.Control/    device identity, TLS 1.3 SPKI-pinned channel, QR pairing, approval channel
src/AudioSync.Control.Tests/  control-plane tests
tests/AudioSync.Core.Tests/   xUnit tests
tests/AudioSync.Host.Tests/   xUnit tests + local reflection runner
android/                  Android receiver prototype (Kotlin, Gradle, MediaCodec/AudioTrack)
docs/                     architecture, protocol, premium parity, prior art
.github/workflows/        ci, release, codeql, android
```

## Roadmap (short)

- **M0 (done in 0.1.0-wip except hardware verification)**: real Opus (Concentus) + WASAPI loopback capture + playback + two-process PC→PC demo (`AudioSync.Host`); hardware loopback/playback still to verify on a machine with audio devices.
- **M1**: finish control plane (TLS 1.3 + framed JSON now → gRPC/protobuf later), host approval UI/CLI, wire discovery + trusted devices into CLI/UI, reconnect, **multi-receiver fan-out** (core + host CLI done; dynamic join with control sessions pending), adaptive + manual jitter buffer, diagnostics, Android receiver.
- **M2**: Android receiver (Oboe) + Android mic sender, multi-stream (system + mic), macOS/Linux capture, packaging & installers.
- **M3**: WebRTC media for WAN/browser, multi-peer sessions, virtual audio devices (later), iOS receiver.

Full milestone + acceptance metrics: [ROADMAP.md](ROADMAP.md). Research that feeds this: [docs/PRIOR-ART.md](docs/PRIOR-ART.md).

## Security

AudioRelay-style design lessons are documented in [docs/PROTOCOL.md](docs/PROTOCOL.md) §8. This project will never ship a mode that sends plaintext audio over the network. Report vulnerabilities via [SECURITY.md](SECURITY.md).

## License

MIT © 2026 AudioSync contributors. Third-party prior art is referenced for ideas only; see [docs/PRIOR-ART.md](docs/PRIOR-ART.md) for licenses of projects we do **not** copy code from.

> Note: repository currently lives under `wyt1203` while the `XueyuanPang` account is being connected; it will move there once available.
