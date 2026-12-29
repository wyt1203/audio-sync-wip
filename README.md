# AudioSync — WIP

[![ci](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml/badge.svg)](https://github.com/wyt1203/audio-sync-wip/actions/workflows/ci.yml)
[![license: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)

> **Status: WIP / 0.1.0-wip.** Early foundation — protocol, crypto, jitter buffer and approval logic are in place and tested; real audio device I/O and the mobile/desktop apps are next. Star/watch to follow along.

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
│ Control: TLS 1.3 + protobuf/gRPC     │◄───────►│ Control: TLS 1.3 + protobuf/gRPC      │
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
- Tests: 31 xUnit cases covering codec, crypto, anti-replay, jitter/PLC, approval and pairing.
- CI on GitHub Actions for Linux/Windows/macOS + CLI self-test.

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

No audio hardware is needed for the self-test. Real device I/O lands in milestone M1 (see [ROADMAP.md](ROADMAP.md)).

## Repository layout

```
src/AudioSync.Core/       protocol, crypto, jitter buffer, approval, pairing
src/AudioSync.Cli/        `audiosync` demo/selftest CLI
tests/AudioSync.Core.Tests/  xUnit tests
docs/                     architecture, protocol, premium parity, prior art
.github/workflows/        ci, release, codeql
```

## Roadmap (short)

- **M0 (now → 2 weeks)**: real Opus (`Concentus`/libopus) + Windows WASAPI loopback capture + playback; two-process PC→PC demo.
- **M1**: TLS 1.3 control plane (protobuf/gRPC), device certificates + SPKI pin, host approval UI/CLI, mDNS + QR + manual address, reconnect, **multi-receiver fan-out**, adaptive + manual jitter buffer, diagnostics.
- **M2**: Android receiver (Oboe) + Android mic sender, multi-stream (system + mic), macOS/Linux capture, packaging & installers.
- **M3**: WebRTC media for WAN/browser, multi-peer sessions, virtual audio devices (later), iOS receiver.

Full milestone + acceptance metrics: [ROADMAP.md](ROADMAP.md). Research that feeds this: [docs/PRIOR-ART.md](docs/PRIOR-ART.md).

## Security

AudioRelay-style design lessons are documented in [docs/PROTOCOL.md](docs/PROTOCOL.md) §8. This project will never ship a mode that sends plaintext audio over the network. Report vulnerabilities via [SECURITY.md](SECURITY.md).

## License

MIT © 2026 AudioSync contributors. Third-party prior art is referenced for ideas only; see [docs/PRIOR-ART.md](docs/PRIOR-ART.md) for licenses of projects we do **not** copy code from.

> Note: repository currently lives under `wyt1203` while the `XueyuanPang` account is being connected; it will move there once available.
