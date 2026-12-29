using System.Runtime.CompilerServices;
using System.Security.Authentication;
using AudioSync.Core.Control;

namespace AudioSync.Control;

/// <summary>Client wrapper for the length-prefixed JSON control channel over a mutually authenticated TLS session.</summary>
public sealed class ControlClient : IAsyncDisposable
{
    private readonly TlsAuthenticatedSession _session;
    private readonly SemaphoreSlim _mutex = new(1, 1);
    private bool _disposed;

    public string LocalDeviceId => _session.LocalDeviceId;
    public string ServerDeviceId => _session.RemoteDeviceId;
    public SslProtocols Protocol => _session.Protocol;

    public ControlClient(TlsAuthenticatedSession session)
    {
        _session = session ?? throw new ArgumentNullException(nameof(session));
    }

    public async Task<ApprovalHandle> RequestConnectionAsync(
        string displayName,
        string platform = "unknown",
        ConnectionFeatures requestedFeatures = ConnectionFeatures.Default,
        string? pairingToken = null,
        CancellationToken cancellationToken = default)
    {
        if (string.IsNullOrWhiteSpace(displayName)) throw new ArgumentException("Display name is required.", nameof(displayName));
        if ((requestedFeatures & ~ConnectionFeatures.Default) != 0) throw new ArgumentOutOfRangeException(nameof(requestedFeatures));
        string requestId = Guid.NewGuid().ToString("N");
        ControlMessage response = await ExchangeAsync(new ControlMessage
        {
            Type = ControlMessageType.RequestConnection,
            RequestId = requestId,
            DeviceId = _session.LocalDeviceId,
            DisplayName = displayName.Trim(),
            Platform = platform,
            RequestedFeatures = (int)requestedFeatures,
            PairingToken = pairingToken,
        }, cancellationToken).ConfigureAwait(false);
        EnsureMatchingResponse(response, requestId);
        if (response.Type == ControlMessageType.Error) throw ToException(response);
        if (response.Type != ControlMessageType.RequestConnectionResult || response.ApprovalId == Guid.Empty)
            throw new ControlProtocolException("unexpected_response", "Expected RequestConnectionResult.");
        return new ApprovalHandle(
            response.ApprovalId,
            response.DeviceId ?? _session.LocalDeviceId,
            ParseStatus(response.Status),
            (ConnectionFeatures)(response.RequestedFeatures ?? (int)requestedFeatures),
            FromUnix(response.ExpiresAtUnix));
    }

    /// <summary>Server-streaming watch: emits Pending (when applicable) and then the terminal Approved/Denied/Expired event.</summary>
    public async IAsyncEnumerable<ControlApprovalEvent> WatchApprovalAsync(Guid approvalId, [EnumeratorCancellation] CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        if (approvalId == Guid.Empty) throw new ArgumentException("approvalId is required.", nameof(approvalId));
        await _mutex.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            string requestId = Guid.NewGuid().ToString("N");
            await ControlFraming.WriteAsync(_session.Stream, new ControlMessage
            {
                Type = ControlMessageType.WatchApproval,
                RequestId = requestId,
                ApprovalId = approvalId,
            }, cancellationToken).ConfigureAwait(false);
            while (true)
            {
                ControlMessage? message = await ControlFraming.ReadAsync(_session.Stream, cancellationToken).ConfigureAwait(false);
                if (message is null) throw new EndOfStreamException("Control connection closed while watching approval.");
                if (message.Type == ControlMessageType.Error) throw ToException(message);
                if (message.Type != ControlMessageType.ApprovalEvent || message.ApprovalId != approvalId)
                    throw new ControlProtocolException("unexpected_response", "Expected ApprovalEvent for the watched approval.");
                ApprovalStatus status = ParseStatus(message.Status);
                ControlApprovalEvent evt = new(approvalId, status, (ConnectionFeatures)(message.Features ?? 0), FromUnix(message.ExpiresAtUnix));
                yield return evt;
                if (status != ApprovalStatus.Pending) yield break;
            }
        }
        finally
        {
            _mutex.Release();
        }
    }

    public async Task<SessionGrant> CreateSessionAsync(Guid approvalId, int[]? pipelines = null, string codec = "Opus", int frameMs = 10, CancellationToken cancellationToken = default)
    {
        if (approvalId == Guid.Empty) throw new ArgumentException("approvalId is required.", nameof(approvalId));
        string requestId = Guid.NewGuid().ToString("N");
        ControlMessage response = await ExchangeAsync(new ControlMessage
        {
            Type = ControlMessageType.CreateSession,
            RequestId = requestId,
            ApprovalId = approvalId,
            Pipelines = pipelines ?? new[] { 1, 2 },
            Codec = codec,
            FrameMs = frameMs,
        }, cancellationToken).ConfigureAwait(false);
        EnsureMatchingResponse(response, requestId);
        if (response.Type == ControlMessageType.Error) throw ToException(response);
        if (response.Type != ControlMessageType.CreateSessionResult || response.SessionId is null or 0 || string.IsNullOrEmpty(response.SessionSecret))
            throw new ControlProtocolException("unexpected_response", "Expected CreateSessionResult.");
        byte[] secret;
        try
        {
            secret = Convert.FromBase64String(response.SessionSecret);
        }
        catch (FormatException)
        {
            throw new ControlProtocolException("invalid_session_secret", "Session secret is not valid base64.");
        }
        if (secret.Length != 32) throw new ControlProtocolException("invalid_session_secret", "Session secret must be 32 bytes.");
        return new SessionGrant(
            approvalId,
            response.SessionId.Value,
            secret,
            string.IsNullOrEmpty(response.Codec) ? "Opus" : response.Codec,
            response.FrameMs ?? frameMs,
            (response.Pipelines ?? Array.Empty<int>()).ToArray());
    }

    /// <summary>Low-level single request/response exchange (used by tests and custom flows).</summary>
    public async Task<ControlMessage> ExchangeAsync(ControlMessage request, CancellationToken cancellationToken = default)
    {
        ThrowIfDisposed();
        ArgumentNullException.ThrowIfNull(request);
        await _mutex.WaitAsync(cancellationToken).ConfigureAwait(false);
        try
        {
            await ControlFraming.WriteAsync(_session.Stream, request, cancellationToken).ConfigureAwait(false);
            ControlMessage? response = await ControlFraming.ReadAsync(_session.Stream, cancellationToken).ConfigureAwait(false);
            return response ?? throw new EndOfStreamException("Control connection closed while waiting for a response.");
        }
        finally
        {
            _mutex.Release();
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (_disposed) return;
        _disposed = true;
        _mutex.Dispose();
        await _session.DisposeAsync().ConfigureAwait(false);
    }

    private void ThrowIfDisposed() => ObjectDisposedException.ThrowIf(_disposed, this);

    private static void EnsureMatchingResponse(ControlMessage response, string requestId)
    {
        if (response.Type == ControlMessageType.Error) return;
        if (!string.Equals(response.RequestId, requestId, StringComparison.Ordinal))
            throw new ControlProtocolException("request_id_mismatch", "Response requestId does not match the request.");
    }

    private static ControlProtocolException ToException(ControlMessage message) =>
        new(message.Error ?? "server_error", message.Message ?? "The server returned an error.");

    private static ApprovalStatus ParseStatus(string? status) => status?.Trim().ToLowerInvariant() switch
    {
        "pending" => ApprovalStatus.Pending,
        "approved" => ApprovalStatus.Approved,
        "denied" => ApprovalStatus.Denied,
        "expired" => ApprovalStatus.Expired,
        "unknown" or null => ApprovalStatus.Unknown,
        _ => throw new ControlProtocolException("invalid_status", $"Unknown approval status: {status}."),
    };

    private static DateTimeOffset FromUnix(long? seconds)
    {
        if (seconds is null or <= 0) return DateTimeOffset.MinValue;
        try
        {
            return DateTimeOffset.FromUnixTimeSeconds(seconds.Value);
        }
        catch (ArgumentOutOfRangeException)
        {
            throw new ControlProtocolException("invalid_expiry", "Invalid expiry timestamp.");
        }
    }
}
