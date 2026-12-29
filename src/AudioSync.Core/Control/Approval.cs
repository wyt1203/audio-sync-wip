namespace AudioSync.Core.Control;

[Flags]
public enum ConnectionFeatures
{
    None = 0,
    CanReceiveAudio = 1,
    CanSendAudio = 2,
    Default = CanReceiveAudio | CanSendAudio,
}

public enum ApprovalStatus { Pending, Approved, Denied, Expired, Unknown }

public sealed record ApprovalRequest(Guid Id, string DeviceId, string DisplayName, DateTimeOffset CreatedAt, DateTimeOffset ExpiresAt, ConnectionFeatures RequestedFeatures);

public sealed record ApprovalOutcome(ApprovalStatus Status, ConnectionFeatures Features);

/// <summary>Host-side first-connection approval. Requests expire after a fixed timeout (default 5 minutes).</summary>
public sealed class HostApprovalGate
{
    private readonly TimeSpan _timeout;
    private readonly Dictionary<Guid, ApprovalRequest> _pending = new();
    private readonly Dictionary<Guid, ApprovalOutcome> _decided = new();

    public HostApprovalGate(TimeSpan? timeout = null)
    {
        _timeout = timeout ?? TimeSpan.FromMinutes(5);
        if (_timeout <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(timeout), "Approval timeout must be positive.");
    }

    public TimeSpan Timeout => _timeout;
    public int PendingCount => _pending.Count;
    public IReadOnlyCollection<ApprovalRequest> Pending => _pending.Values;

    public ApprovalRequest Request(string deviceId, string displayName, DateTimeOffset now, ConnectionFeatures requestedFeatures = ConnectionFeatures.Default)
    {
        if (string.IsNullOrWhiteSpace(deviceId)) throw new ArgumentException("deviceId is required.", nameof(deviceId));
        if ((requestedFeatures & ~ConnectionFeatures.Default) != 0) throw new ArgumentOutOfRangeException(nameof(requestedFeatures));
        ApprovalRequest request = new(Guid.NewGuid(), deviceId, displayName ?? string.Empty, now, now.Add(_timeout), requestedFeatures);
        _pending[request.Id] = request;
        return request;
    }

    public bool Approve(Guid requestId, DateTimeOffset now, ConnectionFeatures? features = null)
    {
        if (!_pending.TryGetValue(requestId, out ApprovalRequest? request)) return false;
        _pending.Remove(requestId);
        if (now >= request.ExpiresAt) { _decided[requestId] = new ApprovalOutcome(ApprovalStatus.Expired, ConnectionFeatures.None); return false; }
        ConnectionFeatures granted = features ?? request.RequestedFeatures;
        if ((granted & ~ConnectionFeatures.Default) != 0) throw new ArgumentOutOfRangeException(nameof(features));
        granted &= request.RequestedFeatures;
        _decided[requestId] = new ApprovalOutcome(ApprovalStatus.Approved, granted);
        return true;
    }

    public bool Deny(Guid requestId, DateTimeOffset now)
    {
        if (!_pending.TryGetValue(requestId, out ApprovalRequest? request)) return false;
        _pending.Remove(requestId);
        if (now >= request.ExpiresAt) { _decided[requestId] = new ApprovalOutcome(ApprovalStatus.Expired, ConnectionFeatures.None); return false; }
        _decided[requestId] = new ApprovalOutcome(ApprovalStatus.Denied, ConnectionFeatures.None);
        return true;
    }

    public ApprovalOutcome Poll(Guid requestId, DateTimeOffset now)
    {
        if (_decided.TryGetValue(requestId, out ApprovalOutcome? outcome)) return outcome;
        if (!_pending.TryGetValue(requestId, out ApprovalRequest? request)) return new ApprovalOutcome(ApprovalStatus.Unknown, ConnectionFeatures.None);
        if (now >= request.ExpiresAt)
        {
            _pending.Remove(requestId);
            ApprovalOutcome expired = new(ApprovalStatus.Expired, ConnectionFeatures.None);
            _decided[requestId] = expired;
            return expired;
        }
        return new ApprovalOutcome(ApprovalStatus.Pending, request.RequestedFeatures);
    }
}
