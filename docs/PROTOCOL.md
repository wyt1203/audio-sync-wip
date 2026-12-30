# AudioSync wire protocol — v1 (WIP draft)

> Status: draft; media core and an MVP control-plane slice are implemented (src/AudioSync.Core, src/AudioSync.Control). The control plane currently uses TLS + 4-byte length-prefixed JSON frames; gRPC/protobuf remains planned (see §4). Version 1. Not wire-compatible with AudioRelay or any other product; independent clean-room design.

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

## 4. Control plane (MVP slice implemented in src/AudioSync.Control; gRPC planned)

### 4.1 Implemented now

- **Transport:** TCP + SslStream mutual TLS; server requires a client certificate. TLS 1.3 is preferred and used on platforms that support it (non-Windows or Windows build >= 20348); on older Windows (dev host is Windows 10 19045) the default policy falls back to TLS 1.2. SslProtocols.Tls13 can be passed explicitly to force TLS 1.3 where supported. Control traffic only; media never traverses this channel.
- **Certificate validation:** manual RemoteCertificateValidationCallback (TlsPeerValidator): self-signed only, validity window checked, ECDSA P-256 required, self-signed chain verified with the leaf as sole custom trust root, SPKI SHA-256 must match pin and/or allow-list; no system/PKIX trust. ForPairing() accepts any valid self-signed ECDSA P-256 at the TLS layer only for explicit pairing mode; application approval is still required.
- **Known host caveat:** on this Windows 10 sandbox SslStream fails at AcquireCredentialsHandle (0x8009030D) for any private-key certificate tried (ECDSA and RSA, PEM/PFX persisted), so real TLS handshakes could not be validated here. SPKI/certificate/QR/framing unit tests pass. TLS handshake-success, wrong-pin-over-TLS, no-client-cert-rejection and TLS-based approval tests exist but are marked Skip on this host; they must be validated on a host with working Schannel credentials (Windows 11 / Server 2022+ or Linux/CI).
- **Framing (gRPC NOT yet wired):** gRPC/Google.Protobuf/Grpc.Tools packages were unavailable in the offline cache and out of budget, so the implemented channel is a 4-byte big-endian length prefix + UTF-8 JSON body (max 1 MiB; camelCase; nulls omitted). Message type values: 1 RequestConnection, 2 RequestConnectionResult, 3 Approve, 4 Deny, 5 WatchApproval (server stream), 6 ApprovalEvent, 7 CreateSession, 8 CreateSessionResult, 9 Error. Fields: requestId, approvalId, deviceId, displayName, platform, requestedFeatures, features, status, expiresAtUnix, pairingToken, sessionId, sessionSecret, codec, frameMs, pipelines, error, message. Classes: AudioSync.Control.ControlMessage and ControlFraming. A gRPC service (AudioSync.Control.v1) and Protos/control.proto remain future work; this JSON frame schema is the source of truth for the MVP.
- **Approval flow:** RequestConnection is bound to the TLS-authenticated peer deviceId (mismatching supplied deviceId rejected); host creates a Core HostApprovalGate request and returns pending approvalId; WatchApproval server-streams ApprovalEvent Pending -> Approved/Denied/Expired by polling the gate (5-minute default timeout); host UI calls ControlServer.Approve/Deny/PollApproval (gate access serialized internally). CreateSession requires Approved and CanReceiveAudio and returns a random non-zero sessionId, 32-byte secret, Opus, frameMs 5/10/20, pipeline list. Approve/Deny wire messages are accepted only when ControlServerOptions.AllowRemoteApproval=true (default is local host approval). Optional RequirePairingToken with PairingOffer.
- **Pairing QR:** audiosync://pair?host=<addr:port>&id=<deviceId>&t=<one-time token>&exp=<unix> encode/parse (hostname/IPv4/IPv6). PairingOffer wraps Core PairingSession (TTL default 3 minutes; Core max 1 hour) and serializes token/6-digit-code redemption so either path is used exactly once; use PairingOffer rather than PairingSession.TryRedeem directly when both paths are exposed.
- **Reused Core:** deviceId = lowercase hex SHA-256(SPKI DER) via DeviceIdentity.ComputeDeviceId; HostApprovalGate; PairingSession. Tests: tests/AudioSync.Control.Tests (xUnit) and tests/AudioSync.Control.Tests/runner reflection runner. Local result on this host: passed=12 failed=0 skipped=7; all skipped tests are TLS-dependent integration tests due to the AcquireCredentialsHandle limitation above; passing tests cover certificate generation/PEM, SPKI pin validation, QR, one-time token/code, control framing round-trip, UDP discovery codec/broadcast/listen/update/TTL, mDNS profile TXT/SRV, and trusted-device persistence/revocation/corruption tolerance.
- **Solution note:** the new projects are not added to AudioSync.sln (out of this task's write scope); build/test them directly via their csproj paths.

### 4.2 Planned / not yet implemented

- gRPC/protobuf service (AudioSync.Control.v1): RequestConnection, Approve, Deny, WatchApproval (server streaming), CreateSession; Protos/control.proto and field mapping from the JSON frame schema.
- TrustedDeviceStore persistence/revocation is implemented (see §4.3); wiring it into approval/CreateSession (approved devices skip approval, revoked devices rejected), certificate rotation workflow, and pairing/approval UI remain planned.
- Media session secret negotiation beyond the MVP random 32-byte secret; complete codec/jitter-buffer negotiation.
- Full protobuf authorization matrix; currently the control handshake/RequestConnection/WatchApproval are pre-approval and CreateSession checks Approved + CanReceiveAudio.
- Discovery follow-ups: validate mDNS announce/browse on a real multicast LAN, integrate discovery results with the control UI/pairing, manual host:port entry, IPv6 discovery; UDP beacon listener and mDNS profile/wrapper are implemented (see §4.3).
- Per-IP connection/rate limits; Core PairingSession already limits 5 wrong code attempts (lockout); IP-level limits planned.
- Device identity design implemented: self-signed ECDSA P-256, real validity (default 1 year, rotatable), SPKI-SHA256 deviceId, PEM export/load; no zero-validity certificate copied from AudioRelay.

### 4.3 Discovery and trusted devices (implemented M1 slice)

- **UDP discovery beacon:** DiscoveryBeaconCodec encodes/decodes compact UTF-8 JSON v=1 with fields v, id (64-hex deviceId), name, port (controlPort), caps (bitmask: Host=1, Receiver=2, PairingRequired=4, Tls=8), ts (Unix seconds). Datagram max 1024 bytes; invalid version/id/name/port/caps/timestamp or malformed JSON is rejected. Codec tests pass.
- **Broadcaster:** DiscoveryBroadcaster sends to broadcast:59210 by default every 5 s (configurable port, interval, and target endpoints; timestamp refreshed each send). Tests inject 127.0.0.1 and verify receive/update/TTL expiry. BroadcastOnceAsync is public for manual announce/tests.
- **Listener:** DiscoveryListener binds UDP 59210 by default (port/bind address configurable, port 0 for tests), accepts only valid beacons, deduplicates by deviceId, updates Name/ControlPort/Capabilities/Address/LastSeen, expires entries after TTL (default 15 s; configurable), raises DeviceSeen/DeviceExpired, and exposes GetDevices/TryGet. Invalid datagrams are ignored. Local loopback test passes.
- **mDNS/DNS-SD:** Makaretu.Dns.Multicast 0.27.0 was available on NuGet and is referenced by AudioSync.Control. MdnsDiscovery.CreateProfile builds the _audiosync._tcp profile with TXT v=1, id=<deviceId>, name=<displayName>, caps=<bitmask> and SRV port=controlPort; Announce() advertises and announces; StartBrowsing() queries _audiosync._tcp; ServiceInstanceDiscovered answers are parsed for SRV/TXT/A and exposed as DiscoveredDevice with TTL. The profile TXT/SRV unit test passes. Live multicast announce/browse has not been validated in this sandbox and should be tested on a real LAN; no live mDNS integration test is included.
- **TrustedDeviceStore:** JSON file persistence of TrustedDevice {deviceId, name, features, approvedAt, lastSeen} with version=1. API: Add (upsert), Update (name/features/lastSeen), Revoke, IsApproved, Find, List. Writes are atomic (temp file in same directory + File.Move overwrite); reads tolerate a missing file, and corrupt JSON/IO errors are quarantined to <file>.corrupt-<timestamp> with LastLoadError set and an empty store, never throwing. No session secrets are stored (verified by test). Unit tests cover save/reload/update/revoke, corrupt-file recovery, and invalid input rejection.
- **Not yet integrated:** TrustedDeviceStore is not yet wired into ControlServer approval/CreateSession (optional M1 follow-up: already-approved devices skip approval; revoked devices are rejected). Discovery is not yet consumed by UI/pairing.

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
| Raw TLS on 29150 carrying RSocket with custom MIME/routing metadata and kotlinx ProtoBuf | TLS 1.3-preferred (TLS 1.2 fallback on older Windows) + protobuf/gRPC control plane (planned); MVP currently uses 4-byte length-prefixed JSON frames; UDP media with simple documented 20-byte header |
| Self-signed cert with `NotBefore == NotAfter`; server accepts any self-signed client certificate at TLS layer, relying on app approval | Normal certificate validity/rotation; pinned identities; approval required; TLS validation tightened |
| `init.isAuthorized` request-stream + custom RSocket routes (35 routes) | Clear RPC names and explicit authorization matrix in one protobuf service |
| Legacy 59100/59200 dual stack plus compatibility modes | New protocol only; clean cut (no legacy baggage) |
| No NACK/PLC details observed in reverse; UDP loss shows up as `UDP_NOT_RECEIVING_PACKET` toast | NACK + Opus PLC/FEC + adaptive jitter buffer in core from day one |