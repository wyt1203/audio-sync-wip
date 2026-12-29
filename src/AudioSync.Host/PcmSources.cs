using NAudio.Wave;
using NAudio.Wave.SampleProviders;
#pragma warning disable CS0618, CA1416 // WasapiLoopbackCapture is the NAudio API requested for this reference host; legacy waveOut kept for --device.

namespace AudioSync.Host;

public interface IPcmFrameSource : IDisposable
{
    string Description { get; }
    /// <summary>Returns one 10 ms 48 kHz stereo 16-bit frame. Returns false at EOF (file); blocks for live sources.</summary>
    bool TryReadFrame(CancellationToken cancellationToken, out short[] frame);
}

/// <summary>Reads a stereo 48 kHz 16-bit PCM WAV file as 10 ms frames (partial final frame padded with silence).</summary>
public sealed class WavPcm16FrameSource : IPcmFrameSource
{
    private readonly WaveFileReader _reader;
    private readonly byte[] _bytes = new byte[AudioConstants.FrameBytes];

    public WavPcm16FrameSource(string path)
    {
        WaveFileReader reader = new(path);
        WaveFormat f = reader.WaveFormat;
        if (f.Encoding != WaveFormatEncoding.Pcm || f.SampleRate != AudioConstants.SampleRate || f.BitsPerSample != 16 || f.Channels != AudioConstants.Channels)
        {
            reader.Dispose();
            throw new InvalidDataException($"WAV must be 48 kHz / 16-bit / stereo PCM (got {f.SampleRate} Hz, {f.BitsPerSample}-bit, {f.Channels} ch, {f.Encoding}). Convert e.g. ffmpeg -i in.wav -ar 48000 -ac 2 -sample_fmt s16 out.wav");
        }
        _reader = reader;
    }

    public string Description => "wav:" + _reader.WaveFormat.SampleRate + "Hz/" + _reader.WaveFormat.BitsPerSample + "bit/" + _reader.WaveFormat.Channels + "ch";

    public bool TryReadFrame(CancellationToken cancellationToken, out short[] frame)
    {
        cancellationToken.ThrowIfCancellationRequested();
        int total = 0;
        while (total < _bytes.Length)
        {
            int read = _reader.Read(_bytes, total, _bytes.Length - total);
            if (read <= 0) break;
            total += read;
        }
        if (total == 0) { frame = Array.Empty<short>(); return false; }
        frame = new short[AudioConstants.FrameSamples];
        Buffer.BlockCopy(_bytes, 0, frame, 0, total); // remaining samples stay zero (silence padding)
        return true;
    }

    public void Dispose() => _reader.Dispose();
}

/// <summary>Windows WASAPI loopback capture of the default playback device, converted/resampled to 48 kHz stereo 16-bit.</summary>
public sealed class LoopbackFrameSource : IPcmFrameSource
{
    private readonly WasapiLoopbackCapture _capture;
    private readonly BufferedWaveProvider _buffered;
    private readonly ISampleProvider _samples;
    private readonly float[] _floats = new float[AudioConstants.FrameSamples];
    private int _floatCount;
    private bool _started;

    public LoopbackFrameSource()
    {
        if (!OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("--loopback requires Windows (WASAPI). Use --wav on other systems.");
        _capture = new WasapiLoopbackCapture();
        _buffered = new BufferedWaveProvider(_capture.WaveFormat, TimeSpan.FromSeconds(2))
        {
            DiscardOnBufferOverflow = true,
            ReadFully = false,
        };
        _capture.DataAvailable += (_, e) =>
        {
            if (e.BytesRecorded <= 0) return;
            try { _buffered.AddSamples(e.Buffer, 0, e.BytesRecorded); } catch (InvalidOperationException) { }
        };
        ISampleProvider samples = CreateFloatSampleProvider(_buffered);
        if (samples.WaveFormat.SampleRate != AudioConstants.SampleRate) samples = new WdlResamplingSampleProvider(samples, AudioConstants.SampleRate);
        if (samples.WaveFormat.Channels == 1) samples = new MonoToStereoSampleProvider(samples);
        else if (samples.WaveFormat.Channels != AudioConstants.Channels) throw new NotSupportedException($"Loopback capture has {samples.WaveFormat.Channels} channels; configure the default playback device for stereo (2 ch).");
        _samples = samples;
    }

    public string Description => "wasapi-loopback:" + _capture.WaveFormat.SampleRate + "Hz/" + _capture.WaveFormat.Channels + "ch -> 48kHz/16bit/2ch";

    public bool TryReadFrame(CancellationToken cancellationToken, out short[] frame)
    {
        if (!_started) { _capture.StartRecording(); _started = true; }
        while (true)
        {
            cancellationToken.ThrowIfCancellationRequested();
            int read = _samples.Read(_floats.AsSpan(_floatCount, AudioConstants.FrameSamples - _floatCount));
            _floatCount += read;
            if (_floatCount >= AudioConstants.FrameSamples)
            {
                frame = new short[AudioConstants.FrameSamples];
                for (int i = 0; i < AudioConstants.FrameSamples; i++)
                    frame[i] = (short)Math.Clamp((int)Math.Round(_floats[i] * 32767f), short.MinValue, short.MaxValue);
                _floatCount = 0;
                return true;
            }
            Thread.Sleep(2);
        }
    }

    public void Dispose()
    {
        try { _capture.StopRecording(); } catch { }
        _capture.Dispose();
    }

    private static ISampleProvider CreateFloatSampleProvider(IWaveProvider provider)
    {
        WaveFormat format = provider.WaveFormat;
        Guid subFormat = format is WaveFormatExtensible extensible ? extensible.SubFormat : Guid.Empty;
        bool isFloat = format.Encoding == WaveFormatEncoding.IeeeFloat || subFormat == new Guid("00000003-0000-0010-8000-00aa00389b71");
        bool isPcm = format.Encoding == WaveFormatEncoding.Pcm || subFormat == new Guid("00000001-0000-0010-8000-00aa00389b71");
        if (isFloat && format.BitsPerSample == 32) return new WaveToSampleProvider(provider);
        if (isPcm)
        {
            return format.BitsPerSample switch
            {
                16 => new Pcm16BitToSampleProvider(provider),
                24 => new Pcm24BitToSampleProvider(provider),
                32 => new Pcm32BitToSampleProvider(provider),
                _ => throw new NotSupportedException($"Unsupported WASAPI loopback PCM depth: {format.BitsPerSample}-bit. Configure the playback device for 16/24/32-bit."),
            };
        }
        throw new NotSupportedException($"Unsupported WASAPI loopback capture format: {format}. Configure the default playback device to 32-bit float or PCM 16/24/32-bit; only mono/stereo is supported.");
    }
}

public interface IPcmSink : IDisposable
{
    string Description { get; }
    void Write(short[] samples, int count); // interleaved shorts, count = samples used
}

public sealed class MemoryPcmSink : IPcmSink
{
    public List<short> Samples { get; } = new();
    public int FramesWritten { get; private set; }
    public string Description => "memory";
    public void Write(short[] samples, int count)
    {
        for (int i = 0; i < count; i++) Samples.Add(samples[i]);
        FramesWritten++;
    }
    public void Dispose() { }
}

public sealed class WaveFileSink : IPcmSink
{
    private readonly WaveFileWriter _writer;
    private readonly byte[] _bytes = new byte[AudioConstants.FrameBytes];
    private readonly string _path;

    public WaveFileSink(string path)
    {
        _path = path;
        _writer = new WaveFileWriter(path, new WaveFormat(AudioConstants.SampleRate, 16, AudioConstants.Channels));
    }

    public string Description => "wav:" + _path;

    public void Write(short[] samples, int count)
    {
        Buffer.BlockCopy(samples, 0, _bytes, 0, count * sizeof(short));
        _writer.Write(_bytes, 0, count * sizeof(short));
    }

    public void Dispose() => _writer.Dispose();
}

public sealed class WaveOutDeviceSink : IPcmSink
{
    private readonly BufferedWaveProvider _buffered;
    private readonly WaveOut _device;
    private readonly byte[] _bytes = new byte[AudioConstants.FrameBytes];

    public WaveOutDeviceSink()
    {
        if (!OperatingSystem.IsWindows()) throw new PlatformNotSupportedException("--device requires Windows audio output (waveOut). Use --out-wav on other systems.");
        _buffered = new BufferedWaveProvider(new WaveFormat(AudioConstants.SampleRate, 16, AudioConstants.Channels), TimeSpan.FromMilliseconds(500))
        {
            DiscardOnBufferOverflow = true,
        };
        _device = new WaveOut();
        _device.Init(_buffered);
        _device.Play();
    }

    public string Description => "windows-waveOut-device";

    public void Write(short[] samples, int count)
    {
        Buffer.BlockCopy(samples, 0, _bytes, 0, count * sizeof(short));
        _buffered.AddSamples(_bytes, 0, count * sizeof(short));
    }

    public void Dispose()
    {
        try { _device.Stop(); } catch { }
        _device.Dispose();
    }
}

public static class WavPcm16
{
    public static byte[] EncodeToBytes(IReadOnlyList<short> samples)
    {
        using MemoryStream ms = new();
        using (WaveFileWriter writer = new(ms, new WaveFormat(AudioConstants.SampleRate, 16, AudioConstants.Channels)))
        {
            byte[] buffer = new byte[Math.Max(2, samples.Count * sizeof(short))];
            for (int i = 0; i < samples.Count; i++) { buffer[i * 2] = (byte)(samples[i] & 0xFF); buffer[i * 2 + 1] = (byte)((samples[i] >> 8) & 0xFF); }
            writer.Write(buffer, 0, samples.Count * sizeof(short));
        }
        return ms.ToArray();
    }

    public static (int SampleCount, double Rms) Inspect(byte[] wavBytes)
    {
        using MemoryStream ms = new(wavBytes);
        using WaveFileReader reader = new(ms);
        WaveFormat f = reader.WaveFormat;
        if (f.Encoding != WaveFormatEncoding.Pcm || f.SampleRate != AudioConstants.SampleRate || f.BitsPerSample != 16 || f.Channels != AudioConstants.Channels)
            throw new InvalidDataException($"Unexpected WAV format after selftest: {f.SampleRate} Hz/{f.BitsPerSample}-bit/{f.Channels}ch/{f.Encoding}");
        using MemoryStream pcm = new();
        reader.CopyTo(pcm);
        byte[] bytes = pcm.ToArray();
        int count = bytes.Length / 2;
        double sum = 0;
        for (int i = 0; i < count; i++) { short s = (short)(bytes[i * 2] | (bytes[i * 2 + 1] << 8)); sum += (double)s * s; }
        double rms = count == 0 ? 0 : Math.Sqrt(sum / count);
        return (count, rms);
    }
}
