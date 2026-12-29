using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using AudioSync.Core.Security;

namespace AudioSync.Control;

/// <summary>Self-signed ECDSA P-256 device credentials with a real validity period (default 1 year). Rotation = generate a new credential set and re-pin/re-pair.</summary>
public sealed class DeviceCredentials : IDisposable
{
    private readonly ECDsa? _ownedKey;
    private bool _disposed;

    public string DeviceId { get; }
    public string DisplayName { get; }
    public X509Certificate2 Certificate { get; }
    public string CertificatePem { get; }
    public string PrivateKeyPem { get; }

    private DeviceCredentials(string deviceId, string displayName, X509Certificate2 certificate, string certificatePem, string privateKeyPem, ECDsa? ownedKey = null)
    {
        DeviceId = deviceId;
        DisplayName = displayName;
        Certificate = certificate;
        CertificatePem = certificatePem;
        PrivateKeyPem = privateKeyPem;
        _ownedKey = ownedKey;
    }

    /// <summary>Generates a self-signed ECDSA P-256 certificate/private key. Default validity is 365 days.</summary>
    public static DeviceCredentials Generate(string displayName, DateTimeOffset? notBefore = null, TimeSpan? validity = null)
    {
        if (string.IsNullOrWhiteSpace(displayName)) throw new ArgumentException("Display name is required.", nameof(displayName));
        string name = displayName.Trim();
        if (name.Length > 128) throw new ArgumentOutOfRangeException(nameof(displayName), "Display name is too long.");
        DateTimeOffset start = (notBefore ?? DateTimeOffset.UtcNow).ToUniversalTime();
        TimeSpan life = validity ?? TimeSpan.FromDays(365);
        if (life <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(validity), "Validity must be positive.");

        using ECDsa key = ECDsa.Create(ECCurve.NamedCurves.nistP256);
        CertificateRequest request = new("CN=AudioSync Device", key, HashAlgorithmName.SHA256);
        request.CertificateExtensions.Add(new X509BasicConstraintsExtension(false, false, 0, true));
        request.CertificateExtensions.Add(new X509KeyUsageExtension(X509KeyUsageFlags.DigitalSignature, true));
        request.CertificateExtensions.Add(new X509EnhancedKeyUsageExtension(
            new OidCollection { new("1.3.6.1.5.5.7.3.1"), new("1.3.6.1.5.5.7.3.2") }, false));
        request.CertificateExtensions.Add(new X509SubjectKeyIdentifierExtension(request.PublicKey, false));
        using X509Certificate2 generated = request.CreateSelfSigned(start, start.Add(life));
        if (!generated.HasPrivateKey) throw new CryptographicException("Self-signed certificate was created without a private key.");
        string certificatePem = generated.ExportCertificatePem();
        string privateKeyPem = key.ExportPkcs8PrivateKeyPem();
        string deviceId = DevicePin.GetDeviceId(generated);
        // Windows Schannel rejects the ephemeral key produced by CreateSelfSigned/CreateFromPem on Windows 10;
        // re-import the PFX as a persisted user key (see LoadUsableCertificate).
        X509Certificate2 certificate = LoadUsableCertificate(certificatePem, privateKeyPem);
        if (!certificate.HasPrivateKey) { certificate.Dispose(); throw new CryptographicException("Generated certificate has no private key after PEM reload."); }
        return new DeviceCredentials(deviceId, name, certificate, certificatePem, privateKeyPem);
    }

    /// <summary>Loads PEM cert+key, validates the key/cert pair, and optionally enforces the expected deviceId.</summary>
    public static DeviceCredentials Load(string certificatePem, string privateKeyPem, string? expectedDeviceId = null, string? displayName = null)
    {
        if (string.IsNullOrWhiteSpace(certificatePem)) throw new ArgumentException("Certificate PEM is required.", nameof(certificatePem));
        if (string.IsNullOrWhiteSpace(privateKeyPem)) throw new ArgumentException("Private key PEM is required.", nameof(privateKeyPem));
        X509Certificate2 certificate;
        try
        {
            certificate = LoadUsableCertificate(certificatePem, privateKeyPem);
        }
        catch (Exception ex) when (ex is CryptographicException or ArgumentException)
        {
            throw new CryptographicException("The certificate and private key PEM could not be loaded.", ex);
        }
        try
        {
            if (!certificate.HasPrivateKey) throw new CryptographicException("The loaded certificate has no private key.");
            using ECDsa? ecdsa = certificate.GetECDsaPublicKey();
            if (ecdsa is null || ecdsa.KeySize != 256) throw new CryptographicException("Only ECDSA P-256 device certificates are accepted.");
            string deviceId = DevicePin.GetDeviceId(certificate);
            if (expectedDeviceId is not null)
            {
                if (!DevicePin.TryNormalize(expectedDeviceId, out string expected))
                    throw new ArgumentException("Expected deviceId must be 64 hexadecimal characters.", nameof(expectedDeviceId));
                if (!DevicePin.FixedTimeEqualsHex(deviceId, expected))
                    throw new InvalidOperationException("The loaded certificate's SPKI deviceId does not match the expected deviceId.");
            }
            string name = string.IsNullOrWhiteSpace(displayName) ? certificate.GetNameInfo(X509NameType.SimpleName, false) : displayName!.Trim();
            return new DeviceCredentials(deviceId, name, certificate, certificatePem, privateKeyPem);
        }
        catch
        {
            certificate.Dispose();
            throw;
        }
    }

    private static X509Certificate2 LoadUsableCertificate(string certificatePem, string privateKeyPem)
    {
        X509Certificate2 pemCertificate = X509Certificate2.CreateFromPem(certificatePem, privateKeyPem);
        if (!OperatingSystem.IsWindows()) return pemCertificate;
        byte[] pfx;
        try
        {
            // Windows Schannel cannot use the ephemeral private key created by CreateFromPem directly; re-import it as a user key.
            pfx = pemCertificate.Export(X509ContentType.Pkcs12);
        }
        finally
        {
            pemCertificate.Dispose();
        }
        try
        {
            return X509CertificateLoader.LoadPkcs12(pfx, password: null, X509KeyStorageFlags.UserKeySet | X509KeyStorageFlags.Exportable | X509KeyStorageFlags.PersistKeySet);
        }
        finally
        {
            Array.Clear(pfx, 0, pfx.Length);
        }
    }

    /// <summary>Exports the private key currently held by the loaded certificate (PEM, PKCS#8).</summary>
    public string ExportPrivateKeyPem()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        using ECDsa ecdsa = Certificate.GetECDsaPrivateKey() ?? throw new CryptographicException("Certificate has no ECDSA private key.");
        return ecdsa.ExportPkcs8PrivateKeyPem();
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        Certificate.Dispose();
        _ownedKey?.Dispose();
    }
}
