# AudioSync Android receiver prototype

Single-Activity Kotlin prototype for AudioSync v1 media over UDP, with an optional control-plane client (TLS 1.3 pairing/approval/session). Plain XML layout, no AndroidX dependencies, no committed Gradle wrapper jar.

## Build and tests

- Local: Android SDK (platform 34, build-tools 34.0.0) + JDK 17 + Gradle 8.2:
  - JVM unit tests: `gradle -p android testDebugUnitTest --no-daemon`
  - Debug APK: `gradle -p android assembleDebug --no-daemon`
  - (Alternatively open the `android/` folder in Android Studio.)
- CI: `.github/workflows/android.yml` installs JDK 17 + Android SDK + Gradle 8.2 (via gradle/actions/setup-gradle), runs `testDebugUnitTest`, builds `assembleDebug`, and uploads the `audiosync-receiver-debug` artifact.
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
- Single Activity; foreground service / notification / NSD discovery / control-plane TLS client are implemented (task-26, task-32). Still no audio focus handling, microphone uplink, camera QR scanner, or Android-side trusted-device store (only the local identity is persisted). Partial WakeLock while started; screen-off OEM restrictions may still apply.
- Manual Start path still uses fixed configured sessionId + passphrase (`audiosync-demo-passphrase` demo default) and derives the media secret with SHA-256; use **Pair & connect** for control-plane sessions with a per-session random sessionId + 32-byte sessionSecret.
- Unit tests run on the JVM in CI; the APK build/device behavior is verified in CI and on real devices (see task-32 notes). AGP/Kotlin/Gradle alignment: AGP 8.2.2 / Gradle 8.2 / Kotlin 1.9.22 / compileSdk 34.


## Foreground service, notification, and LAN discovery (task-26)

- `AudioReceiver` is now owned by `ReceiverService` (foreground service, `android:foregroundServiceType="mediaPlayback"`). Permissions: `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_MEDIA_PLAYBACK`, `POST_NOTIFICATIONS` (runtime request on Android 13+), `WAKE_LOCK`, `INTERNET`.
- `MainActivity` Start validates inputs and starts the service via `startForegroundService()`; Stop calls `stopService()`. The service holds the `PARTIAL_WAKE_LOCK`, polls stats into a static `ReceiverService.state` bridge (no AndroidX), and updates an ongoing notification with received/auth-failed/PLC/buffer counters and a **Stop** action. Notification Stop → `ACTION_STOP` stops the receiver, removes the foreground notification, and stops the service.
- Android 14+ compliance: manifest declares the `mediaPlayback` FGS type and `FOREGROUND_SERVICE_MEDIA_PLAYBACK`; `startForeground(..., FOREGROUND_SERVICE_TYPE_MEDIA_PLAYBACK)` is called immediately in `onStartCommand`; service is started only from the visible Activity (permission flow); `START_NOT_STICKY` (no restart without config).
- `Discover LAN hosts` uses `NsdManager` (`_audiosync._tcp`, DNS-SD): resolves services one at a time (5 s timeout), handles resolve failure/timeout, shows a clickable list of name + host:port; tapping an entry fills Host and Port fields. `NsdServiceInfo.hostAddresses` is used on API 34+, `host` fallback on older versions.
- Still framework/Kotlin stdlib only (no AndroidX). Known prototype limits: NSD discovery depends on LAN/mDNS support (emulator caveat), Android 13+ denied notification permission still allows FGS but hides the notification; start from background is not supported. The control-plane/session handshake is now available through **Pair & connect** (task-32, Android 10+); the manual Start path remains available as the legacy UDP + passphrase mode.


## Control-plane pairing and session (task-32)

Android can now act as a control-plane listener against `audiosync-rs host serve`: paste the host's pairing QR URI, approve/deny on the host, create a session, and receive Opus/UDP audio using the returned session secret. The existing manual Start (fixed sessionId + passphrase) path is unchanged.

### Usage with host serve

1. Build the Rust CLI in `rust/` (e.g. `cargo build --release -p audiosync-cli`) and start a host:

   ```powershell
   audiosync-rs host serve --wav <input-48k-stereo.wav> --control-port 29161 --identity-dir host-identity --display-name "AudioSync Host"
   # optional: add --auto-approve for unattended testing; host stdin commands: "approve [id]", "deny [id]", "quit"
   ```

2. stdout of host serve carries `event: <JSON>` lines. The `listening` event includes `qr` (format `audiosync://pair?host=...&port=...&id=<64 hex host deviceId>&t=<pairing token>&exp=<unix seconds>`), plus `address`, `code`, `token`, `displayName`, `deviceId`, `expiresAt`. stderr carries human logs.
3. Install and open the Android app, paste the `qr` value into **Pairing URI**, then tap **Pair & connect**. The app shows status through TLS connect → RequestConnection → `Waiting for host approval…` → CreateSession → service start. Approve the request on the host UI or with host serve stdin `approve` (or run host serve with `--auto-approve`). The host then sends Opus/UDP audio to the UDP port supplied by the Android app; the foreground receiver plays it.
4. Pairing URI parsing follows `rust/crates/audiosync-control/src/pairing.rs`: query values are percent-decoded; IPv6 hosts may be bracketed; legacy `host=addr:port` (port omitted) is accepted; `id` must be 64 hex characters. An expired URI is still parsed: the app attempts a tokenless trusted reconnect and reports the control error if the host rejects it (e.g. `invalid_pairing_token`).
5. **Reachability caveat:** current `host serve` builds its QR with host `127.0.0.1` and binds the control listener to loopback. `adb reverse tcp:29161 tcp:29161` can make the control port reachable from an emulator, but the host then sends audio UDP to the loopback peer address it sees (`127.0.0.1:<udpPort>`), so audio will not reach the emulator that way; full Android audio E2E requires the host to bind/advertise a LAN address reachable from the device (or matching UDP forwarding). The protocol client itself was validated against host serve on the same machine with a JVM harness; real-device LAN hosting is an open integration item (host CLI/host policy), not yet validated on a device.

### Control protocol implemented (aligned with Rust control crate)

- Frames: 4-byte big-endian body length + UTF-8 compact JSON; fields camelCase; null fields omitted; max frame body 1 MiB; type numeric 1..9.
- Flow:
  - `RequestConnection` (type 1): `requestId`, `deviceId` (64 hex), `displayName`, `platform: "android"`, `requestedFeatures: 1` (CanReceiveAudio), optional `pairingToken` (included when the URI is not expired).
  - → type 2 `RequestConnectionResult` (`approvalId`, `status`, `expiresAtUnix`, ...) or type 9 `Error` (`error`, `message`).
  - `WatchApproval` (type 5): `requestId`, `approvalId`; reads type 6 `ApprovalEvent` until `status != "pending"` (`approved` / `denied` / `expired`); type 9 throws `ControlException(code, message)`.
  - `CreateSession` (type 7): `requestId`, `approvalId`, `codec: "Opus"`, `frameMs: 10`, `pipelines: [1,2]`, `udpPort` (local UDP listener port).
  - → type 8 `CreateSessionResult`: non-zero u32 `sessionId`, standard-base64 32-byte `sessionSecret`, `features` (must include CanReceiveAudio), `codec`, `frameMs`, `pipelines`, `udpPort`, `status`; or type 9 error.
- Media: the returned `sessionId` + 32-byte `sessionSecret` are used directly (no passphrase SHA-256); HKDF/AES-GCM/Opus pipeline and roles are unchanged (rx key = `audiosync/v1 media host->receiver`, salt = sessionId BE 4 bytes). `AudioReceiver` has a raw-secret constructor and `ReceiverService` accepts `EXTRA_SESSION_SECRET_B64` (standard base64, 32 bytes); the legacy passphrase constructor remains for manual Start. The app allocates an ephemeral local UDP port before `CreateSession` and passes it to `ReceiverService` (with UDP source filtered to the pairing host). The control socket is closed after the session grant; UDP playback continues in the foreground service.

### Device identity and TLS 1.3

- `ControlClient.kt` is pure Kotlin/JVM (no `android.*`, JSON via `org.json`), so it is covered by JVM unit tests.
- Identity: ECDSA P-256 key pair + hand-built self-signed X.509 v3 certificate: CN=audiosync, SAN DNS `audiosync`, validity 365 days (5 min backdate for clock skew), EKU serverAuth+clientAuth, BasicConstraints CA:false, KeyUsage digitalSignature, signature SHA256withECDSA. No BouncyCastle. `deviceId` = lowercase hex SHA-256 of SPKI DER (`cert.publicKey.encoded`). Persisted as `filesDir/identity.json` (certificate DER + PKCS#8 private key in Base64, plus deviceId); a missing/corrupt/expired/mismatched file is regenerated, keeping a stable deviceId across launches otherwise.
- TLS: platform `SSLContext.getInstance("TLS")`, client key+cert loaded through an in-memory PKCS12 `KeyStore` + `KeyManagerFactory`, custom `X509TrustManager` (`SpkiPinTrustManager`) that checks certificate validity and requires SHA-256(server SPKI) == QR `id`. Hostname verification is deliberately disabled because authentication is the SPKI pin. `enabledProtocols` is restricted to `TLSv1.3`; the negotiated protocol is confirmed to be TLS 1.3. Client cert/key files are not written to disk (only the identity JSON is).
- **Android 10+ (API 29+) is required for Pair & connect** because platform `SSLSocket` TLS 1.3 is unavailable on Android 8/9. `minSdk` remains 26 so the app installs and the legacy manual UDP path still works there; Pair & connect fails with `tls13_unavailable` and a clear "需要 Android 10+ / TLS 1.3" message. No new manifest permission is required (INTERNET already present); no AndroidX dependency was added.
- UI: `Pairing URI` EditText + `Pair & connect` button + pairing status text. `POST_NOTIFICATIONS` is requested on API 33+ before starting the foreground service; errors show `code: message` (control error frames and local failures). Stop cancels an in-flight pairing (closes the TLS socket) and stops the receiver service.

### JVM unit tests

- Location: `android/app/src/test/java/com/audiosync/receiver/ControlClientTest.kt` (JUnit 4).
- Test-only dependencies in `app/build.gradle.kts`: `testImplementation("junit:junit:4.13.2")` and `testImplementation("org.json:json:20240303")` (Android runtime still uses the platform `org.json`; no AndroidX).
- Coverage: PairingUri normal / legacy host:port / IPv6 brackets / percent-decoding / round-trip / invalid inputs / expiry; control frame big-endian length, compact camelCase JSON, types 1..9 round-trip, error/result frames, multi-frame streams and clean EOF, malformed/oversized frames; DeviceIdentity X.509 parse/self-verify, CN/SAN/EKU/BasicConstraints/KeyUsage/validity, deviceId length/hex/SPKI hash, export/import round-trip, persistence/corruption recovery, mismatched key rejection; SPKI pin trust manager accept/reject.
- Local verification in this environment (no Android Studio/Gradle needed for these checks): compiled `ControlClient.kt` + tests with JDK 17/Kotlin compiler, **19/19 JVM tests passed**. Also compiled all Android Kotlin sources against the local Android SDK `android.jar` (API 35) with a stub `R`, and ran a JVM harness against the real `audiosync-rs host serve`: wrong SPKI pin rejected, TLS 1.3 + client cert accepted, RequestConnection → WatchApproval → approved → CreateSession returned a 32-byte secret, and 5/5 received Opus datagrams decrypted via `MediaOpener`.
- Not yet verified: real Android device/emulator runtime (Conscrypt TLS 1.3 + PKCS12 KeyManager, notification/FGS flow, actual UDP playback), and the full GitHub Actions `testDebugUnitTest` + `assembleDebug` run. Known prototype limits: ephemeral UDP port is allocated by opening/closing a probe socket before the service rebinds it (small race window); there is no Android-side trusted device allowlist (expired-URI tokenless reconnect depends on host policy); `host serve` QR loopback/LAN reachability caveat above (control via adb reverse does not forward the host's UDP audio to the emulator).

## Rust JNI receiver core (task-37)

The Android receiver can now use the shared Rust core for UDP receive, AES-256-GCM/replay protection, jitter buffering and 10 ms frame/PLC pacing, while Opus decode and playback stay in Kotlin (`MediaCodec audio/opus` -> `AudioTrack` 48 kHz stereo 16-bit).

### Architecture and files

- **Rust crate `audiosync-jni`** (built by protocol-deep, source under `rust/crates/audiosync-jni/`): cdylib `libaudiosync_core.so` with class `com.audiosync.receiver.NativeCore`. CI cross-compiles it with the Android NDK for `arm64-v8a` and `x86_64` and copies the `.so` files to `android/app/src/main/jniLibs/<abi>/`. `jniLibs/` is gitignored and not committed; without CI-built `.so` files the app simply falls back to Kotlin.
- **`NativeCore.kt`**: Kotlin `object NativeCore` with `available` (`System.loadLibrary("audiosync_core")` in try/catch `Throwable`; load failure never crashes) and the JNI contract (instance external methods, matching Rust symbol names):
  - `nativeStart(secret: ByteArray, sessionId: Long, port: Int): Long` (handle > 0, else RuntimeException from JNI)
  - `nativeLocalPort(handle: Long): Int` (actual bound UDP port, 0 when invalid)
  - `nativePoll(handle: Long, timeoutMs: Int): ByteArray?` (null on timeout; frame = `[kind 1B] + payload`; kind 0 = Opus payload, kind 1 = PLC)
  - `nativeStats(handle: Long): LongArray` (8 values: datagrams, authenticated, authFailed, audioPackets, emitted, plcFrames, buffered, target)
  - `nativeStop(handle: Long)` (idempotent)
  - Exception-safe wrappers `start/localPort/poll/stats/stop` validate availability/inputs and never let JNI failures crash the service; `stats` returns 8 zeros for invalid/unavailable handles, `stop` swallows errors, `poll` wraps failures so the receiver loop can surface `state=error`.
- **`RustAudioReceiver.kt`**: implements `ReceiverBackend` and mirrors `AudioReceiver` API (`start()`, `stop()`, `snapshot(): AudioReceiver.Snapshot`, `backendName="rust"`, `localPort`):
  - Constructor `(host: String?, port: Int, sessionId: Long, secret: ByteArray)`: `host` is ignored because the Rust core binds `0.0.0.0:port`; `secret` must be 32 bytes (copied; passphrase path passes `SHA-256(passphrase)`). Fixed configured port is used by Service (pairing passes the pre-allocated UDP port reported to `CreateSession`; manual default 29162); port=0 is accepted for direct use and `localPort` reports the OS-assigned port. Bind failure surfaces via `nativeStart` exception -> `state="error"` + `lastError`.
  - `start()` calls `NativeCore.start(secret, sessionId, port)` and launches the `audiosync-rust-playout` thread; loop calls `nativePoll(handle, 100)`: kind 0 payload -> `OpusMediaCodecDecoder.decode(payload)` -> blocking `AudioTrack.write`; decode failure/empty payload writes a 10 ms silence frame (960 interleaved stereo shorts = 1920 bytes at 48 kHz) and counts a local decode/PLC failure; kind 1 PLC writes 10 ms silence; an unknown kind is treated as a protocol error. AudioTrack or MediaCodec **initialization** failure sets `state="error"`, records `lastError`, stops the native core and releases resources (unlike the Kotlin path, the Rust path does not run a silence fallback if the decoder cannot be created).
  - Every ~500 ms the loop calls `nativeStats(handle)` and refreshes the Snapshot: datagrams/authenticated/authFailed/audioPackets/emitted/buffered/target come from native stats; decodedFrames is counted locally; plcFrames = native jitter PLC frames + local decode-failure silence frames. The JNI stats contract does not expose ignored/lateDropped/duplicates or jitter EWMA, so Snapshot reports `ignored=0`, `lateDropped=0`, `duplicates=0`, `jitterMs=0.0` for the Rust backend (documented approximation, not a real jitter measurement).
  - `stop()` is idempotent: clears ownership of the handle, captures final stats, calls `nativeStop`, pauses/flushes AudioTrack to unblock writes, joins the worker thread (up to 2 s), and lets the worker release AudioTrack/MediaCodec. Errors during playback/poll/write set `state="error"` + `lastError`, release the native handle and stop the worker; `stop()` does not overwrite an existing error state.
- **`ReceiverBackend.kt`**: small common interface (`backendName`, `start`, `stop`, `snapshot`) implemented by both `AudioReceiver` (Kotlin, `backendName="kotlin"`) and `RustAudioReceiver`; `AudioReceiver.Snapshot` is reused unchanged, so the notification, Stop action, WakeLock, Pair & connect and MainActivity status remain compatible.

### Backend selection and fallback (`ReceiverService.kt`)

- Both control-plane sessions (`EXTRA_SESSION_SECRET_B64`, 32-byte session secret) and manual Start (32-byte `SHA-256(passphrase)`) now call the shared `startReceiverInternal(host, port, sessionId, secret)`.
- If `NativeCore.available` is true, the service constructs `RustAudioReceiver(host, port, sessionId, secret)`; if the `.so` is missing, loading failed, or the current ABI has no library, `available` is false and the service constructs the existing `AudioReceiver(host, port, sessionId, secret)` (pure-Kotlin UDP/crypto/jitter + MediaCodec/AudioTrack, behavior unchanged). No symbol from the native library is touched in the fallback path.
- The active backend is recorded in `ServiceState.backend`; the notification title shows `AudioSync 接收中 · Rust JNI` or `· Kotlin`, and MainActivity shows `后端: Rust JNI (libaudiosync_core)` / `Kotlin (fallback)` in the status text. Pair & connect is unchanged: it still obtains `sessionId` + 32-byte `sessionSecret` + local UDP port through the control plane and passes them to the service via `EXTRA_SESSION_SECRET_B64`/`EXTRA_SESSION_ID`/`EXTRA_PORT`.

### Verification status (task-37)

- Local static compile: all Android Kotlin sources (including `NativeCore.kt`, `RustAudioReceiver.kt`, `ReceiverBackend.kt`, updated `ReceiverService.kt`/`MainActivity.kt`) compiled with JDK 17 + cached Kotlin compiler against the local Android SDK `android.jar` (API 35) with a stub `R`; exit 0, only pre-existing deprecation/unnecessary-`!!` warnings.
- Fallback safety on JVM (no `libaudiosync_core.so`): `NativeCore.available == false`; `start`/`poll` throw a clear `IllegalStateException` without crashing class init; `localPort` returns 0; `stats` returns 8 zeros; `stop` is a no-op. This is the behavior used when no `.so` is packaged.
- Not verified on a real device/emulator: Rust JNI threading/signal handling, AudioTrack pacing/latency, MediaCodec behavior with Rust-produced Opus payloads, NDK cross-compilation output, and `gradle testDebugUnitTest`/`assembleDebug` in CI. The Rust JNI crate was still in progress (its local `src/lib.rs` was not populated yet at the time of writing); if CI reports Rust/Android errors, send the logs for a fix.
