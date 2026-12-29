using System.Net.Security;
using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;

namespace AudioSync.Control;

/// <summary>
/// Manual certificate validation for self-signed device certs. No system/PKIX trust store is used:
/// validity window + ECDSA P-256 + self-signature chain check + SPKI pin/allow-list.
/// </summary>
public sealed class TlsPeerValidator
{
    private readonly string? _pinnedDeviceId;
    private readonly HashSet<string>? _allowedDeviceIds;
    private readonly bool _allowAnyValidSelfSigned;

    public string? PinnedDeviceId => _pinnedDeviceId;

    private TlsPeerValidator(string? pinnedDeviceId, HashSet<string>? allowedDeviceIds, bool allowAnyValidSelfSigned)
    {
        _pinnedDeviceId = pinnedDeviceId;
        _allowedDeviceIds = allowedDeviceIds;
        _allowAnyValidSelfSigned = allowAnyValidSelfSigned;
    }

    /// <summary>Require the peer certificate's SPKI deviceId to equal this pin.</summary>
    public static TlsPeerValidator Pin(string deviceId) => new(DevicePin.Normalize(deviceId), null, false);

    /// <summary>Require the peer certificate's SPKI deviceId to be in this allow-list.</summary>
    public static TlsPeerValidator Allowlist(IEnumerable<string> allowedDeviceIds)
    {
        ArgumentNullException.ThrowIfNull(allowedDeviceIds);
        HashSet<string> set = new(StringComparer.Ordinal);
        foreach (string id in allowedDeviceIds) set.Add(DevicePin.Normalize(id));
        if (set.Count == 0) throw new ArgumentException("Allow-list must not be empty.", nameof(allowedDeviceIds));
        return new TlsPeerValidator(null, set, false);
    }

    /// <summary>Require both the pin and membership in the allow-list.</summary>
    public static TlsPeerValidator PinAndAllowlist(string pinnedDeviceId, IEnumerable<string> allowedDeviceIds)
    {
        string pin = DevicePin.Normalize(pinnedDeviceId);
        HashSet<string> set = new(StringComparer.Ordinal);
        foreach (string id in allowedDeviceIds) set.Add(DevicePin.Normalize(id));
        if (!set.Contains(pin)) throw new ArgumentException("Allow-list must contain the pinned deviceId.", nameof(allowedDeviceIds));
        return new TlsPeerValidator(pin, set, false);
    }

    /// <summary>
    /// Explicit pairing/bootstrap mode: accept any valid self-signed ECDSA P-256 certificate at the TLS layer.
    /// Application-level approval is still mandatory before protected operations. Do not use this for steady-state connections.
    /// </summary>
    public static TlsPeerValidator ForPairing() => new(null, null, true);

    public bool ValidateCertificate(X509Certificate2? certificate) => ValidateCertificate(certificate, DateTimeOffset.UtcNow);

    public bool ValidateCertificate(X509Certificate2? certificate, DateTimeOffset now)
    {
        if (certificate is null) return false;
        try
        {
            DateTime utcNow = now.UtcDateTime;
            if (utcNow < certificate.NotBefore.ToUniversalTime() || utcNow > certificate.NotAfter.ToUniversalTime()) return false;
            using ECDsa? ecdsa = certificate.GetECDsaPublicKey();
            if (ecdsa is null || ecdsa.KeySize != 256) return false;
            if (!VerifySelfSignedChain(certificate)) return false;

            string actual = DevicePin.GetDeviceId(certificate);
            if (_pinnedDeviceId is not null && !DevicePin.FixedTimeEqualsHex(actual, _pinnedDeviceId)) return false;
            if (_allowedDeviceIds is not null && !_allowedDeviceIds.Contains(actual)) return false;
            return _pinnedDeviceId is not null || _allowedDeviceIds is not null || _allowAnyValidSelfSigned;
        }
        catch (CryptographicException)
        {
            return false;
        }
    }

    public bool ValidateSsl(object sender, X509Certificate? certificate, X509Chain? chain, SslPolicyErrors sslPolicyErrors)
    {
        if (certificate is null) return false;
        X509Certificate2? cert2 = certificate as X509Certificate2;
        if (cert2 is null)
        {
            try
            {
                cert2 = X509CertificateLoader.LoadCertificate(certificate.GetRawCertData());
            }
            catch (CryptographicException)
            {
                return false;
            }
        }
        return ValidateCertificate(cert2);
    }

    private static bool VerifySelfSignedChain(X509Certificate2 certificate)
    {
        using X509Chain chain = new();
        chain.ChainPolicy.TrustMode = X509ChainTrustMode.CustomRootTrust;
        chain.ChainPolicy.CustomTrustStore.Add(X509CertificateLoader.LoadCertificate(certificate.RawData));
        chain.ChainPolicy.RevocationMode = X509RevocationMode.NoCheck;
        chain.ChainPolicy.VerificationFlags = X509VerificationFlags.NoFlag;
        chain.ChainPolicy.DisableCertificateDownloads = true;
        try
        {
            bool built = chain.Build(certificate);
            if (!built) return false;
            // Only a self-signed certificate may be trusted by this mode.
            return certificate.SubjectName.RawData.AsSpan().SequenceEqual(certificate.IssuerName.RawData);
        }
        catch (CryptographicException)
        {
            return false;
        }
    }
}
