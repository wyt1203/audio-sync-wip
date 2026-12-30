using System.Net;
using System.Net.Sockets;

namespace AudioSync.Control;

/// <summary>Sends periodic discovery beacons over UDP. Default target is broadcast:59210; tests can target 127.0.0.1.</summary>
public sealed class DiscoveryBroadcaster : IAsyncDisposable
{
    public const int DefaultPort = 59210;
    public static readonly TimeSpan DefaultInterval = TimeSpan.FromSeconds(5);

    private readonly DiscoveryBeacon _template;
    private readonly UdpClient _udp;
    private readonly bool _ownsUdp;
    private readonly IPEndPoint[] _targets;
    private readonly TimeProvider _time;
    private readonly CancellationTokenSource _disposeCts = new();
    private CancellationTokenSource? _loopCts;
    private Task? _loop;
    private int _started;
    private int _disposed;
    private long _sentCount;

    public IReadOnlyList<IPEndPoint> Targets => _targets;
    public TimeSpan Interval { get; }
    public long SentCount => Interlocked.Read(ref _sentCount);

    public DiscoveryBroadcaster(
        DiscoveryBeacon beacon,
        IEnumerable<IPEndPoint>? targets = null,
        TimeSpan? interval = null,
        int port = DefaultPort,
        TimeProvider? timeProvider = null,
        UdpClient? udpClient = null)
    {
        DiscoveryBeaconCodec.Validate(beacon);
        if (port is <= 0 or > 65535) throw new ArgumentOutOfRangeException(nameof(port));
        TimeSpan period = interval ?? DefaultInterval;
        if (period <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(interval), "Interval must be positive.");
        _template = beacon;
        Interval = period;
        _time = timeProvider ?? TimeProvider.System;
        IPEndPoint[] list = targets?.ToArray() ?? new[] { new IPEndPoint(IPAddress.Broadcast, port) };
        if (list.Length == 0) throw new ArgumentException("At least one target is required.", nameof(targets));
        _targets = list;
        _udp = udpClient ?? new UdpClient();
        _ownsUdp = udpClient is null;
        _udp.EnableBroadcast = true;
    }

    public async Task StartAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
        if (Interlocked.Exchange(ref _started, 1) != 0) throw new InvalidOperationException("Broadcaster is already started.");
        _loopCts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken, _disposeCts.Token);
        _loop = Task.Run(() => RunAsync(_loopCts.Token), CancellationToken.None);
        await Task.CompletedTask.ConfigureAwait(false);
    }

    /// <summary>Sends one beacon immediately (timestamp is refreshed from the clock). Public for tests/manual announce.</summary>
    public async Task BroadcastOnceAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
        DiscoveryBeacon current = _template with { Timestamp = _time.GetUtcNow().ToUnixTimeSeconds() };
        byte[] payload = DiscoveryBeaconCodec.Encode(current);
        foreach (IPEndPoint target in _targets)
        {
            try
            {
                await _udp.SendAsync(payload, payload.Length, target).WaitAsync(cancellationToken).ConfigureAwait(false);
                Interlocked.Increment(ref _sentCount);
            }
            catch (SocketException)
            {
                // A broadcast target can be unreachable on a given interface; keep sending to the others.
            }
        }
    }

    private async Task RunAsync(CancellationToken cancellationToken)
    {
        while (!cancellationToken.IsCancellationRequested)
        {
            try
            {
                await BroadcastOnceAsync(cancellationToken).ConfigureAwait(false);
                await Task.Delay(Interval, cancellationToken).ConfigureAwait(false);
            }
            catch (OperationCanceledException)
            {
                break;
            }
            catch (ObjectDisposedException)
            {
                break;
            }
        }
    }

    public async Task StopAsync()
    {
        CancellationTokenSource? cts = Interlocked.Exchange(ref _loopCts, null);
        if (cts is null) return;
        try { cts.Cancel(); } catch (ObjectDisposedException) { }
        Task? loop = _loop;
        _loop = null;
        if (loop is not null)
        {
            try { await loop.ConfigureAwait(false); }
            catch (OperationCanceledException) { }
        }
        cts.Dispose();
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        await StopAsync().ConfigureAwait(false);
        _disposeCts.Dispose();
        if (_ownsUdp) _udp.Dispose();
    }
}

/// <summary>Receives UDP discovery beacons, deduplicates by deviceId and expires entries after TTL since last seen.</summary>
public sealed class DiscoveryListener : IAsyncDisposable
{
    public const int DefaultPort = 59210;
    public static readonly TimeSpan DefaultTtl = TimeSpan.FromSeconds(15);

    private readonly object _sync = new();
    private readonly Dictionary<string, DiscoveredDevice> _devices = new(StringComparer.Ordinal);
    private readonly UdpClient _udp;
    private readonly TimeProvider _time;
    private readonly TimeSpan _ttl;
    private readonly TimeSpan _pruneInterval;
    private CancellationTokenSource? _cts;
    private Task? _receiveLoop;
    private Task? _pruneLoop;
    private int _started;
    private int _disposed;

    public int Port { get; }
    public IPAddress BindAddress { get; }
    public TimeSpan Ttl => _ttl;
    public event Action<DiscoveredDevice>? DeviceSeen;
    public event Action<string>? DeviceExpired;

    public DiscoveryListener(int port = DefaultPort, IPAddress? bindAddress = null, TimeSpan? ttl = null, TimeProvider? timeProvider = null)
    {
        if (port is < 0 or > 65535) throw new ArgumentOutOfRangeException(nameof(port));
        TimeSpan ttlValue = ttl ?? DefaultTtl;
        if (ttlValue <= TimeSpan.Zero) throw new ArgumentOutOfRangeException(nameof(ttl), "TTL must be positive.");
        _ttl = ttlValue;
        _time = timeProvider ?? TimeProvider.System;
        BindAddress = bindAddress ?? IPAddress.Any;
        _pruneInterval = TimeSpan.FromMilliseconds(Math.Clamp(_ttl.TotalMilliseconds / 2, 25, 1000));
        _udp = new UdpClient(AddressFamily.InterNetwork);
        try
        {
            _udp.Client.SetSocketOption(SocketOptionLevel.Socket, SocketOptionName.ReuseAddress, true);
            _udp.Client.Bind(new IPEndPoint(BindAddress, port));
            Port = ((IPEndPoint)_udp.Client.LocalEndPoint!).Port;
            _udp.EnableBroadcast = true;
        }
        catch
        {
            _udp.Dispose();
            throw;
        }
    }

    public Task StartAsync(CancellationToken cancellationToken = default)
    {
        ObjectDisposedException.ThrowIf(Volatile.Read(ref _disposed) != 0, this);
        if (Interlocked.Exchange(ref _started, 1) != 0) throw new InvalidOperationException("Listener is already started.");
        _cts = CancellationTokenSource.CreateLinkedTokenSource(cancellationToken);
        _receiveLoop = Task.Run(() => ReceiveLoopAsync(_cts.Token), CancellationToken.None);
        _pruneLoop = Task.Run(() => PruneLoopAsync(_cts.Token), CancellationToken.None);
        return Task.CompletedTask;
    }

    public IReadOnlyList<DiscoveredDevice> GetDevices()
    {
        PruneExpired();
        lock (_sync) return _devices.Values.OrderBy(d => d.DeviceId, StringComparer.Ordinal).ToArray();
    }

    public IReadOnlyList<DiscoveredDevice> Devices => GetDevices();

    public bool TryGet(string? deviceId, out DiscoveredDevice? device)
    {
        device = null;
        if (!DevicePin.TryNormalize(deviceId, out string id)) return false;
        PruneExpired();
        lock (_sync) return _devices.TryGetValue(id, out device);
    }

    private async Task ReceiveLoopAsync(CancellationToken cancellationToken)
    {
        while (!cancellationToken.IsCancellationRequested)
        {
            UdpReceiveResult result;
            try
            {
                result = await _udp.ReceiveAsync(cancellationToken).ConfigureAwait(false);
            }
            catch (OperationCanceledException) { break; }
            catch (ObjectDisposedException) { break; }
            catch (SocketException) { break; }
            if (!DiscoveryBeaconCodec.TryDecode(result.Buffer, out DiscoveryBeacon? beacon) || beacon is null) continue;
            DateTimeOffset now = _time.GetUtcNow();
            DiscoveredDevice device = new(
                beacon.DeviceId, beacon.Name, beacon.ControlPort, beacon.Capabilities,
                result.RemoteEndPoint.Address, now, now + _ttl, beacon.Timestamp, DiscoverySource.UdpBroadcast);
            lock (_sync) _devices[beacon.DeviceId] = device;
            RaiseDeviceSeen(device);
        }
    }

    private async Task PruneLoopAsync(CancellationToken cancellationToken)
    {
        using PeriodicTimer timer = new(_pruneInterval);
        try
        {
            while (await timer.WaitForNextTickAsync(cancellationToken).ConfigureAwait(false))
                PruneExpired();
        }
        catch (OperationCanceledException)
        {
        }
    }

    private void PruneExpired()
    {
        DateTimeOffset now = _time.GetUtcNow();
        List<string>? expired = null;
        lock (_sync)
        {
            foreach (KeyValuePair<string, DiscoveredDevice> pair in _devices.ToArray())
            {
                if (pair.Value.ExpiresAt > now) continue;
                _devices.Remove(pair.Key);
                (expired ??= new List<string>()).Add(pair.Key);
            }
        }
        if (expired is null) return;
        foreach (string id in expired) RaiseDeviceExpired(id);
    }

    private void RaiseDeviceSeen(DiscoveredDevice device)
    {
        try { DeviceSeen?.Invoke(device); }
        catch (Exception) { /* subscriber failures must not stop discovery */ }
    }

    private void RaiseDeviceExpired(string deviceId)
    {
        try { DeviceExpired?.Invoke(deviceId); }
        catch (Exception) { }
    }

    public async ValueTask DisposeAsync()
    {
        if (Interlocked.Exchange(ref _disposed, 1) != 0) return;
        CancellationTokenSource? cts = _cts;
        if (cts is not null)
        {
            try { cts.Cancel(); } catch (ObjectDisposedException) { }
        }
        _udp.Dispose();
        Task? receive = _receiveLoop;
        Task? prune = _pruneLoop;
        foreach (Task? task in new[] { receive, prune })
        {
            if (task is null) continue;
            try { await task.ConfigureAwait(false); }
            catch (OperationCanceledException) { }
            catch (ObjectDisposedException) { }
        }
        cts?.Dispose();
    }
}
