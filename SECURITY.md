# Security policy

## Status

AudioSync is 0.1.0-wip. The crypto core is tested, but the product is not audited. Do not use it for life-safety or confidentiality-critical links yet.

## Reporting a vulnerability

Please use GitHub private vulnerability reporting on this repository (Security tab → Report a vulnerability). Do not open a public issue for exploitable bugs. We'll acknowledge within a few days and credit reporters unless asked otherwise.

## Design guarantees we intend to keep

- **No plaintext audio mode** on any network transport. LAN media uses AES-256-GCM; WAN media will use WebRTC DTLS-SRTP.
- Media datagrams authenticate the full 20-byte header as AAD; replay window = 64; invalid packets never update state.
- Per-session, per-direction keys via HKDF-SHA256; retransmits resend identical ciphertext (no nonce reuse).
- Device identity = SHA-256(SPKI DER) of a self-signed ECDSA P-256 certificate. Clients pin the host's SPKI; host approval is required for every new device; CanReceiveAudio and CanSendAudio are granted separately and are revocable.
- Pairing: one-time token + 6-digit code, short TTL (2–5 min), 5-attempt lockout, constant-time comparison.
- No accounts, ads, analytics or audio upload by default. No device-count or session-duration limits that would push users toward weaker workarounds.

## Known limitations / threat model notes

- Physical/LAN attacker with the host's session secret is inside the trust boundary; session secrets must be exchanged over TLS 1.3 and never logged.
- Device compromise (stolen key) is out of scope until we implement revocation lists and key rotation.
- Denial of service (packet floods) is mitigated only at OS/socket level for now.
- Certificate validity: we use normal validity windows and rotation (differs from AudioRelay's zero-validity certificates).
- Control plane (TLS + gRPC/protobuf) is planned for M1; until then the CLI demo uses an in-process random secret over loopback only.
