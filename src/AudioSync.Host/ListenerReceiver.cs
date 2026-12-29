using System.Net;
using System.Net.Sockets;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;
using Concentus;

namespace AudioSync.Host;

/// <summary>UDP listener: authenticate/decrypt (receiver -> host roles), order via JitterBuffer, decode Opus (empty frame = PLC), write PCM to a sink.</summary>
public sealed class ListenerReceiver : IDisposable
{
    private readonly Socket _socket;
    private readonly MediaProtector _protector;
    private readonly JitterBuffer _jitter;
    private readonly IOpusDecoder _decoder;
    private readonly byte[] _recv = new byte[2048];
    private readonly short[] _pcm = new short[AudioConstants.FrameSamples];
    private bool _hasDecoded;
    private int _consecutivePlc;
    private const int MaxTrailingConcealmentFrames = 10; // 100 ms: stop endless PLC once the sender is gone and nothing is buffered

    public int Port { get; }
    public long Datagrams { get; private set; }
    public long Authenticated { get; private set; }
    public long AuthFailed { get; private set; }
    public long Ignored { get; private set; }
    public long AudioPackets { get; private set; }
    public long DecodedFrames { get; private set; }
    public long ConcealedFrames { get; private set; }
    public long OutputSamples { get; private set; }
    public JitterStats Jitter => _jitter.Stats;

    public ListenerReceiver(int port, byte[] secret, uint sessionId = AudioConstants.SessionId, JitterBufferOptions? jitterOptions = null)
    {
        _socket = new Socket(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
        _socket.Bind(new IPEndPoint(IPAddress.Any, port));
        _socket.ReceiveBufferSize = 1 << 20;
        Port = ((IPEndPoint)_socket.LocalEndPoint!).Port;
        _protector = MediaProtector.CreateFromSessionSecret(secret, sessionId, "receiver", "host");
        _jitter = new JitterBuffer(jitterOptions ?? new JitterBufferOptions(FrameDurationMs: AudioConstants.FrameDurationMs, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 3, Adaptive: true));
        _decoder = OpusCodecFactory.CreateDecoder(AudioConstants.SampleRate, AudioConstants.Channels);
    }

    /// <summary>Drains queued UDP datagrams, then pops all due playout frames. Returns number of frames written to the sink.</summary>
    public int PollOnce(DateTimeOffset now, IPcmSink sink)
    {
        int guard = 0;
        while (_socket.Available > 0 && guard++ < 512)
        {
            int received;
            try { received = _socket.Receive(_recv); } catch (SocketException) { break; }
            Datagrams++;
            if (!_protector.TryOpen(_recv.AsSpan(0, received), out MediaHeader header, out byte[] payload)) { AuthFailed++; continue; }
            Authenticated++;
            if (header.Type != PacketType.Audio || header.Codec != CodecId.Opus || header.Frame != FrameDuration.Ms10 || header.PayloadLength != payload.Length) { Ignored++; continue; }
            AudioPackets++;
            _jitter.Offer(header, payload, now);
        }
        return Pump(now, sink);
    }

    private int Pump(DateTimeOffset now, IPcmSink sink)
    {
        int frames = 0;
        while (true)
        {
            // There is no end-of-stream marker in the v1 media opcode. Avoid emitting concealment forever after a sender stops:
            // once the buffer is empty, cap consecutive PLC output and wait for new audio (a new packet restarts pumping).
            if (_consecutivePlc >= MaxTrailingConcealmentFrames && _jitter.Stats.BufferedFrames == 0) break;
            if (!_jitter.TryPop(now, out JitterFrame frame)) break;
            bool plc = frame.IsPlc || frame.Payload is null || frame.Payload.Length == 0;
            int samplesPerChannel;
            if (plc && !_hasDecoded)
            {
                Array.Clear(_pcm);
                samplesPerChannel = AudioConstants.SamplesPerChannel;
                ConcealedFrames++;
            }
            else
            {
                try
                {
                    ReadOnlySpan<byte> input = plc ? ReadOnlySpan<byte>.Empty : frame.Payload;
                    samplesPerChannel = _decoder.Decode(input, _pcm, AudioConstants.SamplesPerChannel, false);
                    _hasDecoded = true;
                    if (plc) ConcealedFrames++;
                }
                catch (Exception)
                {
                    Array.Clear(_pcm);
                    samplesPerChannel = AudioConstants.SamplesPerChannel;
                    ConcealedFrames++;
                }
            }
            int count = Math.Min(samplesPerChannel, AudioConstants.SamplesPerChannel) * AudioConstants.Channels;
            if (count > 0) sink.Write(_pcm, count);
            _consecutivePlc = plc ? _consecutivePlc + 1 : 0;
            OutputSamples += count;
            DecodedFrames++;
            frames++;
        }
        return frames;
    }

    public void Dispose()
    {
        _socket.Dispose();
        _protector.Dispose();
    }
}