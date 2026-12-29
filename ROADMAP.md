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
- [ ] mDNS/DNS-SD `_audiosync._tcp`, optional UDP broadcast, manual address (QR + 6-digit code are implemented in `PairingQr`/`PairingOffer`; discovery pending)
- [ ] **Unlimited receiver fan-out** (one host → N receivers, each with own session keys and sequence spaces)
- [ ] Per-stream jitter buffer manual override + adaptive mode; stats UI/CLI (RTT, jitter, NACK recovery, PLC, under-run, bitrate)
- [ ] NACK sender + retransmit cache + Opus FEC/DTX policies + keep-alive frames
- [ ] Reconnect/resume; revoke approved devices; preference storage
- [ ] Windows tray desktop UI: pending approval dialog, device list, source selection, latency preset, diagnostics
- [ ] Android receiver app (Kotlin + Oboe; foreground service; WakeLock/WifiLock; NsdManager)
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

