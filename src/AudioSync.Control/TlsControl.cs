using System.Net.Security;
using System.Security.Authentication;
using System.Security.Cryptography.X509Certificates;

namespace AudioSync.Control;

/// <summary>Result of a mutually authenticated TLS control connection.</summary>
public sealed class TlsAuthenticatedSession : IAsyncDisposable
{
    public SslStream Stream { get; }
    public X509Certificate2 RemoteCertificate { get; }
    public string RemoteDeviceId { get; }
    public string LocalDeviceId { get; }
    public SslProtocols Protocol { get; }

    internal TlsAuthenticatedSession(SslStream stream, X509Certificate2 remoteCertificate, string remoteDeviceId, string localDeviceId, SslProtocols protocol)
    {
        Stream = stream;
        RemoteCertificate = remoteCertificate;
        RemoteDeviceId = remoteDeviceId;
        LocalDeviceId = localDeviceId;
        Protocol = protocol;
    }

    public ValueTask DisposeAsync() => Stream.DisposeAsync();
}

/// <summary>
/// TLS wrappers over SslStream with mutual device certificates, requiring a client certificate on the server
/// and validating the peer certificate by SPKI pin/allow-list in the RemoteCertificateValidationCallback.
/// TLS 1.3 is preferred; on platforms whose Schannel lacks TLS 1.3 (Windows builds before 20348, e.g. Windows 10 19045)
/// the default policy falls back to TLS 1.2. Pass SslProtocols.Tls13 explicitly to force TLS 1.3 where supported.
/// </summary>
public static class TlsControl
{
    /// <summary>True when the local OS/runtime is expected to support TLS 1.3 with SslStream.</summary>
    public static bool PlatformSupportsTls13 =>
        !OperatingSystem.IsWindows() || Environment.OSVersion.Version.Build >= 20348;

    /// <summary>TLS 1.3 when the platform supports it, otherwise TLS 1.2 for compatibility.</summary>
    public static SslProtocols DefaultProtocols => PlatformSupportsTls13 ? SslProtocols.Tls13 : SslProtocols.Tls12;

    public static async Task<TlsAuthenticatedSession> AuthenticateServerAsync(
        Stream transport,
        DeviceCredentials identity,
        TlsPeerValidator peerValidator,
        SslProtocols? protocols = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(transport);
        ArgumentNullException.ThrowIfNull(identity);
        ArgumentNullException.ThrowIfNull(peerValidator);
        SslProtocols requested = protocols ?? DefaultProtocols;
        SslStream? ssl = new(transport, leaveInnerStreamOpen: false, userCertificateValidationCallback: peerValidator.ValidateSsl);
        try
        {
            SslServerAuthenticationOptions options = new()
            {
                ServerCertificate = identity.Certificate,
                ClientCertificateRequired = true,
                EnabledSslProtocols = requested,
                CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
                AllowRenegotiation = false,
            };
            await ssl.AuthenticateAsServerAsync(options, cancellationToken).ConfigureAwait(false);
            X509Certificate2? remote = GetRemoteCertificate(ssl);
            if (remote is null) throw new AuthenticationException("A client certificate is required.");
            if (!peerValidator.ValidateCertificate(remote)) throw new AuthenticationException("The client certificate failed SPKI pin/allow-list validation.");
            if ((requested & ssl.SslProtocol) == 0) throw new AuthenticationException("The negotiated TLS protocol is not allowed.");
            return new TlsAuthenticatedSession(ssl, remote, DevicePin.GetDeviceId(remote), identity.DeviceId, ssl.SslProtocol);
        }
        catch
        {
            await ssl.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }

    public static async Task<TlsAuthenticatedSession> AuthenticateClientAsync(
        Stream transport,
        DeviceCredentials identity,
        TlsPeerValidator serverValidator,
        string targetHost = "audiosync",
        SslProtocols? protocols = null,
        CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(transport);
        ArgumentNullException.ThrowIfNull(identity);
        ArgumentNullException.ThrowIfNull(serverValidator);
        if (string.IsNullOrWhiteSpace(targetHost)) targetHost = "audiosync";
        SslProtocols requested = protocols ?? DefaultProtocols;
        SslStream ssl = new(transport, leaveInnerStreamOpen: false, userCertificateValidationCallback: serverValidator.ValidateSsl);
        try
        {
            SslClientAuthenticationOptions options = new()
            {
                TargetHost = targetHost,
                ClientCertificates = new X509CertificateCollection { identity.Certificate },
                EnabledSslProtocols = requested,
                CertificateRevocationCheckMode = X509RevocationMode.NoCheck,
                LocalCertificateSelectionCallback = (sender, host, localCertificates, remoteCertificate, acceptableIssuers) => identity.Certificate,
            };
            await ssl.AuthenticateAsClientAsync(options, cancellationToken).ConfigureAwait(false);
            X509Certificate2? remote = GetRemoteCertificate(ssl);
            if (remote is null) throw new AuthenticationException("The server certificate is missing.");
            if (!serverValidator.ValidateCertificate(remote)) throw new AuthenticationException("The server certificate failed SPKI pin/allow-list validation.");
            if ((requested & ssl.SslProtocol) == 0) throw new AuthenticationException("The negotiated TLS protocol is not allowed.");
            return new TlsAuthenticatedSession(ssl, remote, DevicePin.GetDeviceId(remote), identity.DeviceId, ssl.SslProtocol);
        }
        catch
        {
            await ssl.DisposeAsync().ConfigureAwait(false);
            throw;
        }
    }

    private static X509Certificate2? GetRemoteCertificate(SslStream ssl)
    {
        X509Certificate? remote = ssl.RemoteCertificate;
        if (remote is null) return null;
        if (remote is X509Certificate2 cert2) return cert2;
        try
        {
            return X509CertificateLoader.LoadCertificate(remote.GetRawCertData());
        }
        catch (System.Security.Cryptography.CryptographicException)
        {
            return null;
        }
    }
}
