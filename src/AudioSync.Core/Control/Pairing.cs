using System.Security.Cryptography;
using System.Text;

namespace AudioSync.Core.Control;

/// <summary>Short-lived one-time pairing code with attempt limiting. Independent of the 32-byte QR token.</summary>
public sealed class PairingSession
{
    public const int MaxAttempts = 5;
    private readonly byte[] _codeBytes;
    private readonly byte[] _token = new byte[32];
    private readonly DateTimeOffset _createdAt;
    private int _attempts;
    private bool _redeemed;

    public string Code { get; }
    public string Token { get; }
    public DateTimeOffset ExpiresAt { get; }
    public bool IsLocked => _attempts >= MaxAttempts;
    public bool IsRedeemed => _redeemed;
    public int Attempts => _attempts;

    private PairingSession(TimeSpan ttl, DateTimeOffset now)
    {
        _createdAt = now;
        int value = RandomNumberGenerator.GetInt32(0, 1_000_000);
        Code = value.ToString("D6", System.Globalization.CultureInfo.InvariantCulture);
        _codeBytes = Encoding.ASCII.GetBytes(Code);
        RandomNumberGenerator.Fill(_token);
        Token = Convert.ToBase64String(_token).Replace('+', '-').Replace('/', '_').TrimEnd('=');
        ExpiresAt = now.Add(ttl);
    }

    public static PairingSession Create(TimeSpan ttl, DateTimeOffset now)
    {
        if (ttl <= TimeSpan.Zero || ttl > TimeSpan.FromHours(1)) throw new ArgumentOutOfRangeException(nameof(ttl), "Pairing TTL must be between 0 and 1 hour.");
        return new PairingSession(ttl, now);
    }

    public bool TryRedeem(string code, DateTimeOffset now)
    {
        if (_redeemed || now >= ExpiresAt || IsLocked) return false;
        byte[] candidate = Encoding.ASCII.GetBytes(code ?? string.Empty);
        bool match = candidate.Length == _codeBytes.Length && CryptographicOperations.FixedTimeEquals(candidate, _codeBytes);
        if (!match) { _attempts++; return false; }
        _redeemed = true;
        return true;
    }
}
