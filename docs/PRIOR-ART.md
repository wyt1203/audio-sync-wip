# Prior art — what we learn from, and what we never copy

AudioSync is a clean-room design. We read the documentation/source of the projects below for architectural ideas, but we do not copy code from copyleft projects. Licenses were verified from each repository's LICENSE/COPYING on 2026-12-30; re-check at the commit you use.

| Project | What it is | What we learn / borrow as an idea | License | Can we copy code? |
|---|---|---|---|---|
| [Scream](https://github.com/duncanthrax/scream) | Windows virtual network sound card (MSVAD-derived) → UDP multicast PCM | driver shape for later virtual devices; 5-byte header + PCM framing; Wireshark dissector practice | MS-PL | Yes with attribution (patent termination clause; driver signing required) |
| [SonoBus](https://github.com/sonosaurus/sonobus) | P2P low-latency audio collaboration (JUCE, Opus/PCM, rendezvous server) | P2P + rendezvous split; per-peer latency/quality targets; network-stats UI; cautionary: its site states audio traffic is not encrypted | GPL-3.0 | No — ideas only (clean-room) |
| [Jamulus](https://github.com/jamulussoftware/jamulus) | Client-server real-time jam mixing (Qt, Opus) | star-topology mixing server; low-latency/bandwidth trade-offs | AGPL-3.0-or-later (COPYING) | No — network copyleft; ideas only |
| [Snapcast](https://github.com/snapcast/snapcast) | Synchronized multiroom player (TCP, timestamped chunks, clock sync) | server-time synchronization; timestamped chunk playout; pluggable sources | GPL-3.0 | No — ideas only |
| [AudioGridder](https://github.com/apohl79/audiogridder) | Remote audio plugins/DSP over network | control/audio separation; latency compensation | MIT | Yes with attribution |
| SoundWire ([georgielabs.net](https://georgielabs.net/)) | Closed-source PC→Android/PC audio mirror | minimal UX; buffer presets; mobile battery tactics | proprietary | No |
| VB-CABLE / [Voicemeeter](https://vb-audio.com/Cable/) | Closed virtual audio devices | product/UX reference for virtual devices | proprietary (donationware) | No |
| [miniaudio](https://miniaud.io/) | Single-file C audio I/O library | cross-platform capture/playback/loopback abstraction (also used by AudioRelay 1.0.0) | Public Domain or MIT-0 | Yes |
| [libopus](https://opus-codec.org/) | Low-latency codec (DTX, FEC, PLC) | the codec we standardize on; royalty-free | BSD-3-Clause style | Yes |
| [Oboe](https://github.com/google/oboe) | Android low-latency C++ audio | Android playback/capture | Apache-2.0 | Yes |
| [WebRTC / libwebrtc](https://webrtc.googlesource.com/src/) | Full real-time stack: RTP/RTCP, DTLS-SRTP, ICE/STUN/TURN, NetEq, GCC | WAN transport and the [NetEq adaptive jitter buffer + PLC](https://webrtc.googlesource.com/src/+/refs/heads/main/modules/audio_coding/neteq/g3doc/index.md) design | BSD-3-Clause | Yes with notice |
| [Pion](https://github.com/pion/webrtc) | Pure-Go WebRTC | WAN/server WebRTC path | MIT | Yes |
| [LiveKit](https://github.com/livekit/livekit) | WebRTC SFU + SDKs | future multi-party rooms | Apache-2.0 | Yes |
| [mediasoup](https://github.com/versatica/mediasoup) | SFU toolkit | future multi-party | ISC | Yes |
| [PipeWire](https://pipewire.org/) | Linux audio/video graph | Linux monitor capture; RTP/ROC modules | MIT (ALSA plugin has LGPL exception) | Yes (mind exception) |
| PulseAudio | Linux sound server | monitor sources; tunnel/RTP modules (no auth → avoid) | LGPL core, optional GPL parts | Careful (dynamic link libpulse only) |
| [OwnTone](https://github.com/owntone/owntone-server) | Media server with multiple outputs (AirPlay etc.) | output backend separation | GPL-2.0 | No |
| [Shairport-Sync](https://github.com/mikebrady/shairport-sync) | AirPlay 1/2 receiver | discovery/pairing/sync layering | per-file mixed (NOASSERTION) | Audit per file |

## License rules for this repo

- **Allowed to copy/link**: MIT, Apache-2.0, BSD, ISC, MS-PL, public domain/MIT-0 libraries listed above. Keep NOTICE/attribution.
- **Never copy code** from GPL-3.0/AGPL/GPL-2.0 projects (SonoBus, Snapcast, Jamulus, OwnTone, PulseAudio GPL parts, Shairport-Sync unknown files). Reading docs/architecture and writing independent code is fine.
- AudioRelay itself is closed-source proprietary. We only study publicly observable behavior and our own analysis; no code, resources, trademarks, or private protocol copies. The product must stand on its own design and branding.
- New dependencies must carry a permissive license compatible with MIT; Dependabot/PR review should check.
- Rust runtime crates: `aes-gcm`, `hkdf`, `sha2` (RustCrypto, Apache-2.0/MIT), `audiopus` (MIT; bundles libopus, BSD-3), `wasapi` (MIT), `windows-core` (MIT/Apache-2.0), `rcgen` (MIT/Apache-2.0), `rustls`/`rustls-pemfile` (Apache-2.0/MIT/ISC), `x509-parser` (Apache-2.0/MIT), `serde`/`serde_json` (MIT/Apache-2.0), `base64` (MIT/Apache-2.0), `rand` (MIT/Apache-2.0), `time` (MIT/Apache-2.0), `mdns-sd` (MIT/Apache-2.0), `eframe`/`egui`/`winit`/`glow` (MIT/Apache-2.0), `qrcode` (MIT/Apache-2.0), `if-addrs` (MIT/Apache-2.0), `jni` (MIT/Apache-2.0; test-only `junit` EPL-1.0 and `org.json` JSON license for Android JVM tests) — permissive for runtime; keep license notices.
- Runtime NuGet packages currently used: NAudio 3.4.0 (MIT), Concentus 2.2.3 (MIT), Makaretu.Dns.Multicast 0.27.0 (net-mdns; MIT — confirm from the package/repo LICENSE before redistribution). Test-only: xunit, Microsoft.NET.Test.Sdk, coverlet.collector.
