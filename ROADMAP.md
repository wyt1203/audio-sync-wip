# Roadmap

Status legend: [x] done, [ ] planned. Dates are targets for a small team, not promises.

## M0 — Real audio PoC (target: ~2 weeks from 2026-12-30)
- [x] Media header codec, AES-256-GCM protection, replay window, HKDF keys (0.1.0-wip)
- [x] Adaptive jitter buffer + PLC markers + NACK hints (0.1.0-wip)
- [x] Approval gate (5 min, feature bits), pairing session (TTL, lockout), deviceId helper (0.1.0-wip)
- [x] CLI deterministic UDP self-test + xUnit tests + CI on 3 OSes (0.1.0-wip)
- [ ] Real Opus encode/decode (Concentus first; libopus P/Invoke optional) with PLC on receive path
- [ ] Windows: WASAPI loopback capture (system audio) + selectable mic capture
- [ ] Windows: WASAPI playback
- [ ] Two-process PC→PC demo over UDP: `audiosync serve` / `audiosync listen` with real audio and printed stats
- [ ] Acceptance: 30 min continuous listening, no audible glitches; measured wired LAN p50 ≤ 50 ms (software path, excluding Bluetooth)

## M1 — Usable MVP (target: 2–3 weeks after M0)
- [ ] TLS 1.3 control plane with protobuf/gRPC: pairing, approval, capabilities, session create/start/stop, stats
- [ ] ECDSA P-256 device cert generation/storage; schedule curl SPKI; QR pairing payload; 6-digit code flow
- [ ] mDNS/DNS-SD `_audiosync._tcp`, optional UDP broadcast, manual address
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

