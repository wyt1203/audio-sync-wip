using AudioSync.Core.Protocol;

namespace AudioSync.Core.Net;

public readonly record struct JitterBufferOptions(
    int FrameDurationMs = 10,
    int MinTargetFrames = 2,
    int MaxTargetFrames = 12,
    int InitialTargetFrames = 3,
    bool Adaptive = true)
{
    public void Validate()
    {
        if (FrameDurationMs <= 0) throw new ArgumentOutOfRangeException(nameof(FrameDurationMs));
        if (MinTargetFrames < 1) throw new ArgumentOutOfRangeException(nameof(MinTargetFrames));
        if (MaxTargetFrames < MinTargetFrames) throw new ArgumentOutOfRangeException(nameof(MaxTargetFrames));
        if (InitialTargetFrames < MinTargetFrames || InitialTargetFrames > MaxTargetFrames) throw new ArgumentOutOfRangeException(nameof(InitialTargetFrames));
    }
}

public readonly record struct JitterFrame(uint Sequence, uint Timestamp, byte[]? Payload, bool IsPlc, bool IsRetransmit, MediaFlags Flags)
{
    public bool IsLost => IsPlc;
}

public readonly record struct JitterStats(long Received, long Duplicates, long LateDropped, long PlcFrames, long Emitted, int TargetFrames, double JitterMs, int BufferedFrames);

/// <summary>
/// Adaptive ordered playout buffer with packet-loss concealment markers and NACK hints.
/// Time is injected by callers (DateTimeOffset) so behavior is fully testable.
/// </summary>
public sealed class JitterBuffer
{
    private readonly struct Entry
    {
        public readonly byte[] Payload;
        public readonly uint Timestamp;
        public readonly MediaFlags Flags;
        public readonly DateTimeOffset Arrival;
        public Entry(byte[] payload, uint timestamp, MediaFlags flags, DateTimeOffset arrival) { Payload = payload; Timestamp = timestamp; Flags = flags; Arrival = arrival; }
    }

    private readonly JitterBufferOptions _options;
    private readonly Dictionary<uint, Entry> _buffer = new();
    private bool _started;
    private uint _nextSequence;
    private uint _startSequence;
    private DateTimeOffset _startTime;
    private long _received, _duplicates, _lateDropped, _plcFrames, _emitted;
    private double _jitterMs;
    private DateTimeOffset _lastArrival;
    private uint _lastSequence;
    private bool _haveLast;
    private int _targetFrames;

    public JitterBuffer(JitterBufferOptions? options = null)
    {
        _options = options ?? new JitterBufferOptions();
        _options.Validate();
        _targetFrames = _options.InitialTargetFrames;
    }

    public int TargetFrames => _targetFrames;
    public double JitterMs => _jitterMs;
    public bool IsStarted => _started;
    public JitterStats Stats => new(_received, _duplicates, _lateDropped, _plcFrames, _emitted, _targetFrames, _jitterMs, _buffer.Count);

    private static bool IsBefore(uint a, uint b) => unchecked((int)(a - b)) < 0;
    private static int SequenceDiff(uint a, uint b) => unchecked((int)(a - b));

    /// <summary>Adds a received audio packet. Returns false for duplicates, late packets or non-audio types.</summary>
    public bool Offer(in MediaHeader header, byte[] payload, DateTimeOffset arrival)
    {
        ArgumentNullException.ThrowIfNull(payload);
        if (payload.Length != header.PayloadLength) throw new ArgumentException("Payload length does not match header.", nameof(payload));
        if (header.Type != PacketType.Audio) return false;
        if (_started && IsBefore(header.Sequence, _nextSequence)) { _lateDropped++; return false; }
        if (_buffer.ContainsKey(header.Sequence)) { _duplicates++; return false; }
        _buffer[header.Sequence] = new Entry(payload, header.Timestamp, header.Flags, arrival);
        _received++;
        UpdateJitter(header, arrival);
        if (!_started) TryStart(arrival);
        return true;
    }

    private void UpdateJitter(in MediaHeader header, DateTimeOffset arrival)
    {
        if (!_options.Adaptive) return;
        if (_haveLast)
        {
            double arrivalDeltaMs = (arrival - _lastArrival).TotalMilliseconds;
            double mediaDeltaMs = SequenceDiff(header.Sequence, _lastSequence) * _options.FrameDurationMs;
            double sample = Math.Abs(arrivalDeltaMs - mediaDeltaMs);
            _jitterMs += (sample - _jitterMs) / 16.0;
            int desired = (int)Math.Ceiling((2.0 * _jitterMs + _options.FrameDurationMs) / _options.FrameDurationMs);
            desired = Math.Clamp(desired, _options.MinTargetFrames, _options.MaxTargetFrames);
            if (desired > _targetFrames) _targetFrames = Math.Min(desired, _targetFrames + 2);
            else if (desired < _targetFrames - 1) _targetFrames--;
        }
        _haveLast = true;
        _lastArrival = arrival;
        _lastSequence = header.Sequence;
    }

    private void TryStart(DateTimeOffset now)
    {
        if (_buffer.Count == 0) return;
        uint minSequence = uint.MaxValue;
        DateTimeOffset oldestArrival = default;
        foreach (KeyValuePair<uint, Entry> pair in _buffer)
        {
            if (pair.Key < minSequence) { minSequence = pair.Key; oldestArrival = pair.Value.Arrival; }
        }
        double targetMs = _targetFrames * _options.FrameDurationMs;
        bool enoughPackets = _buffer.Count >= _targetFrames;
        bool waitedLongEnough = (now - oldestArrival).TotalMilliseconds >= targetMs;
        if (!enoughPackets && !waitedLongEnough) return;
        _started = true;
        _nextSequence = minSequence;
        _startSequence = minSequence;
        _startTime = oldestArrival + TimeSpan.FromMilliseconds(targetMs);
    }

    /// <summary>Returns the next playable frame/PLC marker if its playout deadline has been reached.</summary>
    public bool TryPop(DateTimeOffset now, out JitterFrame frame)
    {
        frame = default;
        if (!_started)
        {
            if (_buffer.Count > 0) TryStart(now);
            if (!_started) return false;
        }
        DateTimeOffset due = _startTime + TimeSpan.FromMilliseconds((double)SequenceDiff(_nextSequence, _startSequence) * _options.FrameDurationMs);
        if (now < due) return false;
        if (_buffer.Remove(_nextSequence, out Entry entry))
        {
            frame = new JitterFrame(_nextSequence, entry.Timestamp, entry.Payload, false, (entry.Flags & MediaFlags.Retransmit) != 0, entry.Flags);
        }
        else
        {
            _plcFrames++;
            frame = new JitterFrame(_nextSequence, 0, null, true, false, MediaFlags.None);
        }
        _emitted++;
        _nextSequence++;
        return true;
    }

    /// <summary>Missing sequences between the next playout slot and the highest buffered packet, for NACK.</summary>
    public IReadOnlyList<uint> GetMissingSequences(int max = 32)
    {
        List<uint> missing = new();
        if (!_started || _buffer.Count == 0 || max <= 0) return missing;
        uint highest = 0;
        foreach (uint sequence in _buffer.Keys) if (sequence > highest) highest = sequence;
        for (uint sequence = _nextSequence; SequenceDiff(highest, sequence) >= 0 && missing.Count < max; sequence++)
        {
            if (!_buffer.ContainsKey(sequence)) missing.Add(sequence);
        }
        return missing;
    }
}
