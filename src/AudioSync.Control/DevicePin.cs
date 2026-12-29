using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using System.Text;
using AudioSync.Core.Security;

namespace AudioSync.Control;

/// <summary>SPKI-based device identity helpers: deviceId = SHA-256(certificate SubjectPublicKeyInfo DER), lowercase hex.</summary>
public static class DevicePin
{
    public const int DeviceIdHexLength = 64;

    public static byte[] GetSpkiSha256(X509Certificate2 certificate)
    {
        ArgumentNullException.ThrowIfNull(certificate);
        return SHA256.HashData(certificate.PublicKey.ExportSubjectPublicKeyInfo());
    }

    public static string GetDeviceId(X509Certificate2 certificate)
    {
        ArgumentNullException.ThrowIfNull(certificate);
        return DeviceIdentity.ComputeDeviceId(certificate.PublicKey.ExportSubjectPublicKeyInfo());
    }

    public static bool Matches(X509Certificate2 certificate, string expectedDeviceId)
    {
        if (!TryNormalize(expectedDeviceId, out string normalized)) return false;
        return FixedTimeEqualsHex(GetDeviceId(certificate), normalized);
    }

    public static bool TryNormalize(string? value, out string normalized)
    {
        normalized = string.Empty;
        if (value is null || value.Length != DeviceIdHexLength) return false;
        foreach (char c in value)
        {
            if (!Uri.IsHexDigit(c)) return false;
        }
        normalized = value.ToLowerInvariant();
        return true;
    }

    public static string Normalize(string? value)
    {
        if (!TryNormalize(value, out string normalized)) throw new ArgumentException("deviceId must be 64 hexadecimal characters.", nameof(value));
        return normalized;
    }

    internal static bool FixedTimeEqualsHex(string a, string b)
    {
        byte[] left = Encoding.ASCII.GetBytes(a);
        byte[] right = Encoding.ASCII.GetBytes(b);
        return left.Length == right.Length && CryptographicOperations.FixedTimeEquals(left, right);
    }
}
