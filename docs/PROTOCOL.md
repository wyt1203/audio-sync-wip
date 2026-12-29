# AudioSync wire protocol — v1 (WIP draft)

> Status: draft implemented partially in `src/AudioSync.Core`. Version 1. Not wire-compatible with AudioRelay or any other product; independent clean-room design.

## 1. Model

- **Host**: offers audio capture; owns approval and fan-out.
- **Receiver**: plays audio; may also send mic audio back when granted `CanSendAudio`.
- **Session**: one authenticated host↔receiver pair with a random 32-byte secret (derived from TLS or pairing; see §5).
- **Pipeline**: logical audio source, e.g. `1 = system output`, `2 = microphone`, `3 = app audio` (extensible).
- **Stream**: one direction inside a pipeline, e.g. `1 = host→receiver`, `2 = receiver→host`.
- Sequence numbers and time timestamps are per stream.

## 2. Media datagram

```
 0                   1                   2                   3
 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1 2 3 4 5 6 7 8 9 0 1
+----------------+----------------+---------------+----------------+
|ver|typ| flags  |codec| frameMs |   payloadLen  |   sessionId    |
+----------------+----------------+---------------+----------------+
|   sessionId   |  pipelineId    |   streamId    |   sequence     |
+----------------+----------------+---------------+----------------+
|   sequence    |         48 kHz timestamp        |  payload ...   |
+----------------+----------------+---------------+----------------+
```

All multi-byte integers are **big-endian**. Fixed header = **20 bytes**.

| Offset | Size | Field | Notes |
|---|---|---|---|
| 0 | 1 | `version:2 | type:2 | flags:4` | version = 1 (top bits `01`). Types: 0 Audio, 1 Feedback, 2 Nack, 3 PingPong, 4 SessionControl. Flags: 0x1 DTX, 0x2 FEC, 0x4 Retransmit, 0x8 Discontinuity. |
| 1 | 1 | `codec:4 | frameMs:4` | codec 0 = Opus, 1 = PCM16. Frame index 0=20 ms, 1=10 ms, 2=5 ms, 3=2.5 ms. |
| 2 | 2 | `payloadLen` | 0..1200 bytes. |
| 4 | 4 | `sessionId` | random per connection, never reused. |
| 8 | 2 | `pipelineId` | 0 reserved, 1 system audio, 2 microphone, 3 app audio, >3 user-defined. |
| 10 | 2 | `streamId` | 1 host→receiver, 2 receiver→host, more later. |
| 12 | 4 | `sequence` | per stream, starts random, increments by 1 per frame. |
| 16 | 4 | `timestamp` | 48 kHz sample position of the first sample in the frame. |
| 20 | `payloadLen` | payload | Opus frame or PCM. |
| 20+len | 16 | `tag` | AES-GCM authentication tag (not counted in payloadLen). |

### 2.1 Protection (v1)

- Key derivation: `HKDF-SHA256(ikm = sessionSecret, salt = sessionId big-endian 4 B, info = "audiosync/v1 media <senderRole>-><receiverRole>")`, 32-byte key per direction. Roles are `host` and `receiver`.
- Cipher: **AES-256-GCM**, 16-byte tag. The 20-byte header is AAD. Nonce (12 B) = `sessionId(4) || 0x00000000(4) || sequence(4)` — unique per (key, sequence).
- **Retransmissions MUST resend the identical sealed datagram** (same bytes, same sequence); never re-encrypt the same sequence under the same key.
- Replay window: 64 packets. A datagram is accepted only if header parses, lengths are exact, GCM authentication passes, and the sequence is fresh within the window. The window is updated **after** successful authentication (invalid packets cannot poison it).
- Plaintext audio on the wire is forbidden in all modes. Future WAN transport (WebRTC) will use DTLS-SRTP; AES-GCM here is the LAN/self-hosted media path.

### 2.2 Framing

- Default 10 ms frames at 48 kHz stereo; 20 ms fallback for weak networks/CPU; 5 ms optional wired-only.
- Recommended Opus settings: 48 kHz, stereo, 64–128 kbps, in-band FEC on, DTX optional (flag `DTX`; keep-alive frames must still flow so peers do not declare `UDP_NOT_RECEIVING`).
- MTU: header 20 + payload up to 1200 + tag 16 + UDP/IPv4 28 = 1264 B max — fits a 1500 B Ethernet MTU without fragmentation.
- Silence: emit small Opus comfort/silence frames (3-byte frames exist) or empty DTX packets at the frame cadence; never go fully silent without signalling the stream state.

### 2.3 Feedback / NACK / keep-alive (planned, M1)

`Nack` and `Feedback` packet types share the same first 8 bytes (ver/type/flags, codec/frameMs, payloadLen, sessionId) and use the same AEAD key/nonce scheme (with a separate key `...feedback...` or distinct nonce space — finalised in protocol v1.1).

- `Nack` payload: `baseSeq:u32`, `bitmap:u64` where bit i means "baseSeq+1+i missing" (baseSeq itself always means missing when a NACK is sent). Only sequences still inside the playout deadline are requested; one retry by default; retry deadline = min(remaining buffer time, RTT + processing margin).
- `Feedback` payload: receiver report fields — received count, lost count, jitter estimate, highest sequence, buffer target, under-run count, desired bitrate hint. Sent every 100–200 ms.
- `PingPong`: 200–500 ms while no audio is flowing; 3–5 s without any packet marks the stream stalled; control-plane heartbeat 1–2 s with 3 misses closing the connection.

## 3. Jitter buffer (implemented core)

- `JitterBufferOptions(frameMs, minTargetFrames=2, maxTargetFrames=12, initialTargetFrames=3, adaptive=true)`.
- Start-up: play when `targetFrames` packets are buffered, or when the oldest buffered packet has waited `targetFrames × frameMs`.
- Playout deadline of sequence S = `oldestArrival + targetFrames×frameMs + (S − startSeq)×frameMs`.
- Missing frame at its deadline → emit a PLC marker (`IsPlc=true`, `Payload=null`); the decoder runs Opus PLC.
- Late packets (`seq < nextSeq`) are dropped; duplicates rejected; NACK hints from `GetMissingSequences()`.
- Adaptation (when enabled): EWMA (α = 1/16) of `|arrivalDelta − seqDelta×frameMs|`; desired frames = `ceil((2×jitter + frameMs)/frameMs)` clamped to [min,max]; rises up to +2 frames per packet, falls by one frame when desired stays below target−1.
- Manual override (premium parity) will pin the target or clamp the adaptive range per stream.

## 4. Control plane (planned, M1)

- Transport: TCP + **TLS 1.3**, protobuf messages via gRPC (`AudioSync.Control.v1`) — or a minimal length-prefixed protobuf channel if gRPC's runtime is undesirable on mobile. Media never traverses this channel.
- Device identity: self-signed ECDSA P-256 certificate generated on first run; `deviceId = lowercase hex SHA-256(SPKI DER)` (32 bytes). Certificate validity is real (e.g., 1 year) and rotatable — we do not copy AudioRelay's zero-validity certificate.
- `PairingService` (first connection): host shows QR + 6-digit code; QR = `audiosync://pair?host=<addr:port>&id=<deviceId>&t=<one-time token>&exp=<unix>`; token TTL 2–5 min; 5 wrong code attempts lock the session (`PairingSession` implemented).
- `ApprovalService`: receiver sends `RequestConnection { deviceId, name, platform, requestedFeatures }`; host creates a pending request shown in UI/CLI; user picks `Approve(features)` / `Deny`; **5-minute timeout** (`HostApprovalGate` implemented). Approval decisions are `Pending → Approved | Denied | Expired`. Approved devices can be remembered per deviceId and revoked.
- Media session setup: negotiated session secret (HKDF from TLS exporter or ephemeral X25519 exchanged under the TLS control channel), `sessionId`, selected codec/frame duration, list of pipelines/streams, jitter-buffer mode.
- Authorization: only `init.getServerConfig`, `init.getRemoteCapabilities`, `isAuthorized`, and pairing/approval RPCs are callable before approval; every media/session RPC requires `Approved` and the right feature bit. (Borrowed principle: minimal pre-authorization surface.)
- Discovery: mDNS/DNS-SD `_audiosync._tcp` with TXT `v=1`, `id=<deviceId>`, `name=<hostname>`, `caps=<bitmask>`; optional 5 s UDP broadcast on port 59210 when explicitly enabled; QR and manual `host:port` always work.

## 5. State machines

```
HostApprovalGate:  (none) --Request--> Pending --Approve--> Approved(Features)
                                         Pending --Deny----> Denied
                                         Pending --now>=expiresAt--> Expired

Receiver connection: Idle -> Found -> ControlConnected -> AwaitingHostApproval -> Approved -> Streaming -> Closed
```

## 6. Errors and limits

- Datagrams failing version/length/auth checks are dropped silently (counters only); never crash or reflect.
- Unknown codec/frame index → drop with counter. Unknown packet type → drop.
- Rate limits: per-IP control connection limit, pairing attempts limited (5), max datagram rate sanity checks at the OS/socket layer (planned).

## 7. Compatibility

- Version 1 only for now; future versions must negotiate via control plane; media header carries version bits for fast rejection.
- Sequence wrap-around (after 2^32 packets ≈ 497 days at 10 ms) is out of scope for v1 and documented.

## 8. What we deliberately do differently from AudioRelay 1.0.0 (clean-room lessons)

| AudioRelay 1.0.0 | AudioSync |
|---|---|
| Raw TLS on 29150 carrying RSocket with custom MIME/routing metadata and kotlinx ProtoBuf | TLS 1.3 + protobuf/gRPC control plane; UDP media with simple documented 20-byte header |
| Self-signed cert with `NotBefore == NotAfter`; server accepts any self-signed client certificate at TLS layer, relying on app approval | Normal certificate validity/rotation; pinned identities; approval required; TLS validation tightened |
| `init.isAuthorized` request-stream + custom RSocket routes (35 routes) | Clear RPC names and explicit authorization matrix in one protobuf service |
| Legacy 59100/59200 dual stack plus compatibility modes | New protocol only; clean cut (no legacy baggage) |
| No NACK/PLC details observed in reverse; UDP loss shows up as `UDP_NOT_RECEIVING_PACKET` toast | NACK + Opus PLC/FEC + adaptive jitter buffer in core from day one |

