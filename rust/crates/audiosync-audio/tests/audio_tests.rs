use std::path::PathBuf;

use audiosync_audio::opus::{OpusDecoder, OpusEncoder};
use audiosync_audio::wav::{encode_wav_bytes, read_wav, read_wav_bytes, write_wav, WavWriter};
use audiosync_audio::{AudioError, FRAME_INTERLEAVED_SAMPLES, FRAME_SAMPLES_PER_CHANNEL};

fn sine_frames(frames: usize) -> Vec<i16> {
    let mut pcm = Vec::with_capacity(frames * FRAME_INTERLEAVED_SAMPLES);
    for n in 0..frames * FRAME_SAMPLES_PER_CHANNEL {
        let sample =
            (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48000.0).sin() * 0.25 * 32767.0;
        let sample = sample.round() as i16;
        pcm.push(sample);
        pcm.push(sample);
    }
    pcm
}

fn rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum / samples.len() as f64).sqrt()
}

fn temp_path(name: &str) -> PathBuf {
    let dir = std::env::var_os("CARGO_TARGET_TMPDIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("target-test-tmp"));
    std::fs::create_dir_all(&dir).expect("create test tmp dir");
    dir.join(format!("{name}-{}.wav", std::process::id()))
}

#[test]
fn opus_roundtrip_one_second_rms_and_length() {
    let encoder = OpusEncoder::new().expect("encoder");
    let mut decoder = OpusDecoder::new().expect("decoder");
    assert_eq!(encoder.bitrate(), 96_000);
    let input = sine_frames(100);
    assert_eq!(input.len(), 96_000);
    let mut decoded_all = Vec::with_capacity(96_000);
    let mut packet_sizes = Vec::new();
    for frame in input.as_chunks::<FRAME_INTERLEAVED_SAMPLES>().0 {
        let packet = encoder.encode(frame).expect("encode");
        assert!(!packet.is_empty() && packet.len() <= 1200);
        packet_sizes.push(packet.len());
        let decoded = decoder.decode(Some(&packet)).expect("decode");
        assert_eq!(decoded.len(), FRAME_INTERLEAVED_SAMPLES);
        decoded_all.extend_from_slice(&decoded);
    }
    assert_eq!(decoded_all.len(), 96_000);
    let rms_in = rms(&input);
    let rms_out = rms(&decoded_all);
    assert!(rms_in > 5000.0, "input RMS {rms_in}");
    assert!(rms_out > 1500.0, "decoded RMS {rms_out} too low");
    // A 440 Hz 0.25-amplitude sine has ~5792 RMS; Opus at 96 kbps should stay close.
    assert!(
        rms_out > rms_in * 0.5,
        "decoded RMS {rms_out} vs input {rms_in}"
    );
    let avg_size = packet_sizes.iter().sum::<usize>() as f64 / packet_sizes.len() as f64;
    assert!(
        avg_size > 10.0 && avg_size < 400.0,
        "unexpected packet size {avg_size}"
    );
}

#[test]
fn opus_plc_decodes_missing_frames_without_error() {
    let encoder = OpusEncoder::new().expect("encoder");
    let mut decoder = OpusDecoder::new().expect("decoder");
    let input = sine_frames(5);
    for frame in input.as_chunks::<FRAME_INTERLEAVED_SAMPLES>().0 {
        let packet = encoder.encode(frame).expect("encode");
        let decoded = decoder.decode(Some(&packet)).expect("decode");
        assert_eq!(decoded.len(), FRAME_INTERLEAVED_SAMPLES);
    }
    for _ in 0..3 {
        let concealed = decoder.decode(None).expect("PLC decode");
        assert_eq!(concealed.len(), FRAME_INTERLEAVED_SAMPLES);
    }
}

#[test]
fn opus_rejects_wrong_frame_lengths() {
    let encoder = OpusEncoder::new().expect("encoder");
    assert!(matches!(
        encoder.encode(&vec![0i16; FRAME_INTERLEAVED_SAMPLES - 1]),
        Err(AudioError::InvalidArgument(_))
    ));
    let mut decoder = OpusDecoder::new().expect("decoder");
    let mut short = vec![0i16; FRAME_INTERLEAVED_SAMPLES - 1];
    assert!(matches!(
        decoder.decode_into(None, &mut short),
        Err(AudioError::InvalidArgument(_))
    ));
    assert!(matches!(
        OpusEncoder::with_bitrate(100),
        Err(AudioError::InvalidArgument(_))
    ));
}

#[test]
fn wav_roundtrips_in_memory_and_on_disk() {
    let input = sine_frames(3);
    let bytes = encode_wav_bytes(&input).expect("encode wav");
    assert_eq!(&bytes[0..4], b"RIFF");
    assert_eq!(&bytes[8..12], b"WAVE");
    assert_eq!(read_wav_bytes(&bytes).expect("read wav bytes"), input);

    let path = temp_path("roundtrip");
    write_wav(&path, &input).expect("write wav");
    assert_eq!(read_wav(&path).expect("read wav"), input);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_writer_streams_multiple_chunks() {
    let input = sine_frames(4);
    let path = temp_path("stream");
    let mut writer = WavWriter::create(&path).expect("create wav writer");
    writer
        .write_samples(&input[..FRAME_INTERLEAVED_SAMPLES])
        .expect("chunk 1");
    writer
        .write_samples(&input[FRAME_INTERLEAVED_SAMPLES..])
        .expect("chunk 2");
    writer.finish().expect("finish wav");
    assert_eq!(read_wav(&path).expect("read streamed wav"), input);
    let _ = std::fs::remove_file(&path);
}

#[test]
fn wav_strictly_rejects_wrong_sample_rate_channels_bits_and_format() {
    let input = sine_frames(1);
    let base = encode_wav_bytes(&input).expect("encode wav");
    // sample rate at offset 24..28
    let mut wrong_rate = base.clone();
    wrong_rate[24..28].copy_from_slice(&44_100u32.to_le_bytes());
    let err = read_wav_bytes(&wrong_rate).expect_err("must reject 44.1 kHz");
    assert!(matches!(err, AudioError::Wav(_)));
    assert!(err.to_string().contains("48 kHz"), "{err}");
    // channel count at offset 22..24
    let mut wrong_channels = base.clone();
    wrong_channels[22..24].copy_from_slice(&1u16.to_le_bytes());
    let err = read_wav_bytes(&wrong_channels).expect_err("must reject mono");
    assert!(err.to_string().contains("stereo"), "{err}");
    // bits per sample at offset 34..36
    let mut wrong_bits = base.clone();
    wrong_bits[34..36].copy_from_slice(&24u16.to_le_bytes());
    let err = read_wav_bytes(&wrong_bits).expect_err("must reject 24-bit");
    assert!(err.to_string().contains("16-bit"), "{err}");
    // format tag at offset 20..22: IEEE float instead of PCM
    let mut wrong_format = base.clone();
    wrong_format[20..22].copy_from_slice(&3u16.to_le_bytes());
    let err = read_wav_bytes(&wrong_format).expect_err("must reject IEEE float");
    assert!(err.to_string().contains("PCM"), "{err}");
    // truncated data chunk
    let truncated = &base[..base.len() - 3];
    assert!(read_wav_bytes(truncated).is_err());
    // non-RIFF data
    assert!(read_wav_bytes(b"hello world, not a wav").is_err());
    // odd i16 count cannot form stereo frames
    assert!(matches!(
        encode_wav_bytes(&[0i16; 3]),
        Err(AudioError::Wav(_))
    ));
}
