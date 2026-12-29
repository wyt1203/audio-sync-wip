using System.Collections.Concurrent;
using System.Net;
using System.Net.Sockets;
using System.Security.Authentication;
using System.Security.Cryptography;
using AudioSync.Core.Control;

namespace AudioSync.Control;

public sealed class ControlServerOptions
{
    public TimeSpan ApprovalPollInterval { get; set; } = TimeSpan.FromMilliseconds(25);
    public bool RequirePairingToken { get; set; }
    public PairingOffer? PairingOffer { get; set; }
    public bool AllowRemoteApproval { get; set; }
    public SslProtocols? Protocols { get; set; }
    public TimeProvider TimeProvider { get; set; } = TimeProvider.System;
}

/// <summary>
/// MVP control server: mutual TLS (SslStream) + length-prefixed JSON frames. Integrates Core.HostApprovalGate.
/// All gate accesses are serialized inside this class; the host UI should call Approve/Deny/Poll on this instance
/// rather than touching the gate concurrently.
/// </summary>
public sealed class ControlServer : IAsyncDisposable
{
    private readonly DeviceCredentials _identity;
    private readonly TlsPeerValidator _clientValidator;
    private readonly HostApprovalGate _gate;
    private readonly ControlServerOptions _options;
    private readonly TimeProvider _time;
    private readonly object _sync = new();
    private readonly Dictionary<Guid, string> _approvalOwner = new();
    private readonly Dictionary<Guid, DateTimeOffset> _approvalExpiry = new();
    private readonly ConcurrentDictionary<TcpClient, byte> _clients = new();
    private readonly object _sessionSync = new();
    private readonly Dictionary<uint, SessionGrant> _sessions = new();
    private TcpListener? _listener;
    private CancellationTokenSource? _cts;
    private Task? _acceptTask;
    private int _disposed;

    public int ListeningPort { get; private set; }
    public DeviceCredentials Identity => _identity;

    public ControlServer(DeviceCredentials identity, TlsPeerValidator clientValidator, HostApprovalGate gate, ControlServerOptions? options = null)
    {
        _identity = identity ?? throw new ArgumentNullException(nameof(identity));
        _clientValidator = clientValidator ?? throw new ArgumentNullException(nameof(clientValidator));
        _gate = gate ?? throw new ArgumentNullException(nameof(gate));
        _options = options ?? new ControlServerOptions();
        if (_options.ApprovalPollInterval <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(options), "ApprovalPollInterval must be positive.");
        if (_options.RequirePairingToken && _options.PairingOffer is null) throw new ArgumentException("RequirePairingToken requires PairingOffer.", nameof(options));
        _time = _options.TimeProvider ?? TimeProvider.System;
    }

    public Task StartAsync(int port = 0, IPAddress? bindAddress = null, CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
        if (_listener is not null) throw new InvalidOperationException("Server is already started.");
        _listener = new TcpListener(bindAddress ?? IPAddress.Loopback, port);
        _listener.Start();
        ListeningPort = ((IPEndPoint)_listener.LocalEndpoint).Port;
        _cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        _acceptTask = Task.Run(() => AcceptLoopAsync(_cts.Token));
        return Task.CompletedTask;
    }

    /// <summary>Host-side approve (thread-safe; call from the UI/CLI).</summary>
    public bool Approve(Guid approvalId, ConnectionFeatures? features = null)
    {
        lock (_sync) return _gate.Approve(approvalId, _time.GetUtcNow(), features);
    }

    /// <summary>Host-side deny (thread-safe).</summary>
    public bool Deny(Guid approvalId)
    {
        lock (_sync) return _gate.Deny(approvalId, _time.GetUtcNow());
    }

    public ApprovalOutcome PollApproval(Guid approvalId)
    {
        lock (_sync) return _gate.Poll(approvalId, _time.GetUtcNow());
    }

    public IReadOnlyList<ApprovalRequest> GetPendingApprovals()
    {
        lock (_sync) return _gate.Pending.ToArray();
    }

    private async Task AcceptLoopAsync(CancellationToken cancellationToken)
    {
        TcpListener listener = _listener!;
        while (!cancellationToken.IsCancellationRequested)
        {
            TcpClient client;
            try
            {
                client = await listener.AcceptTcpClientAsync(cancellationToken).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch (ObjectDisposedException)
            {
                break;
            }
            catch (SocketException)
            {
                break;
            }
            _clients.TryAdd(client, 0);
            _ = Task.Run(() => HandleClientSafelyAsync(client, cancellationToken), CancellationToken.None);
        }
    }

    private async Task HandleClientSafelyAsync(TcpClient client, CancellationToken cancellationToken)
    {
        try
        {
            await using NetworkStream network = client.GetStream();
            await using TlsAuthenticatedSession session = await TlsControl.AuthenticateServerAsync(
                network, _identity, _clientValidator, _options.Protocols, cancellationToken).ConfigureAwait(false);
            await HandleMessagesAsync(session, cancellationToken).ConfigureAwait(false);
        }
        catch (OperationCanceledException)
        {
        }
        catch (IOException)
        {
        }
        catch (SocketException)
        {
        }
        catch (System.Security.Authentication.AuthenticationException)
        {
        }
        catch (ControlProtocolException)
        {
        }
        finally
        {
            _clients.TryRemove(client, out _);
            client.Dispose();
        }
    }

    private async Task HandleMessagesAsync(TlsAuthenticatedSession session, CancellationToken cancellationToken)
    {
        string peerId = session.RemoteDeviceId;
        while (!cancellationToken.IsCancellationRequested)
        {
            ControlMessage? message;
            try
            {
                message = await ControlFraming.ReadAsync(session.Stream, cancellationToken).ConfigureAwait(false);
            }
            catch (ControlProtocolException ex)
            {
                await TrySendErrorAsync(session.Stream, null, ex.Code, ex.Message, cancellationToken).ConfigureAwait(false);
                return;
            }
            if (message is null) return;
            bool keepGoing = message.Type switch
            {
                ControlMessageType.RequestConnection => await HandleRequestConnectionAsync(session.Stream, peerId, message, cancellationToken).ConfigureAwait(false),
                ControlMessageType.WatchApproval => await HandleWatchApprovalAsync(session.Stream, peerId, message, cancellationToken).ConfigureAwait(false),
                ControlMessageType.CreateSession => await HandleCreateSessionAsync(session.Stream, peerId, message, cancellationToken).ConfigureAwait(false),
                ControlMessageType.Approve or ControlMessageType.Deny => await HandleRemoteDecisionAsync(session.Stream, peerId, message, cancellationToken).ConfigureAwait(false),
                _ => await SendErrorAsync(session.Stream, message.RequestId, "unexpected_message", "This message type is not accepted by the server.", cancellationToken).ConfigureAwait(false),
            };
            if (!keepGoing) return;
        }
    }

    private async Task<bool> HandleRequestConnectionAsync(Stream stream, string peerId, ControlMessage message, CancellationToken cancellationToken)
    {
        if (string.IsNullOrWhiteSpace(message.RequestId))
            return await SendErrorAsync(stream, null, "invalid_request", "RequestId is required.", cancellationToken);
        if (message.DeviceId is not null && !string.Equals(message.DeviceId, peerId, StringComparison.Ordinal))
            return await SendErrorAsync(stream, message.RequestId, "device_id_mismatch", "DeviceId does not match the certificate identity.", cancellationToken);
        if (string.IsNullOrWhiteSpace(message.DisplayName) || message.DisplayName.Trim().Length > 128)
            return await SendErrorAsync(stream, message.RequestId, "invalid_request", "DisplayName is required (max 128 chars).", cancellationToken);
        ConnectionFeatures requested = (ConnectionFeatures)(message.RequestedFeatures ?? (int)ConnectionFeatures.Default);
        if ((requested & ~ConnectionFeatures.Default) != 0)
            return await SendErrorAsync(stream, message.RequestId, "invalid_features", "Requested features are invalid.", cancellationToken);
        DateTimeOffset now = _time.GetUtcNow();
        if (_options.RequirePairingToken)
        {
            if (_options.PairingOffer is null)
                return await SendErrorAsync(stream, message.RequestId, "pairing_not_configured", "Pairing is not configured.", cancellationToken);
            if (string.IsNullOrEmpty(message.PairingToken))
                return await SendErrorAsync(stream, message.RequestId, "pairing_token_required", "A pairing token is required.", cancellationToken);
            if (!_options.PairingOffer.TryRedeemToken(message.PairingToken, now))
                return await SendErrorAsync(stream, message.RequestId, "pairing_token_invalid", "The pairing token is invalid, expired, or already used.", cancellationToken);
        }
        ApprovalRequest request;
        lock (_sync)
        {
            request = _gate.Request(peerId, message.DisplayName.Trim(), now, requested);
            _approvalOwner[request.Id] = peerId;
            _approvalExpiry[request.Id] = request.ExpiresAt;
        }
        await ControlFraming.WriteAsync(stream, new ControlMessage
        {
            Type = ControlMessageType.RequestConnectionResult,
            RequestId = message.RequestId,
            ApprovalId = request.Id,
            DeviceId = peerId,
            DisplayName = request.DisplayName,
            RequestedFeatures = (int)request.RequestedFeatures,
            Status = "pending",
            ExpiresAtUnix = request.ExpiresAt.ToUnixTimeSeconds(),
        }, cancellationToken).ConfigureAwait(false);
        return true;
    }

    private async Task<bool> HandleWatchApprovalAsync(Stream stream, string peerId, ControlMessage message, CancellationToken cancellationToken)
    {
        string? requestId = message.RequestId;
        if (message.ApprovalId == Guid.Empty) return await SendErrorAsync(stream, requestId, "invalid_request", "ApprovalId is required.", cancellationToken);
        if (!IsApprovalOwnedBy(message.ApprovalId, peerId))
            return await SendErrorAsync(stream, requestId, "unknown_approval", "Approval request was not created by this connection.", cancellationToken);
        DateTimeOffset expiry = GetApprovalExpiry(message.ApprovalId);
        while (true)
        {
            ApprovalOutcome outcome;
            lock (_sync) outcome = _gate.Poll(message.ApprovalId, _time.GetUtcNow());
            if (outcome.Status == ApprovalStatus.Unknown)
                return await SendErrorAsync(stream, requestId, "unknown_approval", "Approval request no longer exists.", cancellationToken);
            await ControlFraming.WriteAsync(stream, new ControlMessage
            {
                Type = ControlMessageType.ApprovalEvent,
                RequestId = requestId,
                ApprovalId = message.ApprovalId,
                Status = outcome.Status.ToString().ToLowerInvariant(),
                Features = (int)outcome.Features,
                ExpiresAtUnix = expiry.ToUnixTimeSeconds(),
            }, cancellationToken).ConfigureAwait(false);
            if (outcome.Status != ApprovalStatus.Pending) return true;
            await Task.Delay(_options.ApprovalPollInterval, cancellationToken).ConfigureAwait(false);
        }
    }

    private async Task<bool> HandleCreateSessionAsync(Stream stream, string peerId, ControlMessage message, CancellationToken cancellationToken)
    {
        if (string.IsNullOrWhiteSpace(message.RequestId))
            return await SendErrorAsync(stream, null, "invalid_request", "RequestId is required.", cancellationToken);
        if (message.ApprovalId == Guid.Empty) return await SendErrorAsync(stream, message.RequestId, "invalid_request", "ApprovalId is required.", cancellationToken);
        if (!IsApprovalOwnedBy(message.ApprovalId, peerId))
            return await SendErrorAsync(stream, message.RequestId, "unknown_approval", "Approval request was not created by this connection.", cancellationToken);
        ApprovalOutcome outcome;
        lock (_sync) outcome = _gate.Poll(message.ApprovalId, _time.GetUtcNow());
        if (outcome.Status != ApprovalStatus.Approved)
        {
            string code = outcome.Status switch
            {
                ApprovalStatus.Pending => "not_approved",
                ApprovalStatus.Denied => "approval_denied",
                ApprovalStatus.Expired => "approval_expired",
                _ => "unknown_approval",
            };
            return await SendErrorAsync(stream, message.RequestId, code, $"Session creation requires an approved connection (status: {outcome.Status.ToString().ToLowerInvariant()}).", cancellationToken);
        }
        if ((outcome.Features & ConnectionFeatures.CanReceiveAudio) == 0)
            return await SendErrorAsync(stream, message.RequestId, "feature_not_granted", "CanReceiveAudio was not granted for this approval.", cancellationToken);
        string codec = string.IsNullOrWhiteSpace(message.Codec) ? "Opus" : message.Codec.Trim();
        if (!string.Equals(codec, "Opus", StringComparison.OrdinalIgnoreCase))
            return await SendErrorAsync(stream, message.RequestId, "unsupported_codec", "Only Opus is supported by the MVP control plane.", cancellationToken);
        int frameMs = message.FrameMs ?? 10;
        if (frameMs is not (5 or 10 or 20))
            return await SendErrorAsync(stream, message.RequestId, "unsupported_frame_ms", "FrameMs must be 5, 10, or 20.", cancellationToken);
        int[] pipelines = message.Pipelines is { Length: > 0 } ? message.Pipelines : new[] { 1, 2 };
        if (pipelines.Length > 16 || pipelines.Any(p => p <= 0) || pipelines.Distinct().Count() != pipelines.Length)
            return await SendErrorAsync(stream, message.RequestId, "invalid_pipelines", "Pipelines must be 1..16 unique positive ids.", cancellationToken);
        byte[] secret = RandomNumberGenerator.GetBytes(32);
        uint sessionId;
        SessionGrant grant;
        lock (_sessionSync)
        {
            do
            {
                sessionId = (uint)RandomNumberGenerator.GetInt32(1, int.MaxValue);
            } while (_sessions.ContainsKey(sessionId));
            grant = new SessionGrant(message.ApprovalId, sessionId, secret, "Opus", frameMs, pipelines);
            _sessions[sessionId] = grant;
        }
        await ControlFraming.WriteAsync(stream, new ControlMessage
        {
            Type = ControlMessageType.CreateSessionResult,
            RequestId = message.RequestId,
            ApprovalId = message.ApprovalId,
            SessionId = grant.SessionId,
            SessionSecret = Convert.ToBase64String(grant.SessionSecret),
            Codec = grant.Codec,
            FrameMs = grant.FrameMs,
            Pipelines = grant.Pipelines.ToArray(),
            Features = (int)outcome.Features,
        }, cancellationToken).ConfigureAwait(false);
        return true;
    }

    private async Task<bool> HandleRemoteDecisionAsync(Stream stream, string peerId, ControlMessage message, CancellationToken cancellationToken)
    {
        if (!_options.AllowRemoteApproval)
            return await SendErrorAsync(stream, message.RequestId, "remote_approval_disabled", "Approval decisions must be made locally on the host.", cancellationToken);
        if (message.ApprovalId == Guid.Empty || !IsApprovalOwnedBy(message.ApprovalId, peerId))
            return await SendErrorAsync(stream, message.RequestId, "unknown_approval", "Approval request was not created by this connection.", cancellationToken);
        bool ok;
        if (message.Type == ControlMessageType.Approve)
        {
            ConnectionFeatures? features = message.Features is null ? null : (ConnectionFeatures)message.Features.Value;
            if (features is not null && (features.Value & ~ConnectionFeatures.Default) != 0)
                return await SendErrorAsync(stream, message.RequestId, "invalid_features", "Requested features are invalid.", cancellationToken);
            ok = Approve(message.ApprovalId, features);
        }
        else
        {
            ok = Deny(message.ApprovalId);
        }
        if (!ok) return await SendErrorAsync(stream, message.RequestId, "approval_not_pending", "Approval is not pending or has expired.", cancellationToken);
        ApprovalOutcome outcome;
        lock (_sync) outcome = _gate.Poll(message.ApprovalId, _time.GetUtcNow());
        await ControlFraming.WriteAsync(stream, new ControlMessage
        {
            Type = ControlMessageType.ApprovalEvent,
            RequestId = message.RequestId,
            ApprovalId = message.ApprovalId,
            Status = outcome.Status.ToString().ToLowerInvariant(),
            Features = (int)outcome.Features,
            ExpiresAtUnix = GetApprovalExpiry(message.ApprovalId).ToUnixTimeSeconds(),
        }, cancellationToken).ConfigureAwait(false);
        return true;
    }

    private bool IsApprovalOwnedBy(Guid approvalId, string peerId)
    {
        lock (_sync) return _approvalOwner.TryGetValue(approvalId, out string? owner) && string.Equals(owner, peerId, StringComparison.Ordinal);
    }

    private DateTimeOffset GetApprovalExpiry(Guid approvalId)
    {
        lock (_sync) return _approvalExpiry.TryGetValue(approvalId, out DateTimeOffset expiry) ? expiry : DateTimeOffset.MinValue;
    }

    private static Task<bool> SendErrorAsync(Stream stream, string? requestId, string code, string message, CancellationToken cancellationToken) =>
        SendErrorCoreAsync(stream, requestId, code, message, cancellationToken);

    private static async Task<bool> SendErrorCoreAsync(Stream stream, string? requestId, string code, string message, CancellationToken cancellationToken)
    {
        await ControlFraming.WriteAsync(stream, new ControlMessage
        {
            Type = ControlMessageType.Error,
            RequestId = requestId,
            Error = code,
            Message = message,
        }, cancellationToken).ConfigureAwait(false);
        return true;
    }

    private static async Task TrySendErrorAsync(Stream stream, string? requestId, string code, string message, CancellationToken cancellationToken)
    {
        try
        {
            await SendErrorCoreAsync(stream, requestId, code, message, cancellationToken).ConfigureAwait(false);
        }
        catch (IOException)
        {
        }
        catch (ObjectDisposedException)
        {
        }
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        try
        {
            _cts?.Cancel();
        }
        catch (ObjectDisposedException)
        {
        }
        try
        {
            _listener?.Stop();
        }
        catch (SocketException)
        {
        }
        foreach (TcpClient client in _clients.Keys)
        {
            try
            {
                client.Dispose();
            }
            catch (Exception)
            {
            }
        }
        if (_acceptTask is not null)
        {
            try
            {
                await _acceptTask.ConfigureAwait(false);
            }
            catch (Exception)
            {
            }
        }
        _cts?.Dispose();
        _listener = null;
    }
}
