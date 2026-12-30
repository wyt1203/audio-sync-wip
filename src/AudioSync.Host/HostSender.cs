using System.Net;
using System.Net.Sockets;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;

namespace AudioSync.Host;

/// <summary>
/// Encodes each 10 ms stereo 48 kHz PCM frame to Opus once, then seals/sends it to every configured receiver through
/// MediaFanOut (independent MediaProtector, sequence and statistics per target).
/// </summary>
public sealed class HostSender : IDisposable
{
    private readonly OpusFrameCodec _codec;
    private readonly MediaFanOut _fanOut;
    private readonly Dictionary<AddressFamily, Socket> _sockets;
    private bool _disposed;

    public long SentFrames { get; private set; }
    public long SentBytes { get; private set; }
    public long FailedSends { get; private set; }
    public int TargetCount { get; }
    public IReadOnlyList<MediaFanOutTargetStats> Targets => _fanOut.GetStats();

    public HostSender(IPEndPoint destination, byte[] secret, uint sessionId = AudioConstants.SessionId, int bitrate = AudioConstants.DefaultBitrate)
        : this(new[] { new MediaFanOutTarget(destination, secret, sessionId) }, bitrate)
    {
    }

    public HostSender(IEnumerable<MediaFanOutTarget> targets, int bitrate = AudioConstants.DefaultBitrate)
    {
        ArgumentNullException.ThrowIfNull(targets);
        List<MediaFanOutTarget> list = targets.ToList();
        if (list.Count == 0) throw new ArgumentException("At least one target is required.", nameof(targets));
        _sockets = new Dictionary<AddressFamily, Socket>();
        foreach (MediaFanOutTarget target in list)
        {
            if (!_sockets.ContainsKey(target.Endpoint.AddressFamily))
                _sockets[target.Endpoint.AddressFamily] = new Socket(target.Endpoint.AddressFamily, SocketType.Dgram, ProtocolType.Udp);
        }
        try
        {
            _fanOut = new MediaFanOut(list, SendDatagram);
            _codec = new OpusFrameCodec(bitrate);
            TargetCount = list.Count;
        }
        catch
        {
            foreach (Socket socket in _sockets.Values) socket.Dispose();
            throw;
        }
    }

    private void SendDatagram(byte[] datagram, EndPoint destination)
    {
        if (!_sockets.TryGetValue(destination.AddressFamily, out Socket? socket))
            throw new NotSupportedException($"No UDP socket for address family {destination.AddressFamily}.");
        socket.SendTo(datagram, destination);
    }

    /// <summary>Encodes one 10 ms frame once and fans it out to all receivers. Returns the Opus payload size in bytes.</summary>
    public int SendFrame(ReadOnlySpan<short> pcmFrame)
    {
        byte[] payload = _codec.Encode(pcmFrame);
        MediaHeader template = new(PacketType.Audio, MediaFlags.None, CodecId.Opus, FrameDuration.Ms10, (ushort)payload.Length, 0, 0, 0, 0, 0);
        MediaFanOutSendResult result = _fanOut.Send(template, payload);
        SentFrames++;
        SentBytes += result.Bytes;
        FailedSends += result.Failed;
        return payload.Length;
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _fanOut.Dispose();
        foreach (Socket socket in _sockets.Values) socket.Dispose();
    }
}