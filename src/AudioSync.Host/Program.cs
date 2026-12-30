using System.Diagnostics;
using System.Globalization;
using System.Net;
using System.Net.Sockets;
using AudioSync.Core.Net;

namespace AudioSync.Host;

public static class Program
{
    public static int Main(string[] args) => Cli.Run(args);
}

internal sealed class CliException(string message) : Exception(message);

internal static class Cli
{
    private static readonly HashSet<string> BooleanFlags = new(StringComparer.Ordinal) { "--help", "--loopback", "--device", "--fast" };

    public static int Run(string[] args)
    {
        try
        {
            if (args.Length == 0 || args[0] is "-h" or "--help" or "help") { PrintHelp(); return 0; }
            string command = args[0];
            Dictionary<string, string> options = ParseOptions(args, 1);
            if (options.ContainsKey("--help")) { PrintHelp(); return 0; }
            if (command is "selftest" or "--selftest") return RunSelfTest(options);
            return command switch
            {
                "host" => RunHost(options),
                "listener" => RunListener(options),
                _ => throw new CliException($"unknown command '{command}'. Run with --help for usage."),
            };
        }
        catch (CliException ex) { Console.Error.WriteLine("error: " + ex.Message); return 2; }
        catch (Exception ex) { Console.Error.WriteLine($"error: {ex.GetType().Name}: {ex.Message}"); return 1; }
    }

    private static Dictionary<string, string> ParseOptions(string[] args, int start)
    {
        Dictionary<string, string> result = new(StringComparer.Ordinal);
        for (int i = start; i < args.Length; i++)
        {
            string arg = args[i];
            if (!arg.StartsWith("--", StringComparison.Ordinal)) throw new CliException($"unexpected argument '{arg}'");
            int equals = arg.IndexOf('=');
            if (equals > 0)
            {
                AddOption(result, arg[..equals], arg[(equals + 1)..]);
            }
            else if (BooleanFlags.Contains(arg))
            {
                result[arg] = "true";
            }
            else
            {
                if (i + 1 >= args.Length || args[i + 1].StartsWith("--", StringComparison.Ordinal)) throw new CliException($"missing value for {arg}");
                AddOption(result, arg, args[++i]);
            }
        }
        return result;
    }

    private static void AddOption(Dictionary<string, string> options, string key, string value)
    {
        // --to may be repeated (and each occurrence may itself be a comma-separated list) to fan out to several receivers.
        if (key == "--to" && options.TryGetValue(key, out string? existing)) options[key] = existing + "," + value;
        else options[key] = value;
    }

    private static string GetPassphrase(Dictionary<string, string> options)
    {
        if (options.TryGetValue("--passphrase", out string? passphrase)) return passphrase;
        Console.WriteLine("note: --passphrase not specified; using the built-in demo passphrase. Do not use this default in production.");
        return AudioConstants.DefaultPassphrase;
    }

    private static CancellationTokenSource CreateCancellation(Dictionary<string, string> options)
    {
        CancellationTokenSource cts = new();
        Console.CancelKeyPress += (_, e) => { e.Cancel = true; cts.Cancel(); };
        if (options.TryGetValue("--seconds", out string? text))
        {
            if (!double.TryParse(text, NumberStyles.Float, CultureInfo.InvariantCulture, out double seconds) || seconds <= 0 || seconds > 86400)
                throw new CliException("--seconds must be a positive number");
            cts.CancelAfter(TimeSpan.FromSeconds(seconds));
        }
        return cts;
    }

    private static int RunHost(Dictionary<string, string> options)
    {
        string passphrase = GetPassphrase(options);
        if (!options.TryGetValue("--to", out string? to)) throw new CliException("host requires --to <host:port>[,<host:port>...] (the option may also be repeated)");
        List<IPEndPoint> endpoints = to.Split(',', StringSplitOptions.RemoveEmptyEntries | StringSplitOptions.TrimEntries).Select(ResolveEndpoint).ToList();
        if (endpoints.Count == 0) throw new CliException("host requires at least one --to <host:port>");
        if (endpoints.Count > 64) throw new CliException("at most 64 receivers are supported by this reference host");
        bool useWav = options.ContainsKey("--wav");
        bool useLoopback = options.ContainsKey("--loopback");
        if (useWav && useLoopback) throw new CliException("choose either --wav or --loopback, not both");
        if (!useWav && !useLoopback) useLoopback = true;
        int bitrate = AudioConstants.DefaultBitrate;
        if (options.TryGetValue("--bitrate", out string? bitrateText) && (!int.TryParse(bitrateText, out bitrate) || bitrate < 6000 || bitrate > 510000))
            throw new CliException("--bitrate must be 6000..510000 bps");
        byte[] secret = KeyDerivation.DeriveSecret(passphrase);
        List<MediaFanOutTarget> targets = endpoints.Select((endpoint, index) =>
            new MediaFanOutTarget(endpoint, secret, AudioConstants.SessionId, initialSequence: 0, name: $"receiver-{index + 1}")).ToList();
        using CancellationTokenSource cts = CreateCancellation(options);
        using IPcmFrameSource source = useWav ? new WavPcm16FrameSource(options["--wav"]) : new LoopbackFrameSource();
        using HostSender sender = new(targets, bitrate);
        Console.WriteLine($"host: {source.Description} -> {targets.Count} receiver(s) [{string.Join(", ", endpoints.Select(e => $"udp://{e}"))}] | 48 kHz stereo Opus 10 ms ({(ushort)480} samples/ch) | AES-256-GCM | session=0x{AudioConstants.SessionId:X8} roles=host->receiver");
        try
        {
            if (useWav)
            {
                Stopwatch pacing = Stopwatch.StartNew();
                long frameIndex = 0;
                while (!cts.IsCancellationRequested && source.TryReadFrame(cts.Token, out short[] frame))
                {
                    sender.SendFrame(frame);
                    frameIndex++;
                    Pacing.PreciseDelay(pacing, frameIndex * AudioConstants.FrameDurationMs);
                }
            }
            else
            {
                while (!cts.IsCancellationRequested) sender.SendFrame(source.TryReadFrame(cts.Token, out short[] frame) ? frame : throw new InvalidOperationException("frame source returned no frame"));
            }
        }
        catch (OperationCanceledException) { }
        Console.WriteLine($"host: sent_frames={sender.SentFrames} sent_bytes={sender.SentBytes} failed_sends={sender.FailedSends} targets={sender.TargetCount} session=0x{AudioConstants.SessionId:X8}");
        foreach (MediaFanOutTargetStats stat in sender.Targets)
        {
            string error = stat.LastError is null ? "" : $" last_error={stat.LastError}";
            Console.WriteLine($"host: target name={stat.Name} endpoint={stat.Endpoint} session=0x{stat.SessionId:X8} pipeline={stat.PipelineId} stream={stat.StreamId} next_seq={stat.NextSequence} sent={stat.Sent} failed={stat.Failed} bytes={stat.Bytes}{error}");
        }
        return 0;
    }

    private static int RunListener(Dictionary<string, string> options)
    {
        string passphrase = GetPassphrase(options);
        int port = 29160;
        if (options.TryGetValue("--port", out string? portText) && (!int.TryParse(portText, out port) || port < 0 || port > 65535))
            throw new CliException("--port must be 0..65535");
        bool writeWav = options.ContainsKey("--out-wav");
        bool useDevice = options.ContainsKey("--device");
        if (writeWav && useDevice) throw new CliException("choose either --out-wav or --device, not both");
        if (!writeWav && !useDevice) useDevice = true;
        byte[] secret = KeyDerivation.DeriveSecret(passphrase);
        using CancellationTokenSource cts = CreateCancellation(options);
        using IPcmSink sink = writeWav ? new WaveFileSink(options["--out-wav"]) : new WaveOutDeviceSink();
        using ListenerReceiver receiver = new(port, secret);
        Console.WriteLine($"listener: udp://0.0.0.0:{receiver.Port} -> {sink.Description} | 48 kHz stereo Opus 10 ms | AES-256-GCM | session=0x{AudioConstants.SessionId:X8} roles=receiver->host");
        Stopwatch elapsed = Stopwatch.StartNew();
        double nextReport = 1.0;
        while (!cts.IsCancellationRequested)
        {
            int frames = receiver.PollOnce(DateTimeOffset.UtcNow, sink);
            if (frames == 0) Thread.Sleep(1);
            if (elapsed.Elapsed.TotalSeconds >= nextReport)
            {
                PrintListenerStats(receiver, "listener");
                nextReport = elapsed.Elapsed.TotalSeconds + 1.0;
            }
        }
        PrintListenerStats(receiver, "listener");
        return 0;
    }

    private static int RunSelfTest(Dictionary<string, string> options)
    {
        int frames = 100;
        if (options.TryGetValue("--frames", out string? framesText) && (!int.TryParse(framesText, out frames) || frames < 10 || frames > 1200))
            throw new CliException("--frames must be 10..1200");
        Console.WriteLine($"selftest: {frames} x 10 ms 48 kHz stereo 440 Hz sine -> Concentus Opus -> MediaProtector AES-GCM -> real UDP loopback -> JitterBuffer -> Opus decode/PLC -> PCM/WAV validation");
        SelfTestResult r = SelfTestRunner.Run(frames);
        Console.WriteLine($"selftest: sent_frames={r.SentFrames} sent_bytes={r.SentBytes} datagrams={r.Datagrams} authenticated={r.Authenticated} auth_failed={r.AuthFailed} audio_packets={r.AudioPackets} decoded_frames={r.DecodedFrames} plc_frames={r.ConcealedFrames} samples_interleaved={r.SampleCount} per_channel_samples={r.SampleCount / 2} duration_s={r.SampleCount / (double)AudioConstants.Channels / AudioConstants.SampleRate:F3} rms={r.Rms:F1} left_rms={r.LeftRms:F1} right_rms={r.RightRms:F1} jitter_target_frames={r.JitterTargetFrames} jitter_ms={r.JitterMs:F2} wav_bytes={r.WavBytes} wav_samples={r.WavSampleCount} wav_rms={r.WavRms:F1}");
        Console.WriteLine(r.Passed ? "selftest: PASS (exit 0)" : "selftest: FAIL - " + r.FailureReason + " (exit 1)");
        return r.Passed ? 0 : 1;
    }

    private static void PrintListenerStats(ListenerReceiver receiver, string prefix)
    {
        JitterStats j = receiver.Jitter;
        Console.WriteLine($"{prefix}: datagrams={receiver.Datagrams} authenticated={receiver.Authenticated} auth_failed={receiver.AuthFailed} ignored={receiver.Ignored} audio_packets={receiver.AudioPackets} decoded_frames={receiver.DecodedFrames} plc_frames={receiver.ConcealedFrames} samples={receiver.OutputSamples} jitter_target_frames={j.TargetFrames} jitter_ms={j.JitterMs:F2} buffered={j.BufferedFrames}");
    }

    private static IPEndPoint ResolveEndpoint(string value)
    {
        int colon = value.LastIndexOf(':');
        if (colon <= 0 || colon == value.Length - 1) throw new CliException("--to must be <host:port>");
        string host = value[..colon].Trim('[', ']');
        if (!int.TryParse(value[(colon + 1)..], out int port) || port < 1 || port > 65535) throw new CliException("--to port must be 1..65535");
        IPAddress[] addresses = IPAddress.TryParse(host, out IPAddress? literal) ? new[] { literal } : Dns.GetHostAddresses(host);
        IPAddress address = addresses.FirstOrDefault(a => a.AddressFamily == AddressFamily.InterNetwork) ?? addresses.FirstOrDefault() ?? throw new CliException($"could not resolve host '{host}'");
        return new IPEndPoint(address, port);
    }

    private static void PrintHelp()
    {
        Console.WriteLine("audiosync-host — AudioSync 1.0 host/listener reference audio path (48 kHz stereo, Opus 10 ms, AES-GCM over UDP)");
        Console.WriteLine();
        Console.WriteLine("Usage:");
        Console.WriteLine("  audiosync-host host --passphrase <pass> [--wav <in.wav> | --loopback] --to <host:port>[,<host:port>...] [--bitrate <bps>] [--seconds <n>]");
        Console.WriteLine("  audiosync-host listener --passphrase <pass> [--port 29160] [--out-wav <out.wav> | --device] [--seconds <n>]");
        Console.WriteLine("  audiosync-host selftest [--frames 100]");
        Console.WriteLine();
        Console.WriteLine("host:     --wav requires stereo 48 kHz 16-bit PCM WAV (partial final frame is padded); --loopback uses Windows WASAPI loopback of the default playback device (resampled to 48 kHz stereo 16-bit).");
        Console.WriteLine("          Multiple receivers: comma-separated --to list and/or repeated --to; each frame is Opus-encoded once and sealed separately per receiver (own MediaProtector, sequence, timestamp, counters).");
        Console.WriteLine("          Quoting frames are sent at real-time 10 ms pacing; --seconds gives an automatic graceful stop; Ctrl+C stops both commands.");
        Console.WriteLine("listener: defaults to --port 29160 and --device (Windows waveOut); use --out-wav to write a 48 kHz stereo 16-bit WAV. --device requires Windows.");
        Console.WriteLine("keys:     SHA-256(UTF-8 passphrase) = 32-byte session secret; host roles host->receiver, listener roles receiver->host; session id fixed 0x4153594E (\"ASYN\").");
        Console.WriteLine("selftest: 440 Hz stereo sine -> Opus -> AES-GCM -> real UDP loopback -> JitterBuffer -> decode/PLC -> PCM + in-memory WAV validation; exit 0 on PASS.");
        Console.WriteLine();
        Console.WriteLine("Examples:");
        Console.WriteLine("  audiosync-host listener --passphrase secret --port 29160 --out-wav received.wav");
        Console.WriteLine("  audiosync-host host --passphrase secret --wav test48k.wav --to 127.0.0.1:29160");
        Console.WriteLine("  audiosync-host host --passphrase secret --wav test48k.wav --to 127.0.0.1:29161,127.0.0.1:29162 --to 127.0.0.1:29163");
        Console.WriteLine("  audiosync-host selftest");
    }
}
