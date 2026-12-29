# Changelog

## [0.1.0-wip] — 2026-12-30

Initial public foundation.

- AudioSync.Core: 20-byte media header, replay window, HKDF-SHA256 + AES-256-GCM media protection with header AAD, anti-replay, adaptive jitter buffer with PLC markers and NACK hints, host approval gate (5-min timeout, feature bits), pairing sessions (TTL, 5-attempt lockout), deviceId = SHA-256(SPKI).
- AudioSync.Cli: `audiosync demo` — real UDP loopback + AES-256-GCM with deterministic playout clock; prints delivery/PLC/jitter stats.
- Tests: 31 xUnit cases (protocol, crypto, anti-replay, jitter/PLC, approval, pairing, identity).
- CI: GitHub Actions for ubuntu/windows/macos; release workflow for self-contained binaries on tags; CodeQL; Dependabot.
- Docs: README, architecture, wire protocol draft, roadmap, premium parity, prior art, security, contributing.
