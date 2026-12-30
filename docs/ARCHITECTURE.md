# Architecture

> Working draft for AudioSync (WIP). Implementation status: `AudioSync.Core` protocol pieces are in `src/AudioSync.Core`; the rest is the target design.

## 1. Goals & non-goals

**Goals**: sub-100 ms LAN latency (wired p95 ≤ 70 ms, Wi-Fi p95 ≤ 120 ms, excluding Bluetooth output), free unlimited receivers and sessions, per-peer permissions, end-to-end encryption, clean cross-platform core, open protocol, observable quality metrics.
**Non-goals for M0/M1**: virtual audio drivers, accounts/cloud, browser client, WAN relay, multi-party SFU, video, recording.

## 2. Components

| Component | Responsibility | Today | Next |
|---|---|---|---|
| `AudioCapture` | platform audio source (WASAPI loopback on Windows, ScreenCaptureKit on macOS 13+, PipeWire/PulseAudio monitor on Linux, AudioPlaybackCapture/Oboe on Android, AVAudioEngine/ReplayKit on iOS) | — | M0 Windows WASAPI loopback via NAudio/miniaudio; others M2 |
| `AudioRender` | platform playback (WASAPI shared, CoreAudio/AVAudioEngine, PipeWire, Android Oboe/AudioTrack) | — | M0 Windows playback; M1 Android receiver |
| `Encoder` / `Decoder` | Opus 48 kHz 10/20 ms + PLC/FEC | protocol knows `CodecId.Opus`; frames are simulated 3-byte blobs in the demo | M0 real Opus via Concentus (pure managed) first, optional libopus P/Invoke later |
| `MediaProtector` | datagram seal/open, HKDF keys, AES-256-GCM, replay window | **implemented + tested** | additional key rotation, feedback key separation |
| `JitterBuffer` | ordered playout, adaptive target, PLC markers, NACK hints | **implemented + tested** | manual pinning, NACK scheduler, stats snapshot |
| `MediaTransport` | UDP loopback today; WebRTC later; abstraction used by fan-out | UDP used in CLI demo | interface + implementation split (M1) |
| `FanOut` | encode once, seal/send per receiver with independent sequence/session state | **implemented** `MediaFanOut`: per-target secret/session/seq, isolated failures, thread-safe stats; Host `--to` multi-target verified 1→3 | dynamic join/leave from control sessions (M1 glue) |
| `ControlServer/Client` | TLS 1.3 control channel: pairing, approval, capabilities, session setup, stats, revoke | **implemented foundation**: `TlsControl` (mTLS + SPKI pin), `PairingQr`/`PairingOffer`, `ControlServer`/`ControlClient` with 4-byte length-prefixed JSON frames (RequestConnection, WatchApproval server-stream, CreateSession, local Approve/Deny); 6 unit tests pass locally, 7 TLS integration tests run in CI | finish mDNS discovery, revoke/persistence, rate limits; upgrade to gRPC/protobuf when tooling is available |
| `DeviceIdentityStore` | ECDSA P-256 cert/key generation, `deviceId = SHA-256(SPKI)`, approved-device storage | **implemented** `DeviceCredentials` (self-signed 365-day P-256, PEM export/load, SPKI deviceId) + `DevicePin`/`TlsPeerValidator`; approved-device persistence/revoke pending | persistence + rotation/revocation M1 |
| `Discovery` | mDNS/DNS-SD `_audiosync._tcp`, UDP broadcast beacon, QR, manual address | **implemented** `DiscoveryBeaconCodec`/`Broadcaster`/`Listener` (UDP 59210, TTL/dedupe), `MdnsDiscovery` (Makaretu: announce/browse + TXT/SRV; live multicast unverified), `PairingQr`, `TrustedDeviceStore` (JSON, atomic, corrupt quarantine) | wire into CLI/UI; live LAN mDNS test; link store to approvals |
| `CLI` | `audiosync demo`/`selftest`, later `serve`/`listen`/`devices`/`pair` | **demo works** | M1 serve/listen with real audio |
| Desktop UI | tray, pending approval, devices, source/output selection, stats | — | M1 |
| Android app | Kotlin receiver: UDP + protocol v1 + AES-GCM + jitter + MediaCodec Opus + AudioTrack | **prototype** in `android/` (single Activity, XML UI, builds debug APK in CI; not device-tested) | foreground service/NSD/control channel, mic sender, Oboe/MediaCodec hardening (M2) |

## 3. Threading & latency rules

- Audio capture/playback callbacks run on real-time-ish threads: no locks shared with UI, no allocations in steady state, pre-allocated ring buffers (target design).
- One capture thread → jitter-free 10 ms frame assembler → encoder → per-receiver sealing/sending (sendto on loopback/LAN is cheap; M1 can use one sender thread per receiver or a shared socket with per-receiver state).
- Network receive → parse/auth → jitter buffer (per stream) → decoder → playback ring. Receive parsing may happen on socket threads; playout scheduling pulls at frame cadence.
- Control plane tasks are async and never block media.

## 4. Fan-out (free multi-device)

Capture and encode once per pipeline; for each approved receiver the host keeps a session (sessionId, secret, per-stream sequence/timestamp/encryption state). A frame is sealed separately per receiver (independent keys/nonces) and sent to each receiver's negotiated UDP endpoint. Receivers can subscribe to different pipelines and choose buffer settings independently. There is no device-count limit in code or license.

## 5. Security model (summary; full spec in PROTOCOL.md)

- Device identity = ECDSA P-256 certificate; `deviceId` = SHA-256(SPKI). Clients pin the host's SPKI; mismatches are fatal.
- Control plane TLS 1.3; pre-approval RPC surface is minimal; every stream/session RPC checks approval + feature bits (`CanReceiveAudio`/`CanSendAudio`).
- Media: AES-256-GCM per direction, header as AAD, 64-packet replay window; keys rotate per session; retransmits resend identical ciphertext.
- Pairing: one-time token + 6-digit code, TTL 2–5 min, 5-attempt lockout; QR carries host address, deviceId, token, expiry.
- No plaintext audio mode; no telemetry upload by default; no accounts required.

## 6. Testing strategy

- Unit tests (xUnit) for protocol, crypto, replay, jitter/PLC, approval, pairing — 31 today, more later.
- Deterministic synthetic-clock loopback demo in CLI (real UDP + AES-GCM) so CI is stable on slow runners.
- Next: packet-loss/jitter simulations with seeded RNG in tests; integration test spawning host+receiver processes on loopback; Windows real-audio smoke test in CI (best-effort); soak test (24 h) on a self-hosted runner later.
- Latency acceptance measured with timestamped test tones/loopback capture, reported separately for wired LAN, Wi-Fi, and Bluetooth output.

## 7. Platform matrix (MVP → later)

| Platform | System audio capture | App/mic capture | Playback | Library |
|---|---|---|---|---|
| Windows 10+ | WASAPI loopback (shared) | WASAPI capture | WASAPI | NAudio (C#) or miniaudio |
| macOS 13+ | ScreenCaptureKit audio (TCC permission) | AVAudioEngine | CoreAudio/AVAudioEngine | later (M2) |
| Linux | PipeWire/PulseAudio monitor | PipeWire source | PipeWire/PulseAudio sink | later (M2) |
| Android | MediaProjection + AudioPlaybackCapture (API 29+, per-session consent, target may opt out) | AudioRecord/Oboe | Oboe/AudioTrack | M2 |
| iOS | only ReplayKit Broadcast Upload Extension (user-initiated) | AVAudioEngine | AVAudioEngine | later; receiver first |

