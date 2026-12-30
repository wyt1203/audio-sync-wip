# AudioSync Android receiver prototype

Single-Activity Kotlin prototype for AudioSync v1 media over UDP. Plain XML layout, no AndroidX dependencies, no committed Gradle wrapper jar.

## Build

- Local: Android SDK (platform 34, build-tools 34.0.0) + JDK 17 + Gradle 8.2, then `gradle -p android assembleDebug`. (Alternatively open the `android/` folder in Android Studio.)
- CI: `.github/workflows/android.yml` installs JDK 17 + Android SDK + Gradle 8.2 (via gradle/actions/setup-gradle), builds `assembleDebug` and uploads `audiosync-receiver-debug` artifact.
- APK output path: `android/app/build/outputs/apk/debug/app-debug.apk`.

## Protocol alignment (with `audio-sync-wip` C# Host)

- Default UDP port `29162`; default sessionId `0x4153594E`; default passphrase `audiosync-demo-passphrase`.
- `secret = SHA-256(UTF-8 passphrase)`.
- 20-byte big-endian header: byte0 version=1(2b)|type(2b)|flags(4b), byte1 codec(4b)|frameMs index(4b), payloadLen u16, sessionId u32, pipelineId u16, streamId u16, sequence u32, timestamp u32.
- HKDF-SHA256: salt = sessionId big-endian 4 bytes; info = `audiosync/v1 media <senderRole>-><receiverRole>`; 32-byte key. Decrypt uses `host->receiver` (matches `HostSender`/`MediaProtector.CreateFromSessionSecret(secret, sessionId, "receiver", "host")` receive key). `receiver->host` is derived too for future mic uplink.
- AES-256-GCM: nonce = sessionId(4 BE) || 0x00000000(4) || sequence(4 BE); AAD = 20-byte header; 16-byte tag at end of datagram; payload is ciphertext.
- Replay window 64, updated only after successful authentication. Ordering/jitter buffer mirrors C# `JitterBuffer` defaults (10 ms, target 2..12, initial 3, adaptive EWMA /16).
- UI status: datagrams / authenticated / auth failures / ignored / audio packets / decoded frames / PLC-silence frames / late drops / duplicates / buffer frames + target / jitter ms / last error.

## Known limitations (prototype)

- **Opus decode uses Android MediaCodec `audio/opus` only** (API 26+; no software Opus decoder bundled). If a device/emulator lacks `audio/opus`, audio output is silence while packet/auth stats still update; `decoderStatus` shows this.
- **PLC**: C# Host uses libopus PLC for missing frames; MediaCodec has no direct PLC API here, so missing/lost frames are filled with 10 ms of silence and counted as PLC/静音帧. A production build should use libopus (JNI/Oboe) for real PLC.
- MediaCodec raw Opus frames without CSD work on standard Android decoders but device compatibility should be validated; decoder may output 0 samples on some frames.
- UDP receiver filters optionally by Host; leave Host blank / `0.0.0.0` to accept any source (emulator NAT may alter apparent source).
- Single Activity; no foreground service / notification / audio focus / NSD discovery / control-plane TLS / microphone uplink. Partial WakeLock while started; screen-off OEM restrictions may still apply.
- No package/control-plane handshake: uses fixed configured sessionId + passphrase (matches Host demo defaults).
- Not compiled locally in this environment (no Android SDK); CI is the intended first build. If CI fails, check AGP/Kotlin/Gradle alignment (AGP 8.2.2 / Gradle 8.2 / Kotlin 1.9.22 / compileSdk 34) and SDK license step.
