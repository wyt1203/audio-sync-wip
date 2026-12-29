using System.Security.Cryptography;
using System.Text;
using AudioSync.Core.Control;

namespace AudioSync.Control;

/// <summary>QR pairing payload: audiosync://pair?host=addr:port&amp;id=deviceId&amp;t=token&amp;exp=unix.</summary>
public sealed record PairingQrPayload(string Host, int Port, string DeviceId, string Token, long ExpiresAtUnix)
{
    public DateTimeOffset ExpiresAt => DateTimeOffset.FromUnixTimeSeconds(ExpiresAtUnix);
    public bool IsExpired(DateTimeOffset now) => now.ToUnixTimeSeconds() >= ExpiresAtUnix;
}

public static class PairingQr
{
    public const string Scheme = "audiosync";
    public const string PairHost = "pair";

    public static string Encode(PairingQrPayload payload)
    {
        ArgumentNullException.ThrowIfNull(payload);
        Validate(payload);
        string hostPort = FormatHostPort(payload.Host, payload.Port);
        return $"{Scheme}://{PairHost}?host={Uri.EscapeDataString(hostPort)}&id={payload.DeviceId}&t={Uri.EscapeDataString(payload.Token)}&exp={payload.ExpiresAtUnix}";
    }

    public static PairingQrPayload Parse(string uri)
    {
        if (string.IsNullOrWhiteSpace(uri)) throw new FormatException("Pairing URI is empty.");
        if (!Uri.TryCreate(uri.Trim(), UriKind.Absolute, out Uri? parsed) || !string.Equals(parsed.Scheme, Scheme, StringComparison.Ordinal) || !string.Equals(parsed.Host, PairHost, StringComparison.Ordinal))
            throw new FormatException("Pairing URI must use audiosync://pair.");
        Dictionary<string, string> query = ParseQuery(parsed.Query);
        if (!query.TryGetValue("host", out string? hostPortRaw)) throw new FormatException("Pairing URI is missing host.");
        if (!query.TryGetValue("id", out string? deviceIdRaw) || !DevicePin.TryNormalize(deviceIdRaw, out string deviceId)) throw new FormatException("Pairing URI has an invalid or missing id.");
        if (!query.TryGetValue("t", out string? token) || string.IsNullOrEmpty(token)) throw new FormatException("Pairing URI is missing token.");
        if (!query.TryGetValue("exp", out string? expRaw) || !long.TryParse(expRaw, System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out long exp) || exp <= 0)
            throw new FormatException("Pairing URI has an invalid or missing exp.");
        (string host, int port) = ParseHostPort(hostPortRaw);
        PairingQrPayload payload = new(host, port, deviceId, token, exp);
        Validate(payload);
        return payload;
    }

    public static bool TryParse(string? uri, out PairingQrPayload? payload)
    {
        try
        {
            payload = Parse(uri ?? string.Empty);
            return true;
        }
        catch (FormatException)
        {
            payload = null;
            return false;
        }
    }

    internal static void Validate(PairingQrPayload payload)
    {
        if (string.IsNullOrWhiteSpace(payload.Host) || payload.Host.Any(char.IsWhiteSpace) || payload.Host.Contains('/') || payload.Host.Contains('?') || payload.Host.Contains('#'))
            throw new FormatException("Pairing host is invalid.");
        if (payload.Port is <= 0 or > 65535) throw new FormatException("Pairing port is invalid.");
        if (!DevicePin.TryNormalize(payload.DeviceId, out _)) throw new FormatException("Pairing deviceId is invalid.");
        if (string.IsNullOrWhiteSpace(payload.Token) || payload.Token.Length > 512 || payload.Token.Any(char.IsWhiteSpace)) throw new FormatException("Pairing token is invalid.");
        if (payload.ExpiresAtUnix <= 0) throw new FormatException("Pairing expiry is invalid.");
    }

    private static string FormatHostPort(string host, int port)
    {
        string bare = host.StartsWith('[') && host.EndsWith(']') ? host[1..^1] : host;
        return bare.Contains(':') ? $"[{bare}]:{port}" : $"{bare}:{port}";
    }

    private static (string Host, int Port) ParseHostPort(string value)
    {
        string host;
        string portText;
        if (value.StartsWith('['))
        {
            int end = value.IndexOf(']');
            if (end < 0 || end + 2 > value.Length || value[end + 1] != ':') throw new FormatException("Pairing host must be addr:port.");
            host = value[1..end];
            portText = value[(end + 2)..];
        }
        else
        {
            int colon = value.LastIndexOf(':');
            if (colon <= 0 || colon == value.Length - 1) throw new FormatException("Pairing host must be addr:port.");
            host = value[..colon];
            portText = value[(colon + 1)..];
        }
        if (!int.TryParse(portText, System.Globalization.NumberStyles.None, System.Globalization.CultureInfo.InvariantCulture, out int port) || port is <= 0 or > 65535)
            throw new FormatException("Pairing port is invalid.");
        return (host, port);
    }

    private static Dictionary<string, string> ParseQuery(string query)
    {
        Dictionary<string, string> result = new(StringComparer.Ordinal);
        string trimmed = query.StartsWith('?') ? query[1..] : query;
        if (trimmed.Length == 0) return result;
        foreach (string part in trimmed.Split('&', StringSplitOptions.RemoveEmptyEntries))
        {
            int eq = part.IndexOf('=');
            if (eq <= 0) throw new FormatException("Pairing query component is invalid.");
            string key = Uri.UnescapeDataString(part[..eq]);
            string value = Uri.UnescapeDataString(part[(eq + 1)..]);
            if (!result.TryAdd(key, value)) throw new FormatException($"Duplicate pairing query key: {key}.");
        }
        return result;
    }
}

/// <summary>
/// A short-lived pairing offer backed by Core.PairingSession. The QR payload uses the session's one-time token
/// and expiry; token/code redemption are serialized here so that either the QR token or the 6-digit code can be
/// redeemed exactly once. Callers should redeem through this wrapper rather than calling PairingSession.TryRedeem
/// directly (Core's session tracks code redemption, while token consumption is tracked atomically here).
/// </summary>
public sealed class PairingOffer
{
    private readonly object _gate = new();
    private readonly PairingSession _session;
    private bool _consumed;

    public PairingQrPayload Payload { get; }
    public string Uri => PairingQr.Encode(Payload);
    public string Code => _session.Code;
    public string Token => _session.Token;
    public DateTimeOffset ExpiresAt => _session.ExpiresAt;
    public bool IsLocked => _session.IsLocked;
    public bool IsRedeemed => _consumed || _session.IsRedeemed;
    public int Attempts => _session.Attempts;

    private PairingOffer(PairingSession session, string deviceId, string host, int port)
    {
        _session = session;
        Payload = new PairingQrPayload(host, port, deviceId, session.Token, session.ExpiresAt.ToUnixTimeSeconds());
        PairingQr.Validate(Payload);
    }

    public static PairingOffer Create(string deviceId, string host, int port, TimeSpan? ttl = null, DateTimeOffset? now = null)
    {
        string id = DevicePin.Normalize(deviceId);
        TimeSpan lifetime = ttl ?? TimeSpan.FromMinutes(3);
        PairingSession session = PairingSession.Create(lifetime, now ?? DateTimeOffset.UtcNow);
        return new PairingOffer(session, id, host, port);
    }

    public bool TryRedeemToken(string? token, DateTimeOffset now)
    {
        lock (_gate)
        {
            if (_consumed || now >= _session.ExpiresAt || _session.IsRedeemed) return false;
            if (string.IsNullOrEmpty(token)) return false;
            byte[] provided = Encoding.UTF8.GetBytes(token);
            byte[] expected = Encoding.UTF8.GetBytes(_session.Token);
            if (provided.Length != expected.Length || !CryptographicOperations.FixedTimeEquals(provided, expected)) return false;
            _consumed = true;
            return true;
        }
    }

    public bool TryRedeemCode(string? code, DateTimeOffset now)
    {
        lock (_gate)
        {
            if (_consumed || now >= _session.ExpiresAt) return false;
            bool ok = _session.TryRedeem(code ?? string.Empty, now);
            if (ok) _consumed = true;
            return ok;
        }
    }
}
