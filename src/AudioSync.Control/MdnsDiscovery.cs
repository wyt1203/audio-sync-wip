using System.Collections.Concurrent;
using System.Globalization;
using System.Net;
using Makaretu.Dns;

namespace AudioSync.Control;

/// <summary>
/// mDNS/DNS-SD advertise + browse for _audiosync._tcp using Makaretu.Dns.Multicast 0.27.0.
/// TXT: v=1, id=deviceId, name=displayName, caps=bitmask. Live multicast behavior is not validated in this sandbox;
/// see docs/PROTOCOL.md for status.
/// </summary>
public sealed class MdnsDiscovery : IAsyncDisposable
{
    public const string ServiceType = "_audiosync._tcp";
    public static readonly TimeSpan DefaultBrowseTtl = TimeSpan.FromSeconds(120);

    private readonly ServiceDiscovery _discovery = new();
    private readonly ConcurrentDictionary<string, DiscoveredDevice> _devices = new(StringComparer.Ordinal);
    private readonly object _sync = new();
    private ServiceProfile? _profile;
    private bool _disposed;

    public event Action<DiscoveredDevice>? DeviceSeen;

    public MdnsDiscovery()
    {
        _discovery.ServiceInstanceDiscovered += OnInstanceDiscovered;
    }

    /// <summary>Builds the DNS-SD service profile with TXT v/id/name/caps (public for tests and callers).</summary>
    public static ServiceProfile CreateProfile(DiscoveryBeacon beacon, IEnumerable<IPAddress>? addresses = null)
    {
        DiscoveryBeaconCodec.Validate(beacon);
        // DNS labels are limited to 63 bytes; the full 64-hex deviceId is carried in TXT id.
        string instanceName = "audiosync-" + beacon.DeviceId[..24];
        ServiceProfile profile = new(instanceName, ServiceType, (ushort)beacon.ControlPort, addresses?.ToArray());
        profile.AddProperty("v", "1");
        profile.AddProperty("id", DevicePin.Normalize(beacon.DeviceId));
        profile.AddProperty("name", beacon.Name.Trim());
        profile.AddProperty("caps", ((int)beacon.Capabilities).ToString(CultureInfo.InvariantCulture));
        return profile;
    }

    /// <summary>Advertises the service and sends an unsolicited announcement.</summary>
    public void Announce(DiscoveryBeacon beacon, IEnumerable<IPAddress>? addresses = null)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        ServiceProfile profile = CreateProfile(beacon, addresses);
        lock (_sync)
        {
            if (_profile is not null)
            {
                try { _discovery.Unadvertise(_profile); } catch (Exception) { }
            }
            _discovery.Advertise(profile);
            _discovery.Announce(profile);
            _profile = profile;
        }
    }

    public void StopAdvertising()
    {
        lock (_sync)
        {
            if (_profile is null) return;
            try { _discovery.Unadvertise(_profile); } catch (Exception) { }
            _profile = null;
        }
    }

    /// <summary>Starts a DNS-SD query for _audiosync._tcp; answers arrive via ServiceInstanceDiscovered.</summary>
    public void StartBrowsing()
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        _discovery.QueryServiceInstances(ServiceType);
    }

    public IReadOnlyList<DiscoveredDevice> GetDevices()
    {
        DateTimeOffset now = DateTimeOffset.UtcNow;
        foreach (KeyValuePair<string, DiscoveredDevice> pair in _devices.ToArray())
        {
            if (pair.Value.ExpiresAt <= now) _devices.TryRemove(pair.Key, out _);
        }
        return _devices.Values.OrderBy(d => d.DeviceId, StringComparer.Ordinal).ToArray();
    }

    public IReadOnlyList<DiscoveredDevice> Devices => GetDevices();

    private void OnInstanceDiscovered(object? sender, ServiceInstanceDiscoveryEventArgs e)
    {
        try
        {
            string instance = e.ServiceInstanceName.ToString();
            List<ResourceRecord> records = e.Message.Answers.Concat(e.Message.AdditionalRecords).ToList();
            SRVRecord? srv = records.OfType<SRVRecord>().FirstOrDefault(r => NameEquals(r.Name, e.ServiceInstanceName));
            TXTRecord? txt = records.OfType<TXTRecord>().FirstOrDefault(r => NameEquals(r.Name, e.ServiceInstanceName));
            if (srv is null || txt is null) return;
            string? id = null;
            string? name = null;
            int caps = 0;
            foreach (string item in txt.Strings)
            {
                int eq = item.IndexOf('=');
                if (eq <= 0) continue;
                string key = item[..eq];
                string value = item[(eq + 1)..];
                if (key == "id") { if (DevicePin.TryNormalize(value, out string normalized)) id = normalized; }
                else if (key == "name") name = value;
                else if (key == "caps") int.TryParse(value, NumberStyles.Integer, CultureInfo.InvariantCulture, out caps);
            }
            if (id is null || srv.Port == 0) return;
            IPAddress? address = records.OfType<AddressRecord>()
                .FirstOrDefault(r => srv.Target is not null && NameEquals(r.Name, srv.Target))?.Address;
            address ??= e.RemoteEndPoint?.Address ?? IPAddress.None;
            DateTimeOffset now = DateTimeOffset.UtcNow;
            TimeSpan ttl = srv.TTL > TimeSpan.Zero ? srv.TTL : DefaultBrowseTtl;
            DiscoveredDevice device = new(
                id,
                string.IsNullOrWhiteSpace(name) ? instance : name!.Trim(),
                srv.Port,
                (DiscoveryCapabilities)caps,
                address,
                now,
                now + ttl,
                now.ToUnixTimeSeconds(),
                DiscoverySource.Mdns);
            _devices[id] = device;
            try { DeviceSeen?.Invoke(device); } catch (Exception) { }
        }
        catch (Exception)
        {
            // Ignore malformed mDNS messages; discovery must never crash the host.
        }
    }

    private static bool NameEquals(DomainName left, DomainName right) =>
        string.Equals(left.ToString(), right.ToString(), StringComparison.OrdinalIgnoreCase);

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        try { StopAdvertising(); } catch (Exception) { }
        _discovery.Dispose();
    }

    public ValueTask DisposeAsync()
    {
        Dispose();
        return ValueTask.CompletedTask;
    }
}
