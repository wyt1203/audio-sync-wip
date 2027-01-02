//! Windows WASAPI loopback capture and playback. On non-Windows targets the same API exists
//! but constructors return [`AudioError::Unsupported`]. Both paths request 48 kHz stereo float
//! from the shared-mode audio engine with autoconversion enabled and convert to/from i16 PCM.

#[cfg(windows)]
mod platform {
    use std::cell::Cell;
    use std::collections::VecDeque;
    use std::time::Duration;

    use wasapi::{
        AudioCaptureClient, AudioClient, AudioRenderClient, DeviceEnumerator, Direction, Handle,
        SampleType, StreamMode, WasapiError, WaveFormat,
    };

    use crate::{AudioError, Result, FRAME_INTERLEAVED_SAMPLES};

    thread_local! {
        static COM_INITIALIZED: Cell<bool> = const { Cell::new(false) };
    }

    fn ensure_com() -> Result<()> {
        COM_INITIALIZED.with(|initialized| {
            if initialized.get() {
                return Ok(());
            }
            windows_core::init_mta().map_err(|err| {
                AudioError::Device(format!("COM MTA initialization failed: {err}"))
            })?;
            initialized.set(true);
            Ok(())
        })
    }

    fn requested_format() -> WaveFormat {
        // 32-bit float samples, 32 valid bits, 48 kHz, stereo. Shared-mode autoconvert handles the device format.
        WaveFormat::new(32, 32, SampleType::Float, 48_000, 2, None)
    }

    /// Captures the default render device's system mix (WASAPI loopback) as 48 kHz stereo i16 frames.
    pub struct LoopbackCapture {
        audio_client: AudioClient,
        event: Handle,
        capture: AudioCaptureClient,
        queue: VecDeque<u8>,
    }

    impl LoopbackCapture {
        pub fn new() -> Result<Self> {
            ensure_com()?;
            let enumerator = DeviceEnumerator::new().map_err(|err| {
                AudioError::Device(format!("WASAPI device enumerator failed: {err}"))
            })?;
            let device = enumerator
                .get_default_device(Direction::Render)
                .map_err(|err| {
                    AudioError::Device(format!("no default WASAPI render device: {err}"))
                })?;
            let mut audio_client = device
                .get_iaudioclient()
                .map_err(|err| AudioError::Device(format!("WASAPI IAudioClient failed: {err}")))?;
            let format = requested_format();
            let (_default_period, min_period) =
                audio_client.get_device_period().map_err(|err| {
                    AudioError::Device(format!("WASAPI get_device_period failed: {err}"))
                })?;
            let mode = StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: min_period,
            };
            // Render device + Capture stream direction = WASAPI system loopback in wasapi 0.29.
            audio_client
                .initialize_client(&format, Direction::Capture, mode, None)
                .map_err(|err| {
                    AudioError::Device(format!(
                        "WASAPI loopback initialization failed (requested 48 kHz stereo float with autoconvert): {err}"
                    ))
                })?;
            let event = audio_client
                .set_get_eventhandle()
                .map_err(|err| AudioError::Device(format!("WASAPI event handle failed: {err}")))?;
            let capture = audio_client.get_audiocaptureclient().map_err(|err| {
                AudioError::Device(format!("WASAPI capture client failed: {err}"))
            })?;
            audio_client
                .start_stream()
                .map_err(|err| AudioError::Device(format!("WASAPI start_stream failed: {err}")))?;
            Ok(Self {
                audio_client,
                event,
                capture,
                queue: VecDeque::with_capacity(48_000),
            })
        }

        /// Tries to produce one 10 ms frame, waiting at most `timeout` for a device event.
        /// Returns `Ok(None)` when no system audio is available within the timeout (silent endpoint).
        pub fn read_frame_timeout(
            &mut self,
            timeout: Duration,
        ) -> Result<Option<[i16; FRAME_INTERLEAVED_SAMPLES]>> {
            let needed_bytes = FRAME_INTERLEAVED_SAMPLES * 4; // 960 f32 samples
            let _ = self
                .capture
                .read_from_device_to_deque(&mut self.queue)
                .map_err(|err| AudioError::Device(format!("WASAPI loopback read failed: {err}")))?;
            if self.queue.len() < needed_bytes {
                let timeout_ms = timeout.as_millis().clamp(1, u32::MAX as u128) as u32;
                match self.event.wait_for_event(timeout_ms) {
                    Ok(()) => {
                        let _ = self
                            .capture
                            .read_from_device_to_deque(&mut self.queue)
                            .map_err(|err| {
                                AudioError::Device(format!("WASAPI loopback read failed: {err}"))
                            })?;
                    }
                    Err(WasapiError::EventTimeout) => {}
                    Err(err) => {
                        return Err(AudioError::Device(format!(
                            "WASAPI loopback wait failed: {err}"
                        )))
                    }
                }
            }
            if self.queue.len() < needed_bytes {
                return Ok(None);
            }
            let mut frame = [0i16; FRAME_INTERLEAVED_SAMPLES];
            for slot in frame.iter_mut() {
                let mut bytes = [0u8; 4];
                for byte in bytes.iter_mut() {
                    *byte = self.queue.pop_front().ok_or_else(|| {
                        AudioError::Device("WASAPI loopback queue underrun".into())
                    })?;
                }
                let sample = f32::from_le_bytes(bytes);
                *slot = (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16;
            }
            Ok(Some(frame))
        }

        /// Blocks until one 10 ms stereo frame is available, converting float32 samples to i16.
        /// A silent endpoint simply makes this wait until audio starts rendering.
        pub fn read_frame(&mut self) -> Result<[i16; FRAME_INTERLEAVED_SAMPLES]> {
            loop {
                if let Some(frame) = self.read_frame_timeout(Duration::from_millis(200))? {
                    return Ok(frame);
                }
            }
        }
    }

    impl Drop for LoopbackCapture {
        fn drop(&mut self) {
            let _ = self.audio_client.stop_stream();
        }
    }

    /// Plays 48 kHz stereo i16 frames on the default render device (shared mode, autoconvert).
    pub struct DevicePlayer {
        audio_client: AudioClient,
        event: Handle,
        render: AudioRenderClient,
        queued_samples: Vec<i16>,
    }

    impl DevicePlayer {
        pub fn new() -> Result<Self> {
            ensure_com()?;
            let enumerator = DeviceEnumerator::new().map_err(|err| {
                AudioError::Device(format!("WASAPI device enumerator failed: {err}"))
            })?;
            let device = enumerator
                .get_default_device(Direction::Render)
                .map_err(|err| {
                    AudioError::Device(format!("no default WASAPI render device: {err}"))
                })?;
            let mut audio_client = device
                .get_iaudioclient()
                .map_err(|err| AudioError::Device(format!("WASAPI IAudioClient failed: {err}")))?;
            let format = requested_format();
            let (default_period, _min_period) =
                audio_client.get_device_period().map_err(|err| {
                    AudioError::Device(format!("WASAPI get_device_period failed: {err}"))
                })?;
            let mode = StreamMode::EventsShared {
                autoconvert: true,
                buffer_duration_hns: default_period,
            };
            audio_client
                .initialize_client(&format, Direction::Render, mode, None)
                .map_err(|err| {
                    AudioError::Device(format!(
                        "WASAPI playback initialization failed (requested 48 kHz stereo float with autoconvert): {err}"
                    ))
                })?;
            let event = audio_client
                .set_get_eventhandle()
                .map_err(|err| AudioError::Device(format!("WASAPI event handle failed: {err}")))?;
            let render = audio_client
                .get_audiorenderclient()
                .map_err(|err| AudioError::Device(format!("WASAPI render client failed: {err}")))?;
            audio_client
                .start_stream()
                .map_err(|err| AudioError::Device(format!("WASAPI start_stream failed: {err}")))?;
            Ok(Self {
                audio_client,
                event,
                render,
                queued_samples: Vec::with_capacity(48_000),
            })
        }

        /// Queues and writes one or more i16 frames (converted to float32) to the render endpoint.
        /// Blocks only while the shared buffer is full; underruns simply play silence.
        pub fn write_frame(&mut self, frame: &[i16]) -> Result<()> {
            if !frame.len().is_multiple_of(2) {
                return Err(AudioError::InvalidArgument(format!(
                    "stereo frame requires an even number of i16 samples, got {}",
                    frame.len()
                )));
            }
            self.queued_samples.extend_from_slice(frame);
            while !self.queued_samples.is_empty() {
                let available =
                    self.audio_client
                        .get_available_space_in_frames()
                        .map_err(|err| {
                            AudioError::Device(format!(
                                "WASAPI get_available_space_in_frames failed: {err}"
                            ))
                        })? as usize;
                if available == 0 {
                    self.event.wait_for_event(500).map_err(|err| {
                        AudioError::Device(format!("WASAPI playback wait failed: {err}"))
                    })?;
                    continue;
                }
                let queued_frames = self.queued_samples.len() / 2;
                let frames_to_write = queued_frames.min(available);
                let mut bytes = Vec::with_capacity(frames_to_write * 8);
                for &sample in &self.queued_samples[..frames_to_write * 2] {
                    let float = f32::from(sample) / 32768.0;
                    bytes.extend_from_slice(&float.to_le_bytes());
                }
                self.render.write_to_device(&bytes, None).map_err(|err| {
                    AudioError::Device(format!("WASAPI write_to_device failed: {err}"))
                })?;
                self.queued_samples.drain(..frames_to_write * 2);
            }
            Ok(())
        }
    }

    impl Drop for DevicePlayer {
        fn drop(&mut self) {
            let _ = self.audio_client.stop_stream();
        }
    }
}

#[cfg(not(windows))]
mod platform {
    use std::time::Duration;

    use crate::{AudioError, PcmFrame, Result};

    fn unsupported(what: &str) -> AudioError {
        AudioError::Unsupported(format!(
            "{what} is only supported on Windows (WASAPI); this build target exposes no capture/playback device"
        ))
    }

    pub struct LoopbackCapture;

    impl LoopbackCapture {
        pub fn new() -> Result<Self> {
            Err(unsupported("WASAPI loopback capture"))
        }

        pub fn read_frame(&mut self) -> Result<PcmFrame> {
            Err(unsupported("WASAPI loopback capture"))
        }

        pub fn read_frame_timeout(&mut self, _timeout: Duration) -> Result<Option<PcmFrame>> {
            Err(unsupported("WASAPI loopback capture"))
        }
    }

    pub struct DevicePlayer;

    impl DevicePlayer {
        pub fn new() -> Result<Self> {
            Err(unsupported("WASAPI playback"))
        }

        pub fn write_frame(&mut self, _frame: &[i16]) -> Result<()> {
            Err(unsupported("WASAPI playback"))
        }
    }
}

pub use platform::{DevicePlayer, LoopbackCapture};
