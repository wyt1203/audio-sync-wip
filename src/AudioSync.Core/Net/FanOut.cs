using System.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

namespace AudioSync.Core.Net;

/// <summary>Per-receiver fan-out configuration: its own secret, session id, pipeline/stream ids and starting sequence.</summary>
public sealed class MediaFanOutTarget
{
    private readonly byte[] _secret;

    public MediaFanOutTarget(EndPoint endpoint, byte[] secret, uint sessionId, uint initialSequence = 0, string? name = null, ushort pipelineId = 1, ushort streamId = 1)
    {
        ArgumentNullException.ThrowIfNull(endpoint);
        ArgumentNullException.ThrowIfNull(secret);
        if (secret.Length < 16) throw new ArgumentException("Session secret must be at least 16 bytes.", nameof(secret));
        Endpoint = endpoint;
        _secret = secret.ToArray();
        SessionId = sessionId;
        InitialSequence = initialSequence;
        Name = name;
        PipelineId = pipelineId;
        StreamId = streamId;
    }

    public string? Name { get; }
    public EndPoint Endpoint { get; }
    public uint SessionId { get; }
    public uint InitialSequence { get; }
    public ushort PipelineId { get; }
    public ushort StreamId { get; }

    internal byte[] CopySecret() => _secret.ToArray();
}

public sealed record MediaFanOutTargetStats(
    string? Name, EndPoint Endpoint, uint SessionId, ushort PipelineId, ushort StreamId,
    uint NextSequence, long Sent, long Failed, long Bytes, string? LastError);

public readonly record struct MediaFanOutSendResult(int Targets, int Succeeded, int Failed, long Bytes);

/// <summary>
/// Encodes once, seals per target: the caller supplies an already encoded payload and a header template.
/// For every target MediaFanOut creates its own MediaProtector with the host -> receiver role keys,
/// stamps the target's session/pipeline/stream ids, allocates the target's independent sequence and derives
/// the 48 kHz timestamp as sequence * samples-per-frame, seals, then invokes the injected send callback.
/// A send/seal exception for one target is counted in that target's Failed/LastError and never stops other targets.
/// The sequence advances on every attempt, including a failed send (the receiver will observe a gap).
/// Thread-safe: each target has its own lock around sequence allocation, sealing and the send callback.
/// </summary>
public sealed class MediaFanOut : IDisposable
{
    private sealed class TargetState
    {
        public TargetState(MediaFanOutTarget definition, MediaProtector protector)
        {
            Definition = definition;
            Protector = protector;
            NextSequence = definition.InitialSequence;
        }

        public MediaFanOutTarget Definition { get; }
        public MediaProtector Protector { get; }
        public object Gate { get; } = new();
        public uint NextSequence;
        public long Sent;
        public long Failed;
        public long Bytes;
        public string? LastError;
    }

    private readonly TargetState[] _targets;
    private readonly Action<byte[], EndPoint> _send;
    private volatile bool _disposed;

    public MediaFanOut(IEnumerable<MediaFanOutTarget> targets, Action<byte[], EndPoint> send)
    {
        ArgumentNullException.ThrowIfNull(targets);
        ArgumentNullException.ThrowIfNull(send);
        List<MediaFanOutTarget> definitions = targets.ToList();
        if (definitions.Count == 0) throw new ArgumentException("At least one target is required.", nameof(targets));
        if (definitions.Any(t => t is null)) throw new ArgumentException("Targets must not contain null entries.", nameof(targets));
        _send = send;
        _targets = definitions.Select(t => new TargetState(t, MediaProtector.CreateFromSessionSecret(t.CopySecret(), t.SessionId, "host", "receiver"))).ToArray();
    }

    public int TargetCount => _targets.Length;

    /// <summary>Returns a thread-safe snapshot of the per-target counters.</summary>
    public IReadOnlyList<MediaFanOutTargetStats> GetStats()
    {
        MediaFanOutTargetStats[] stats = new MediaFanOutTargetStats[_targets.Length];
        for (int i = 0; i < _targets.Length; i++)
        {
            TargetState target = _targets[i];
            lock (target.Gate)
            {
                stats[i] = new MediaFanOutTargetStats(target.Definition.Name, target.Definition.Endpoint, target.Definition.SessionId,
                    target.Definition.PipelineId, target.Definition.StreamId, target.NextSequence, target.Sent, target.Failed, target.Bytes, target.LastError);
            }
        }
        return stats;
    }

    /// <summary>
    /// Seals the same payload separately for every target. Only the header template's Type, Flags, Codec and Frame are used;
    /// PayloadLength, SessionId, PipelineId, StreamId, Sequence and Timestamp are set per target.
    /// </summary>
    public MediaFanOutSendResult Send(in MediaHeader headerTemplate, ReadOnlySpan<byte> payload)
    {
        if (_disposed) throw new ObjectDisposedException(nameof(MediaFanOut));
        if (payload.Length > MediaHeader.MaxPayloadLength)
            throw new ArgumentOutOfRangeException(nameof(payload), $"Payload exceeds the {MediaHeader.MaxPayloadLength}-byte media limit.");
        uint samplesPerFrame = (uint)Math.Round(headerTemplate.Frame.ToMilliseconds() * 48.0, MidpointRounding.AwayFromZero); // 48 kHz mono-equivalent samples per ms
        int succeeded = 0, failed = 0;
        long bytes = 0;
        foreach (TargetState target in _targets)
        {
            lock (target.Gate)
            {
                if (_disposed) throw new ObjectDisposedException(nameof(MediaFanOut));
                uint sequence = target.NextSequence;
                target.NextSequence = unchecked(sequence + 1);
                uint timestamp = unchecked(sequence * samplesPerFrame);
                MediaHeader header = new(headerTemplate.Type, headerTemplate.Flags, headerTemplate.Codec, headerTemplate.Frame,
                    (ushort)payload.Length, target.Definition.SessionId, target.Definition.PipelineId, target.Definition.StreamId,
                    sequence, timestamp);
                try
                {
                    byte[] datagram = target.Protector.Seal(header, payload);
                    _send(datagram, target.Definition.Endpoint);
                    target.Sent++;
                    target.Bytes += datagram.Length;
                    target.LastError = null;
                    bytes += datagram.Length;
                    succeeded++;
                }
                catch (Exception ex)
                {
                    target.Failed++;
                    target.LastError = ex.GetType().Name + ": " + ex.Message;
                    failed++;
                }
            }
        }
        return new MediaFanOutSendResult(_targets.Length, succeeded, failed, bytes);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        foreach (TargetState target in _targets)
        {
            lock (target.Gate)
            {
                try { target.Protector.Dispose(); } catch { }
            }
        }
    }
}