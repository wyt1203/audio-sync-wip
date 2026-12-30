using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;
using NAudio.Wave;

namespace AudioSync.Host.Tests;

public class HostTests
{
    [Fact]
    public void KeyDerivation_Is32ByteStableSha256()
    {
        byte[] a = KeyDerivation.DeriveSecret("correct horse battery staple");
        byte[] b = KeyDerivation.DeriveSecret("correct horse battery staple");
        byte[] c = KeyDerivation.DeriveSecret("different");
        Assert.Equal(32, a.Length);
        Assert.Equal(a, b);
        Assert.NotEqual(a, c);
        Assert.Equal(System.Security.Cryptography.SHA256.HashData(System.Text.Encoding.UTF8.GetBytes("correct horse battery staple")), a);
    }

    [Fact]
    public void OpusFrameCodec_EncodesDecodes_AndConceals()
    {
        OpusFrameCodec codec = new();
        short[] tone = SelfTestRunner.BuildTone(1);
        byte[] packet = codec.Encode(tone);
        Assert.InRange(packet.Length, 1, MediaHeader.MaxPayloadLength);
        short[] decoded = new short[AudioConstants.FrameSamples];
        int samples = codec.Decode(packet, decoded);
        Assert.Equal(AudioConstants.SamplesPerChannel, samples);
        Assert.True(Rms(decoded) > 500, $"decoded RMS too low: {Rms(decoded)}");
        short[] concealed = new short[AudioConstants.FrameSamples];
        int plcSamples = codec.Decode(ReadOnlySpan<byte>.Empty, concealed, conceal: true);
        Assert.Equal(AudioConstants.SamplesPerChannel, plcSamples);
    }

    [Fact]
    public void HostSender_UsesCorrectMediaHeader_AndDirectionalGcmKeys()
    {
        byte[] secret = KeyDerivation.DeriveSecret("header-test");
        using Socket receiver = new(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        receiver.Bind(new IPEndPoint(IPAddress.Loopback, 0));
        receiver.ReceiveTimeout = 3000;
        IPEndPoint destination = (IPEndPoint)receiver.LocalEndPoint!;
        using HostSender sender = new(destination, secret);
        short[] tone = SelfTestRunner.BuildTone(2);
        sender.SendFrame(tone.AsSpan(0, AudioConstants.FrameSamples));
        sender.SendFrame(tone.AsSpan(AudioConstants.FrameSamples, AudioConstants.FrameSamples));
        using MediaProtector peer = MediaProtector.CreateFromSessionSecret(secret, AudioConstants.SessionId, "receiver", "host");
        using MediaProtector wrongRole = MediaProtector.CreateFromSessionSecret(secret, AudioConstants.SessionId, "host", "receiver");
        byte[] buffer = new byte[4096];
        for (uint expected = 0; expected < 2; expected++)
        {
            int length = receiver.Receive(buffer);
            Assert.True(MediaHeader.TryParse(buffer.AsSpan(0, MediaHeader.Size), out MediaHeader header, out string error), error);
            Assert.Equal(PacketType.Audio, header.Type);
            Assert.Equal(MediaFlags.None, header.Flags);
            Assert.Equal(CodecId.Opus, header.Codec);
            Assert.Equal(FrameDuration.Ms10, header.Frame);
            Assert.Equal(AudioConstants.SessionId, header.SessionId);
            Assert.Equal(AudioConstants.PipelineId, header.PipelineId);
            Assert.Equal(AudioConstants.StreamId, header.StreamId);
            Assert.Equal(expected, header.Sequence);
            Assert.Equal(expected * (uint)AudioConstants.SamplesPerChannel, header.Timestamp);
            Assert.Equal(length - MediaHeader.Size - MediaProtector.TagSize, header.PayloadLength);
            Assert.True(peer.TryOpen(buffer.AsSpan(0, length), out MediaHeader opened, out byte[] payload));
            Assert.Equal(header, opened);
            Assert.NotEmpty(payload);
            Assert.False(wrongRole.TryOpen(buffer.AsSpan(0, length), out _, out _));
        }
    }

    [Fact]
    public void WavSource_Reads48kStereo16Bit_AndRejectsOtherFormats()
    {
        string tempDir = Path.Combine(AppContext.BaseDirectory, "test-tmp");
        Directory.CreateDirectory(tempDir);
        string validPath = Path.Combine(tempDir, "audiosync-valid-" + Guid.NewGuid().ToString("N") + ".wav");
        string invalidPath = Path.Combine(tempDir, "audiosync-invalid-" + Guid.NewGuid().ToString("N") + ".wav");
        try
        {
            short[] tone = SelfTestRunner.BuildTone(3);
            File.WriteAllBytes(validPath, WavPcm16.EncodeToBytes(tone));
            using (WavPcm16FrameSource source = new(validPath))
            {
                List<short> all = new();
                int frames = 0;
                while (source.TryReadFrame(CancellationToken.None, out short[] frame))
                {
                    Assert.Equal(AudioConstants.FrameSamples, frame.Length);
                    all.AddRange(frame);
                    frames++;
                }
                Assert.Equal(3, frames);
                Assert.Equal(tone, all.ToArray());
            }
            using (WaveFileWriter writer = new(invalidPath, new WaveFormat(44100, 16, 2)))
            {
                byte[] silence = new byte[4410 * 4];
                writer.Write(silence, 0, silence.Length);
            }
            InvalidDataException ex = Assert.Throws<InvalidDataException>(() => new WavPcm16FrameSource(invalidPath));
            Assert.Contains("48000", ex.Message);
        }
        finally
        {
            if (File.Exists(validPath)) File.Delete(validPath);
            if (File.Exists(invalidPath)) File.Delete(invalidPath);
        }
    }

    [Fact]
    public void Listener_RejectsWrongSecret_AndNeverEmitsAudio()
    {
        byte[] secret = KeyDerivation.DeriveSecret("right-secret");
        byte[] wrong = KeyDerivation.DeriveSecret("wrong-secret");
        using ListenerReceiver listener = new(0, secret, AudioConstants.SessionId, new JitterBufferOptions(Adaptive: false));
        using HostSender sender = new(new IPEndPoint(IPAddress.Loopback, listener.Port), wrong);
        MemoryPcmSink sink = new();
        short[] tone = SelfTestRunner.BuildTone(5);
        for (int f = 0; f < 5; f++) sender.SendFrame(tone.AsSpan(f * AudioConstants.FrameSamples, AudioConstants.FrameSamples));
        Stopwatch sw = Stopwatch.StartNew();
        while (sw.ElapsedMilliseconds < 300 && listener.AuthFailed < 5)
        {
            listener.PollOnce(DateTimeOffset.UtcNow, sink);
            Thread.Sleep(2);
        }
        Assert.Equal(5, listener.Datagrams);
        Assert.Equal(0, listener.Authenticated);
        Assert.True(listener.AuthFailed >= 5);
        Assert.Equal(0, sink.FramesWritten);
        Assert.Equal(0, listener.DecodedFrames);
    }

    [Fact]
    public void Listener_ConcealsMissingSequence_WithOpusPlc()
    {
        byte[] secret = KeyDerivation.DeriveSecret("plc-test");
        JitterBufferOptions options = new(FrameDurationMs: AudioConstants.FrameDurationMs, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 3, Adaptive: false);
        using ListenerReceiver listener = new(0, secret, AudioConstants.SessionId, options);
        using UdpClient client = new();
        using MediaProtector protector = MediaProtector.CreateFromSessionSecret(secret, AudioConstants.SessionId, "host", "receiver");
        OpusFrameCodec codec = new();
        short[] tone = SelfTestRunner.BuildTone(3);
        IPEndPoint remote = new(IPAddress.Loopback, listener.Port);
        foreach (uint sequence in new uint[] { 0, 2 }) // sequence 1 intentionally lost
        {
            byte[] payload = codec.Encode(tone.AsSpan((int)sequence * AudioConstants.FrameSamples, AudioConstants.FrameSamples));
            byte[] datagram = protector.Seal(MediaHeaderFactory.CreateAudioHeader(sequence, payload.Length), payload);
            client.Send(datagram, datagram.Length, remote);
        }
        MemoryPcmSink sink = new();
        Stopwatch sw = Stopwatch.StartNew();
        while (sw.ElapsedMilliseconds < 1500 && sink.FramesWritten < 3)
        {
            listener.PollOnce(DateTimeOffset.UtcNow, sink);
            Thread.Sleep(2);
        }
        Assert.InRange(sink.FramesWritten, 3, 5); // a trailing PLC marker may be popped in the same PollOnce call
        Assert.Equal(2, listener.AudioPackets);
        Assert.True(listener.ConcealedFrames >= 1, "expected one Opus PLC frame for the missing sequence");
        Assert.True(listener.DecodedFrames >= 3);
    }

    [Fact]
    public void Selftest_RealUdpLoopback_PassesWithExpectedAudioAndWav()
    {
        SelfTestResult r = SelfTestRunner.Run(30);
        Assert.True(r.Passed, r.FailureReason);
        Assert.Equal(30, r.SentFrames);
        Assert.InRange(r.DecodedFrames, 30, 35); // an actual Opus PLC frame may be inserted on scheduling jitter
        Assert.Equal(30, r.Authenticated);
        Assert.Equal(0, r.AuthFailed);
        int expected = 30 * AudioConstants.FrameSamples;
        Assert.InRange(r.SampleCount, expected - 5 * AudioConstants.FrameSamples, expected + 5 * AudioConstants.FrameSamples);
        Assert.Equal(r.SampleCount, r.WavSampleCount);
        Assert.True(r.Rms > 1000, $"RMS={r.Rms}");
        Assert.True(r.LeftRms > 500 && r.RightRms > 500);
        Assert.True(r.WavBytes > 44);
        Assert.True(r.WavRms > 1000);
    }

    [Fact]
    public async Task HostSender_FanOut_DeliversToTwoIndependentListeners()
    {
        byte[] secretA = KeyDerivation.DeriveSecret("fanout-listener-a");
        byte[] secretB = KeyDerivation.DeriveSecret("fanout-listener-b");
        uint sessionA = 0x41535951u;
        uint sessionB = 0x41535952u;
        JitterBufferOptions options = new(FrameDurationMs: AudioConstants.FrameDurationMs, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 3, Adaptive: false);
        using ListenerReceiver listenerA = new(0, secretA, sessionA, options);
        using ListenerReceiver listenerB = new(0, secretB, sessionB, options);
        MediaFanOutTarget[] targets =
        {
            new(new IPEndPoint(IPAddress.Loopback, listenerA.Port), secretA, sessionA, name: "a"),
            new(new IPEndPoint(IPAddress.Loopback, listenerB.Port), secretB, sessionB, name: "b"),
        };
        using HostSender sender = new(targets);
        MemoryPcmSink sinkA = new();
        MemoryPcmSink sinkB = new();
        const int frames = 40;
        short[] tone = SelfTestRunner.BuildTone(frames);
        Task sendTask = Task.Run(() =>
        {
            Stopwatch pacing = Stopwatch.StartNew();
            for (int f = 0; f < frames; f++)
            {
                sender.SendFrame(tone.AsSpan(f * AudioConstants.FrameSamples, AudioConstants.FrameSamples));
                Pacing.PreciseDelay(pacing, (f + 1) * 10.0);
            }
        });
        Stopwatch overall = Stopwatch.StartNew();
        while (overall.Elapsed < TimeSpan.FromSeconds(10) && (sinkA.FramesWritten < frames || sinkB.FramesWritten < frames))
        {
            listenerA.PollOnce(DateTimeOffset.UtcNow, sinkA);
            listenerB.PollOnce(DateTimeOffset.UtcNow, sinkB);
            if (sinkA.FramesWritten >= frames && sinkB.FramesWritten >= frames) break;
            Thread.Sleep(1);
        }
        Task completed = await Task.WhenAny(sendTask, Task.Delay(TimeSpan.FromSeconds(5)));
        Assert.Same(sendTask, completed);
        await sendTask;
        Assert.Equal(frames, sender.SentFrames);
        Assert.Equal(0, sender.FailedSends);
        Assert.Equal(2, sender.TargetCount);
        IReadOnlyList<MediaFanOutTargetStats> stats = sender.Targets;
        Assert.Equal(2, stats.Count);
        Assert.All(stats, s => Assert.Equal(frames, s.Sent));
        Assert.All(stats, s => Assert.Equal(0, s.Failed));
        Assert.Equal(0, listenerA.AuthFailed);
        Assert.Equal(0, listenerB.AuthFailed);
        Assert.Equal(frames, listenerA.AudioPackets);
        Assert.Equal(frames, listenerB.AudioPackets);
        Assert.InRange(sinkA.FramesWritten, frames, frames + 5);
        Assert.InRange(sinkB.FramesWritten, frames, frames + 5);
        Assert.True(Rms(sinkA.Samples.ToArray()) > 500);
        Assert.True(Rms(sinkB.Samples.ToArray()) > 500);
        byte[] wavA = WavPcm16.EncodeToBytes(sinkA.Samples);
        byte[] wavB = WavPcm16.EncodeToBytes(sinkB.Samples);
        Assert.True(WavPcm16.Inspect(wavA).Rms > 500);
        Assert.True(WavPcm16.Inspect(wavB).Rms > 500);
    }

    [Fact]
    public void CliSelftest_ReturnsZero()
    {
        int exit = Program.Main(new[] { "selftest", "--frames", "10" });
        Assert.Equal(0, exit);
    }

    private static double Rms(short[] pcm)
    {
        double sum = 0;
        foreach (short s in pcm) sum += (double)s * s;
        return pcm.Length == 0 ? 0 : Math.Sqrt(sum / pcm.Length);
    }
}