using System.Net;
using System.Text.Json;
using System.Text.Json.Serialization;

namespace AudioSync.Control;

[Flags]
public enum DiscoveryCapabilities
{
    None = 0,
    Host = 1,
    Receiver = 2,
    PairingRequired = 4,
    Tls = 8,
    Default = Host | Receiver | Tls,
}

public enum DiscoverySource
{
    UdpBroadcast = 0,
    Mdns = 1,
}

/// <summary>UDP discovery beacon payload (v=1).</summary>
public sealed record DiscoveryBeacon(string DeviceId, string Name, int ControlPort, DiscoveryCapabilities Capabilities, long Timestamp);

/// <summary>A device observed by UDP discovery or mDNS.</summary>
public sealed record DiscoveredDevice(
    string DeviceId,
    string Name,
    int ControlPort,
    DiscoveryCapabilities Capabilities,
    IPAddress Address,
    DateTimeOffset LastSeen,
    DateTimeOffset ExpiresAt,
    long BeaconTimestamp,
    DiscoverySource Source);

/// <summary>Beacon wire codec: compact UTF-8 JSON with v=1, id, name, port, caps, ts. Max datagram 1024 bytes.</summary>
public static class DiscoveryBeaconCodec
{
    public const int Version = 1;
    public const int MaxDatagramBytes = 1024;
    private const DiscoveryCapabilities AllCapabilities = DiscoveryCapabilities.Host | DiscoveryCapabilities.Receiver | DiscoveryCapabilities.PairingRequired | DiscoveryCapabilities.Tls;

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    private sealed class BeaconWire
    {
        [JsonPropertyName("v")] public int Version { get; set; }
        [JsonPropertyName("id")] public string? DeviceId { get; set; }
        [JsonPropertyName("name")] public string? Name { get; set; }
        [JsonPropertyName("port")] public int ControlPort { get; set; }
        [JsonPropertyName("caps")] public int Capabilities { get; set; }
        [JsonPropertyName("ts")] public long Timestamp { get; set; }
    }

    public static byte[] Encode(DiscoveryBeacon beacon)
    {
        Validate(beacon);
        BeaconWire wire = new()
        {
            Version = Version,
            DeviceId = DevicePin.Normalize(beacon.DeviceId),
            Name = beacon.Name.Trim(),
            ControlPort = beacon.ControlPort,
            Capabilities = (int)beacon.Capabilities,
            Timestamp = beacon.Timestamp,
        };
        byte[] data = JsonSerializer.SerializeToUtf8Bytes(wire, JsonOptions);
        if (data.Length > MaxDatagramBytes) throw new ArgumentException("Beacon exceeds the maximum datagram size.", nameof(beacon));
        return data;
    }

    public static DiscoveryBeacon Decode(ReadOnlySpan<byte> datagram)
    {
        if (!TryDecode(datagram, out DiscoveryBeacon? beacon) || beacon is null) throw new FormatException("Invalid discovery beacon.");
        return beacon;
    }

    public static bool TryDecode(ReadOnlySpan<byte> datagram, out DiscoveryBeacon? beacon)
    {
        beacon = null;
        if (datagram.Length == 0 || datagram.Length > MaxDatagramBytes) return false;
        try
        {
            BeaconWire? wire = JsonSerializer.Deserialize<BeaconWire>(datagram, JsonOptions);
            if (wire is null || wire.Version != Version) return false;
            if (!DevicePin.TryNormalize(wire.DeviceId, out string id)) return false;
            if (!TryValidateName(wire.Name, out string name)) return false;
            if (wire.ControlPort is <= 0 or > 65535) return false;
            if (wire.Capabilities < 0 || (wire.Capabilities & ~(int)AllCapabilities) != 0) return false;
            if (wire.Timestamp <= 0) return false;
            beacon = new DiscoveryBeacon(id, name, wire.ControlPort, (DiscoveryCapabilities)wire.Capabilities, wire.Timestamp);
            return true;
        }
        catch (JsonException)
        {
            return false;
        }
        catch (ArgumentException)
        {
            return false;
        }
    }

    internal static void Validate(DiscoveryBeacon beacon)
    {
        ArgumentNullException.ThrowIfNull(beacon);
        if (!DevicePin.TryNormalize(beacon.DeviceId, out _)) throw new ArgumentException("DeviceId must be 64 hexadecimal characters.", nameof(beacon));
        if (!TryValidateName(beacon.Name, out _)) throw new ArgumentException("Name is required (max 128 chars, no control characters).", nameof(beacon));
        if (beacon.ControlPort is <= 0 or > 65535) throw new ArgumentOutOfRangeException(nameof(beacon), "ControlPort must be 1..65535.");
        if (beacon.Capabilities < 0 || (beacon.Capabilities & ~AllCapabilities) != 0) throw new ArgumentOutOfRangeException(nameof(beacon), "Capabilities contain unknown bits.");
        if (beacon.Timestamp <= 0) throw new ArgumentOutOfRangeException(nameof(beacon), "Timestamp must be a positive Unix timestamp.");
    }

    internal static bool TryValidateName(string? value, out string name)
    {
        name = string.Empty;
        if (string.IsNullOrWhiteSpace(value)) return false;
        string trimmed = value.Trim();
        if (trimmed.Length > 128 || trimmed.Any(char.IsControl)) return false;
        name = trimmed;
        return true;
    }
}
