# Changelog

## [0.2.0-wip] — 2026-12-30

First public pre-release tag (`v0.2.0-wip`, GitHub prerelease on `main`).

- Published six self-contained single-file binaries: `audiosync-linux-x64`, `audiosync-linux-arm64`, `audiosync-osx-x64`, `audiosync-osx-arm64`, `audiosync-win-x64.exe`, `audiosync-win-arm64.exe`.
- Feature set as described under 0.1.0-wip (Core + Host + Control). Local runner checks: Core 31/31, Host 8/8, Control 6/6 pass; 7 Control TLS integration tests are skipped on this Windows 10 sandbox (Schannel 0x8009030D) and are intended to run in CI.

## [0.1.0-wip] — 2026-12-30

Initial public foundation.

- AudioSync.Core: 20-byte media header, replay window, HKDF-SHA256 + AES-256-GCM media protection with header AAD, anti-replay, adaptive jitter buffer with PLC markers and NACK hints, host approval gate (5-min timeout, feature bits), pairing sessions (TTL, 5-attempt lockout), deviceId = SHA-256(SPKI).
- AudioSync.Cli: `audiosync demo` — real UDP loopback + AES-256-GCM with deterministic playout clock; prints delivery/PLC/jitter stats.
- Tests: 31 xUnit cases (protocol, crypto, anti-replay, jitter/PLC, approval, pairing, identity).
- CI: GitHub Actions for ubuntu/windows/macos; release workflow for self-contained binaries on tags; CodeQL; Dependabot.
- AudioSync.Host (M0, WIP): real Opus via Concentus 2.2.3; `host` (WASAPI loopback or 48k/16-bit/stereo WAV → 48 kHz stereo → Opus 10 ms → AES-256-GCM → UDP) and `listener` (UDP → auth/jitter → Opus decode/PLC → NAudio playback or WAV). 8 host tests + selftest pass locally; hardware loopback/playback not yet verified headless.
- AudioSync.Control (M1 foundation): `DeviceCredentials` (self-signed ECDSA P-256, 365 days, PEM), `DevicePin`/`TlsPeerValidator` (SPKI pin/allowlist + validity/ECDSA checks), `TlsControl` (mTLS, server requires client cert, mutual pinning, TLS 1.3 preferred), `PairingQr`/`PairingOffer` (audiosync://pair QR, one-time token, 6-digit code, TTL), `ControlClient`/`ControlServer` (4-byte length-prefixed JSON frames over TLS: RequestConnection, WatchApproval server stream, CreateSession; local Approve/Deny wired to HostApprovalGate). 6 unit tests pass locally; 7 TLS integration tests force-run in CI.
- Docs: README, architecture, wire protocol draft, roadmap, premium parity, prior art, security, contributing.
