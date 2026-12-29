# Premium parity — everything paid elsewhere, better and free here

AudioSync has no paywall. This page tracks the features other tools charge for (or cripple on free tiers) and how we make them **better**, not just free.

## What AudioRelay charges for (observed 2026-12-29/30)

Sources: public product description (free-codecs "What Premium Adds": multi-device connections, Custom buffer setting) and AudioRelay 1.0.0-beta02 static artifacts in our own research: proto field `is_mobile_premium`, enum values `UnlimitedSession`, `MobileUnlimitedDuration`, scheduled-stop reasons `MobileSenderTimeLimit` and `MultiSessionLimit`, and UI route `/premium-screen`. Exact prices/tiers may change; we only care about the *shape* of the restrictions.

| Restriction in proprietary apps | AudioSync status | How ours is better |
|---|---|---|
| **Connect only one device at a time** unless you pay | **Free, unlimited receivers per host (planned M1)** | One capture pipeline fans out to N approved receivers; each receiver can choose its own streams and buffer. No per-device fee, no artificial cap beyond hardware/network. |
| **Custom buffer is premium** | **Free: adaptive by default + manual override (core ready: `JitterBufferOptions`)** | Automatic target from measured jitter (20–120 ms) with per-stream manual lock; live telemetry (jitter, loss, NACK recovery, PLC, under-run). Premium tools give you a slider; we give you a slider *and* a brain. |
| **Session time limit / mobile sender time limit** (`MobileSenderTimeLimit`, `MobileUnlimitedDuration`, `UnlimitedSession`) | **None. Ever.** | No time bombs, no mid-stream disconnects. Sessions run until you stop them. |
| **Simultaneous session limit** (`MultiSessionLimit`) | **None (planned M1)** | Multiple pipelines (system audio, mic, app audio) and multiple receivers can run concurrently; each has independent permissions. |
| Closed protocol, one vendor's clients | **Open protocol + MIT reference code** | Media header, crypto and state machines are documented in [PROTOCOL.md](PROTOCOL.md); third parties can write compatible clients/servers. |
| Ad-supported mobile app, optional account | **No ads, no tracking, no account required** | LAN-first; optional cloud/relay only as an explicit opt-in self-hosted component (M3). |
| Opaque status: connected or not | **Diagnostics first-class** | CLI/desktop telemetry: RTT, jitter, NACK recovery, PLC frames, under-run, target buffer, bitrate. Exportable JSON (planned M1). |
| Paid desktop tiers in some competitors | **All desktop features + headless CLI/server free** | Automation-friendly: run as a service, script pairing/sessions with a local CLI (planned M1). |

## Premium-grade capabilities we add beyond the paywall list

- **Per-peer direction permissions**: host grants `CanReceiveAudio` (this device can listen to me) and `CanSendAudio` (this device can send to me) separately, revocable. Model implemented in `HostApprovalGate`.
- **End-to-end encryption with pinned identities**: device certificate SPKI hash as ID; host approval; AES-256-GCM media; anti-replay. (AudioRelay 1.0.0 has mTLS + SPKI pinning but a zero-validity certificate and accepts any self-signed client cert at TLS level — see [PROTOCOL.md](PROTOCOL.md) §8 for what we change.)
- **Named pipelines / multi-stream**: `pipelineId + streamId` in every packet; system audio and microphone never fight over one sequence space.
- **QR + 6-digit code + manual address**: first-class fallback when mDNS is blocked by AP isolation; 5-attempt lockout and short TTL implemented in `PairingSession`.
- **WebRTC transport planned** for WAN/browser: ICE/STUN/TURN, DTLS-SRTP, NetEq, GCC (M3) — proprietary LAN tools usually stop at the LAN.
- **Open roadmaps and benchmarks**: every latency number includes what is measured (capture→playback vs. network only; Bluetooth excluded/included).

## Honest status

This is a WIP. "Free" means we will not add paywalls/accounts/time limits to these features; it does not mean every row above is implemented today. Implemented now: protocol, crypto, replay protection, adaptive jitter buffer (+options), approval gate, pairing session, device identity. Everything marked planned has an owning milestone in [ROADMAP.md](../ROADMAP.md).

