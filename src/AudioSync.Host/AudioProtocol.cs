using System.Security.Cryptography;
using System.Text;
using AudioSync.Core.Protocol;
using Concentus;
using Concentus.Enums;

namespace AudioSync.Host;

public static class AudioConstants
{
    public const uint SessionId = 0x4153594Eu; // fixed demo session id ("ASYN")
    public const int SampleRate = 48000;
    public const int Channels = 2;
    public const int FrameDurationMs = 10;
    public const int SamplesPerChannel = 480;
    public const int FrameSamples = 960; // interleaved stereo shorts per 10 ms frame
    public const int FrameBytes = 1920;
    public const ushort PipelineId = 1;
    public const ushort StreamId = 1;
    public const int DefaultBitrate = 128000;
    public const string DefaultPassphrase = "audiosync-demo-passphrase";
}

public static class KeyDerivation
{
    public static byte[] DeriveSecret(string passphrase)
    {
        ArgumentException.ThrowIfNullOrEmpty(passphrase);
        return SHA256.HashData(Encoding.UTF8.GetBytes(passphrase));
    }
}

public static class MediaHeaderFactory
{
    public static MediaHeader CreateAudioHeader(uint sequence, int payloadLength, uint sessionId = AudioConstants.SessionId) =>
        new(PacketType.Audio, MediaFlags.None, CodecId.Opus, FrameDuration.Ms10, (ushort)payloadLength, sessionId,
            AudioConstants.PipelineId, AudioConstants.StreamId, sequence, unchecked(sequence * (uint)AudioConstants.SamplesPerChannel));
}

/// <summary>Stereo 48 kHz Opus codec for fixed 10 ms (480 samples/channel) frames. Pure managed Concentus.</summary>
public sealed class OpusFrameCodec
{
    private readonly IOpusEncoder _encoder;
    private readonly IOpusDecoder _decoder;

    public OpusFrameCodec(int bitrate = AudioConstants.DefaultBitrate)
    {
        if (bitrate < 6000 || bitrate > 510000) throw new ArgumentOutOfRangeException(nameof(bitrate), "Opus bitrate must be 6000..510000 bps.");
        _encoder = OpusCodecFactory.CreateEncoder(AudioConstants.SampleRate, AudioConstants.Channels, OpusApplication.OPUS_APPLICATION_AUDIO);
        _encoder.Bitrate = bitrate;
        _encoder.Complexity = 5;
        _encoder.UseVBR = true;
        _decoder = OpusCodecFactory.CreateDecoder(AudioConstants.SampleRate, AudioConstants.Channels);
    }

    public byte[] Encode(ReadOnlySpan<short> pcmFrame)
    {
        if (pcmFrame.Length != AudioConstants.FrameSamples) throw new ArgumentException($"Expected {AudioConstants.FrameSamples} interleaved stereo samples.", nameof(pcmFrame));
        byte[] packet = new byte[MediaHeader.MaxPayloadLength];
        int written = _encoder.Encode(pcmFrame, AudioConstants.SamplesPerChannel, packet, packet.Length);
        if (written <= 0) throw new InvalidOperationException("Opus encoder produced no data.");
        return packet.AsSpan(0, written).ToArray();
    }

    /// <summary>Decodes one 10 ms packet. With conceal=true (or an empty packet) libopus performs PLC using decoder history.</summary>
    public int Decode(ReadOnlySpan<byte> packet, Span<short> pcmOut, bool conceal = false)
    {
        if (pcmOut.Length < AudioConstants.FrameSamples) throw new ArgumentException("Decode buffer too small.", nameof(pcmOut));
        ReadOnlySpan<byte> input = conceal ? ReadOnlySpan<byte>.Empty : packet;
        return _decoder.Decode(input, pcmOut, AudioConstants.SamplesPerChannel, false); // return value = samples per channel
    }
}