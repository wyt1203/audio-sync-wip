using System.Diagnostics;
using System.Net;
using AudioSync.Core.Net;

namespace AudioSync.Host;

public sealed record SelfTestResult(
    bool Passed, long SentFrames, long SentBytes, long Datagrams, long Authenticated, long AuthFailed, long AudioPackets,
    int ExpectedFrames, long DecodedFrames, long ConcealedFrames, int SampleCount, double Rms, double LeftRms, double RightRms,
    int WavBytes, int WavSampleCount, double WavRms, int JitterTargetFrames, double JitterMs, string FailureReason);

public static class Pacing
{
    /// <summary>Sleeps until the stopwatch reaches targetMs, spinning for the final ~2 ms for stable 10 ms pacing.</summary>
    public static void PreciseDelay(Stopwatch stopwatch, double targetMs)
    {
        while (true)
        {
            double remaining = targetMs - stopwatch.Elapsed.TotalMilliseconds;
            if (remaining <= 0) return;
            if (remaining > 2.0) Thread.Sleep(1);
            else Thread.SpinWait(200);
        }
    }
}

public static class SelfTestRunner
{
    public static short[] BuildTone(int frames, double frequencyHz = 440.0, double amplitude = 0.25)
    {
        if (frames <= 0) throw new ArgumentOutOfRangeException(nameof(frames));
        if (frequencyHz <= 0 || frequencyHz >= AudioConstants.SampleRate / 2.0) throw new ArgumentOutOfRangeException(nameof(frequencyHz));
        if (amplitude <= 0 || amplitude > 1) throw new ArgumentOutOfRangeException(nameof(amplitude));
        short[] pcm = new short[frames * AudioConstants.FrameSamples];
        double step = 2.0 * Math.PI * frequencyHz / AudioConstants.SampleRate;
        int index = 0;
        for (int frame = 0; frame < frames; frame++)
        {
            for (int n = 0; n < AudioConstants.SamplesPerChannel; n++)
            {
                double t = frame * AudioConstants.SamplesPerChannel + n;
                short s = (short)Math.Round(Math.Sin(step * t) * amplitude * short.MaxValue);
                pcm[index++] = s;
                pcm[index++] = s;
            }
        }
        return pcm;
    }

    /// <summary>Real UDP loopback selftest: 440 Hz stereo sine -> Opus 10 ms -> AES-GCM/UDP -> JitterBuffer -> Opus decode -> PCM + WAV validation.</summary>
    public static SelfTestResult Run(int frames = 100)
    {
        byte[] secret = KeyDerivation.DeriveSecret("audiosync-selftest-secret");
        JitterBufferOptions jitterOptions = new(FrameDurationMs: AudioConstants.FrameDurationMs, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 3, Adaptive: false);
        using ListenerReceiver listener = new(0, secret, AudioConstants.SessionId, jitterOptions);
        using HostSender sender = new(new IPEndPoint(IPAddress.Loopback, listener.Port), secret);
        short[] tone = BuildTone(frames);
        MemoryPcmSink sink = new();
        Stopwatch overall = Stopwatch.StartNew();
        Exception? sendError = null;
        Task sendTask = Task.Run(() =>
        {
            try
            {
                Stopwatch pacing = Stopwatch.StartNew();
                for (int f = 0; f < frames; f++)
                {
                    sender.SendFrame(tone.AsSpan(f * AudioConstants.FrameSamples, AudioConstants.FrameSamples));
                    Pacing.PreciseDelay(pacing, (f + 1) * 10.0);
                }
            }
            catch (Exception ex) { sendError = ex; }
        });
        while (overall.Elapsed < TimeSpan.FromSeconds(12) && sink.FramesWritten < frames)
        {
            listener.PollOnce(DateTimeOffset.UtcNow, sink);
            if (sink.FramesWritten >= frames) break;
            Thread.Sleep(1);
        }
        sendTask.Wait(TimeSpan.FromSeconds(5));
        int expectedSamples = frames * AudioConstants.FrameSamples;
        int sampleCount = sink.Samples.Count;
        (double leftRms, double rightRms, double rms) = Measure(sink.Samples);
        byte[] wav = sampleCount > 0 ? WavPcm16.EncodeToBytes(sink.Samples) : Array.Empty<byte>();
        int wavSamples = 0; double wavRms = 0;
        if (wav.Length > 0) (wavSamples, wavRms) = WavPcm16.Inspect(wav);
        JitterStats js = listener.Jitter;
        string reason = "";
        if (sendError is not null) reason += $"send error: {sendError.GetType().Name}: {sendError.Message}; ";
        // Real-time UDP pacing can add an Opus PLC frame (10 ms = 960 shorts) on an OS scheduling hiccup; the task requires ≈1 s of audio.
        if (Math.Abs(sampleCount - expectedSamples) > 5 * AudioConstants.FrameSamples) reason += $"sample count {sampleCount} outside {expectedSamples} +/- {5 * AudioConstants.FrameSamples} (≈1 s); ";
        if (listener.DecodedFrames < frames) reason += $"only {listener.DecodedFrames}/{frames} frames decoded; ";
        if (listener.AuthFailed != 0) reason += $"authentication failures={listener.AuthFailed}; ";
        if (rms <= 1000) reason += $"overall RMS {rms:F1} <= 1000; ";
        if (leftRms <= 500 || rightRms <= 500) reason += $"channel RMS too low (L={leftRms:F1}, R={rightRms:F1}); ";
        if (wavSamples != sampleCount || wavRms <= 1000) reason += $"WAV validation failed (wavSamples={wavSamples}, pcmSamples={sampleCount}, rms={wavRms:F1}); ";
        bool passed = reason.Length == 0;
        return new SelfTestResult(passed, sender.SentFrames, sender.SentBytes, listener.Datagrams, listener.Authenticated, listener.AuthFailed,
            listener.AudioPackets, frames, listener.DecodedFrames, listener.ConcealedFrames, sampleCount, rms, leftRms, rightRms,
            wav.Length, wavSamples, wavRms, js.TargetFrames, js.JitterMs, passed ? "" : reason.Trim());
    }

    private static (double LeftRms, double RightRms, double Rms) Measure(IReadOnlyList<short> pcm)
    {
        int pairs = pcm.Count / 2;
        if (pairs == 0) return (0, 0, 0);
        double left = 0, right = 0;
        for (int i = 0; i < pairs; i++)
        {
            double l = pcm[i * 2];
            double r = pcm[i * 2 + 1];
            left += l * l;
            right += r * r;
        }
        return (Math.Sqrt(left / pairs), Math.Sqrt(right / pairs), Math.Sqrt((left + right) / (pairs * 2)));
    }
}