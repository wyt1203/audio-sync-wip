namespace AudioSync.Core.Protocol;

/// <summary>64-packet sliding anti-replay window. Sequence comparison assumes no wrap-around (2^32 packets is ~497 days at 10 ms).</summary>
public sealed class ReplayWindow
{
    private readonly int _size;
    private bool _initialized;
    private uint _highest;
    private ulong _bitmap;

    public ReplayWindow(int size = 64)
    {
        if (size < 1 || size > 64) throw new ArgumentOutOfRangeException(nameof(size));
        _size = size;
    }

    public bool IsInitialized => _initialized;
    public uint Highest => _highest;

    /// <summary>Returns true when the sequence is fresh and within the window, then records it.</summary>
    public bool TryAccept(uint sequence)
    {
        if (!_initialized) { _initialized = true; _highest = sequence; _bitmap = 1UL; return true; }
        if (sequence == _highest) return false;
        if (sequence > _highest)
        {
            uint shift = sequence - _highest;
            _bitmap = shift >= 64 ? 1UL : (_bitmap << (int)shift) | 1UL;
            _highest = sequence;
            return true;
        }
        uint diff = _highest - sequence;
        if (diff >= (uint)_size) return false;
        ulong mask = 1UL << (int)diff;
        if ((_bitmap & mask) != 0) return false;
        _bitmap |= mask;
        return true;
    }

    public void Reset() { _initialized = false; _highest = 0; _bitmap = 0; }
}
