using System.Net;
using System.Net.Sockets;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

namespace AudioSync.Host;

/// <summary>Encodes 10 ms stereo 48 kHz PCM frames to Opus, seals them with MediaProtector (host -> receiver) and sends over UDP.</summary>
public sealed class HostSender : IDisposable
{
    private readonly Socket _socket;
    private readonly IPEndPoint _destination;
    private readonly MediaProtector _protector;
    private readonly OpusFrameCodec _codec;
    private readonly uint _sessionId;
    private uint _sequence;

    public long SentFrames { get; private set; }
    public long SentBytes { get; private set; }
    public uint NextSequence => _sequence;

    public HostSender(IPEndPoint destination, byte[] secret, uint sessionId = AudioConstants.SessionId, int bitrate = AudioConstants.DefaultBitrate)
    {
        _destination = destination ?? throw new ArgumentNullException(nameof(destination));
        _sessionId = sessionId;
        _protector = MediaProtector.CreateFromSessionSecret(secret, sessionId, "host", "receiver");
        _codec = new OpusFrameCodec(bitrate);
        _socket = new Socket(destination.AddressFamily, SocketType.Dgram, ProtocolType.Udp);
    }

    /// <summary>Sends one 10 ms frame (960 interleaved stereo samples). Returns the Opus payload size in bytes.</summary>
    public int SendFrame(ReadOnlySpan<short> pcmFrame)
    {
        byte[] payload = _codec.Encode(pcmFrame);
        uint sequence = _sequence++;
        MediaHeader header = MediaHeaderFactory.CreateAudioHeader(sequence, payload.Length, _sessionId);
        byte[] datagram = _protector.Seal(header, payload);
        _socket.SendTo(datagram, _destination);
        SentFrames++;
        SentBytes += datagram.Length;
        return payload.Length;
    }

    public void Dispose()
    {
        _socket.Dispose();
        _protector.Dispose();
    }
}