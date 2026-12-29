using System.Security.Cryptography;

namespace AudioSync.Core.Security;

public static class DeviceIdentity
{
    /// <summary>Device ID = lowercase hex SHA-256 of the certificate's X.509 SubjectPublicKeyInfo DER.</summary>
    public static string ComputeDeviceId(ReadOnlySpan<byte> spkiDer)
    {
        if (spkiDer.Length == 0) throw new ArgumentException("SPKI DER is empty.", nameof(spkiDer));
        return Convert.ToHexString(SHA256.HashData(spkiDer)).ToLowerInvariant();
    }
}

