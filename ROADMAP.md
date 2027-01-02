# Roadmap

Status legend: [x] done, [ ] planned. Dates are targets for a small team, not promises.

## M0 — Real audio PoC (target: ~2 weeks from 2026-12-30)
- [x] Media header codec, AES-256-GCM protection, replay window, HKDF keys (0.1.0-wip)
- [x] Adaptive jitter buffer + PLC markers + NACK hints (0.1.0-wip)
- [x] Approval gate (5 min, feature bits), pairing session (TTL, lockout), deviceId helper (0.1.0-wip)
- [x] CLI deterministic UDP self-test + xUnit tests + CI on 3 OSes (0.1.0-wip)
- [x] Host audio selftest + 8 host tests (Opus, WAV, UDP loopback) in CI
- [x] Real Opus encode/decode (Concentus 2.2.3) with PLC on receive path — 0.1.0-wip
- [x] Windows: WASAPI loopback capture implemented (+ WAV source for deterministic tests; microphone path next) — hardware not yet verified in headless CI
- [x] Windows: NAudio playback implemented (`--device`; WAV output for CI) — hardware not yet verified
- [x] Two-process PC→PC demo over UDP: `audiosync-host host --wav ... --to ...` / `listener --out-wav ...` — tested locally (100/100 authenticated, Opus PLC tail bounded to 10 frames)
- [ ] Verify real loopback/mic/device playback on hardware with speakers/microphone
- [ ] Acceptance: 30 min continuous listening, no audible glitches; measured wired LAN p50 ≤ 50 ms (software path, excluding Bluetooth)

## M1 — Usable MVP (target: 2–3 weeks after M0)
- [x] TLS 1.3 control-plane foundation: device certs (ECDSA P-256) + SPKI pin/allowlist + QR/6-digit pairing + framed JSON RPC (RequestConnection / WatchApproval / CreateSession) + HostApprovalGate integration — 0.1.0-wip; TLS integration tests run in CI
- [ ] Upgrade control framing to gRPC/protobuf (or keep framed JSON with specs) and add capabilities/stats/revoke RPCs
- [x] ECDSA P-256 device cert generation/storage + SPKI pin verification + QR pairing payload (`PairingQr`, `PairingOffer`) — 0.1.0-wip (see `AudioSync.Control`)
- [x] Discovery: UDP broadcast beacon/listener (`Discovery*`, port 59210) + mDNS `_audiosync._tcp` announce/browse (`MdnsDiscovery`, Makaretu 0.27.0) + QR (`PairingQr`/`PairingOffer`); live LAN mDNS not yet verified, manual-address UI wiring pending
- [x] **Unlimited receiver fan-out** (one host → N receivers, each with own session keys and sequence spaces) — `MediaFanOut` + host `--to` multi-target, verified 1 host → 3 listeners (0.3.0-wip); dynamic join/leave via control sessions pending
- [ ] Per-stream jitter buffer manual override + adaptive mode; stats UI/CLI (RTT, jitter, NACK recovery, PLC, under-run, bitrate)
- [ ] NACK sender + retransmit cache + Opus FEC/DTX policies + keep-alive frames
- [ ] Reconnect/resume; wire `TrustedDeviceStore` (implemented) into approval/revoke decisions; preference storage
- [ ] Windows tray desktop UI: pending approval dialog, device list, source selection, latency preset, diagnostics
- [x] Android receiver prototype (Kotlin, XML UI, UDP+AES-GCM+jitter+MediaCodec Opus+AudioTrack, partial WakeLock, CI debug APK) — 0.3.0-wip; foreground service/notification/NSD/control channel/Oboe hardening pending
- [ ] Packaging: Windows installer + firewall rule; Android APK; GitHub Releases workflow
- [ ] Acceptance: 1% random loss no perceived glitches; 3% burst (5 packets) PLC OK; NACK recovery >90%; 24 h under-run <0.1%; wrong-pin/unauthorized/replay/revoke tests pass; CPU within budget

## M2 — Cross-platform & two-way (target: 3–4 weeks after M1)
- [ ] Android mic sender / two-way audio; pipeline demux (system + mic) on both ends
- [ ] macOS (ScreenCaptureKit + AVAudioEngine) and Linux (PipeWire) host support
- [ ] Multi-network interface handling, default-device switch, sleep/wake, reconnect
- [ ] Custom buffer per stream/peer exposed in UI + CLI; latency presets (Low latency / Balanced / Reliable)
- [ ] Optional recording (host writes Opus/WAV chunks) — free

## M3 — WAN, browser, scale (later)
- [ ] WebRTC transport (libwebrtc or Pion): ICE/STUN/TURN, DTLS-SRTP, NetEq, NACK/FEC, GCC; select by path
- [ ] Browser receiver; multi-peer sessions/SFU evaluation (LiveKit/mediasoup)
- [ ] iOS receiver; iOS system-audio host via ReplayKit broadcast extension (honest limitations)
- [ ] Optional self-hosted relay/coordination service (Docker), zero accounts by default
- [ ] Virtual audio devices: Windows (MSVAD-derived, signed), macOS AudioServerPlugin, Linux PipeWire null-sink/filter

## Non-goals (for now)
Paywalls, ads, time-limited sessions, device-count limits, closed cloud dependency. If you see one of these in AudioSync, file a bug.


## Rust native core (0.7.0-wip, extreme-performance path)

- [x] `audiosync-proto`, `audiosync-crypto`, `audiosync-jitter`, `audiosync-media`, `audiosync-cli` crates; 38 tests; zero-allocation assertions; `rust.yml` CI runs fmt/clippy/tests/demo/bench on Ubuntu + Windows
- [x] Hard performance gates + measurement scripts documented in `docs/PERFORMANCE.md` and `scripts/`
- [x] Rust audio path: libopus encode/decode (audiopus), strict WAV, WASAPI loopback/playback (cfg(windows)), CLI `host`/`listen`/`audio-selftest`, real UDP Opus end-to-end (0.5.0-wip); real-hardware loopback/playback still to verify
- [x] Rust control plane: ECDSA P-256 identity, rustls 1.3 mutual TLS + SPKI pin/allowlist, QR pairing, approval gate, trusted store, minimal TLS control session (0.5.0-wip); pairing-token enforcement, pending-approval query, session UDP target, `PeerPolicy::accept_any()` and mDNS discovery module (0.6.0-wip)
- [x] Control-plane ↔ audio CLI glue: `host serve` / `listener connect`, `event: <JSON>` output, identity persistence, 13 subprocess E2E tests (0.7.0-wip); mDNS auto-discovery (`discover`, `--mdns`) and trusted-device auto-reconnect (`trusted.json`) wired in CLI + GUI; LAN mode (`--lan`)
- [x] Native desktop GUI (`audiosync-gui`, egui): Host/Connect pages, pairing QR, Approve/Deny, stats/logs, mDNS Discover hosts, LAN mode; spawns `audiosync-rs`; release zips CLI+GUI (0.6.0-wip/0.7.0-wip)
- [ ] Desktop GUI fast-first-frame + startup milestones instrumentation/measurement (GUI exists in 0.6.0-wip)
- [x] Android foreground service + notification controls + NsdManager `_audiosync._tcp` discovery (0.5.0-wip)
- [x] Android control-plane client (pairing URI, TLS 1.3 + SPKI pin, approval/session, session-secret audio) + 19 JVM tests (0.7.0-wip); not yet device-verified
- [ ] Android JNI/FFI to Rust core + Baseline Profiles; hardware measurements (first frame, end-to-end latency, RSS/CPU)
