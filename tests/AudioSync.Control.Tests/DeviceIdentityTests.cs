using System.Security.Cryptography;
using System.Security.Cryptography.X509Certificates;
using AudioSync.Control;
using AudioSync.Core.Security;

namespace AudioSync.Control.Tests;

public class DeviceIdentityTests
{
    [Fact]
    public void Generate_CreatesSelfSignedEcdsaP256_WithMatchingSpkiDeviceId()
    {
        DateTimeOffset now = DateTimeOffset.UtcNow;
        using DeviceCredentials creds = DeviceCredentials.Generate("Test PC", now, TimeSpan.FromDays(365));
        Assert.True(creds.Certificate.HasPrivateKey);
        using ECDsa? pub = creds.Certificate.GetECDsaPublicKey();
        Assert.NotNull(pub);
        Assert.Equal(256, pub!.KeySize);
        Assert.Equal("1.2.840.10045.2.1", creds.Certificate.PublicKey.Oid.Value);
        string computed = DeviceIdentity.ComputeDeviceId(creds.Certificate.PublicKey.ExportSubjectPublicKeyInfo());
        Assert.Equal(64, creds.DeviceId.Length);
        Assert.Equal(computed, creds.DeviceId);
        Assert.Matches("^[0-9a-f]{64}$", creds.DeviceId);
        Assert.Equal(creds.Certificate.SubjectName.RawData, creds.Certificate.IssuerName.RawData);
        Assert.True(creds.Certificate.NotBefore.ToUniversalTime() <= now.UtcDateTime.AddSeconds(1));
        Assert.True(creds.Certificate.NotAfter.ToUniversalTime() >= now.UtcDateTime.AddDays(364));
        Assert.True(DevicePin.Matches(creds.Certificate, creds.DeviceId));
        Assert.False(DevicePin.Matches(creds.Certificate, new string('0', 64)));
        Assert.Contains("BEGIN CERTIFICATE", creds.CertificatePem);
        Assert.Contains("BEGIN PRIVATE KEY", creds.PrivateKeyPem);
    }

    [Fact]
    public void Load_PemRoundTrip_PreservesIdentity_AndRejectsExpectedMismatch()
    {
        using DeviceCredentials creds = DeviceCredentials.Generate("Roundtrip");
        using DeviceCredentials loaded = DeviceCredentials.Load(creds.CertificatePem, creds.PrivateKeyPem, creds.DeviceId);
        Assert.Equal(creds.DeviceId, loaded.DeviceId);
        Assert.True(loaded.Certificate.HasPrivateKey);
        Assert.Equal(creds.Certificate.RawData, loaded.Certificate.RawData);
        Assert.Throws<InvalidOperationException>(() => DeviceCredentials.Load(creds.CertificatePem, creds.PrivateKeyPem, new string('a', 64)));
        Assert.Throws<ArgumentException>(() => DeviceCredentials.Load(creds.CertificatePem, creds.PrivateKeyPem, "not-hex"));
    }

    [Fact]
    public void PinValidator_AcceptsOnlyPinnedOrAllowlistedValidSelfSignedEcdsaP256Certificates()
    {
        DateTimeOffset now = DateTimeOffset.UtcNow;
        using DeviceCredentials creds = DeviceCredentials.Generate("Pinned");
        Assert.True(TlsPeerValidator.Pin(creds.DeviceId).ValidateCertificate(creds.Certificate, now));
        Assert.False(TlsPeerValidator.Pin(new string('0', 64)).ValidateCertificate(creds.Certificate, now));
        Assert.True(TlsPeerValidator.Allowlist(new[] { creds.DeviceId }).ValidateCertificate(creds.Certificate, now));
        Assert.False(TlsPeerValidator.Allowlist(new[] { new string('f', 64) }).ValidateCertificate(creds.Certificate, now));
        Assert.True(TlsPeerValidator.ForPairing().ValidateCertificate(creds.Certificate, now));
        using DeviceCredentials expired = DeviceCredentials.Generate("Expired", now.AddDays(-400), TimeSpan.FromDays(30));
        Assert.False(TlsPeerValidator.Pin(expired.DeviceId).ValidateCertificate(expired.Certificate, now));
        using RSA rsa = RSA.Create(2048);
        CertificateRequest request = new("CN=NotAudioSync", rsa, HashAlgorithmName.SHA256, RSASignaturePadding.Pkcs1);
        using X509Certificate2 rsaCert = request.CreateSelfSigned(now.AddMinutes(-1), now.AddDays(1));
        Assert.False(TlsPeerValidator.ForPairing().ValidateCertificate(rsaCert, now));
        Assert.Throws<ArgumentException>(() => TlsPeerValidator.Pin("not-hex"));
    }
}
