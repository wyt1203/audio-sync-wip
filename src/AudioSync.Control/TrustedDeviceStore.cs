using System.Text.Json;
using System.Text.Json.Serialization;
using AudioSync.Core.Control;

namespace AudioSync.Control;

/// <summary>Persisted trusted device. Contains no session secrets; only identity, granted features and timestamps.</summary>
public sealed record TrustedDevice(
    string DeviceId,
    string Name,
    ConnectionFeatures Features,
    DateTimeOffset ApprovedAt,
    DateTimeOffset? LastSeen);

/// <summary>
/// JSON-backed trusted device store. Writes are atomic (temp file + move); corrupt files are quarantined and
/// treated as empty instead of crashing. All members are thread-safe.
/// </summary>
public sealed class TrustedDeviceStore
{
    private sealed class StoreDocument
    {
        public int Version { get; set; } = 1;
        public List<TrustedDevice> Devices { get; set; } = new();
    }

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        WriteIndented = true,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
        Converters = { new JsonStringEnumConverter() },
    };

    private readonly object _sync = new();
    private readonly string _filePath;
    private readonly TimeProvider _time;
    private readonly Dictionary<string, TrustedDevice> _devices = new(StringComparer.Ordinal);

    public string FilePath => _filePath;
    public string? LastLoadError { get; private set; }
    public string? LastQuarantinedFile { get; private set; }

    public TrustedDeviceStore(string filePath, TimeProvider? timeProvider = null)
    {
        if (string.IsNullOrWhiteSpace(filePath)) throw new ArgumentException("File path is required.", nameof(filePath));
        _filePath = Path.GetFullPath(filePath);
        _time = timeProvider ?? TimeProvider.System;
        lock (_sync) Load();
    }

    public IReadOnlyList<TrustedDevice> List()
    {
        lock (_sync)
        {
            return _devices.Values
                .OrderBy(d => d.Name, StringComparer.OrdinalIgnoreCase)
                .ThenBy(d => d.DeviceId, StringComparer.Ordinal)
                .ToArray();
        }
    }

    public TrustedDevice? Find(string? deviceId)
    {
        if (!DevicePin.TryNormalize(deviceId, out string id)) return null;
        lock (_sync) return _devices.TryGetValue(id, out TrustedDevice? device) ? device : null;
    }

    public bool IsApproved(string? deviceId)
    {
        if (!DevicePin.TryNormalize(deviceId, out string id)) return false;
        lock (_sync) return _devices.ContainsKey(id);
    }

    /// <summary>Adds or replaces a trusted device (approval grants the supplied feature bits).</summary>
    public TrustedDevice Add(string deviceId, string name, ConnectionFeatures features = ConnectionFeatures.Default, DateTimeOffset? approvedAt = null)
    {
        string id = DevicePin.Normalize(deviceId);
        string cleanName = ValidateName(name);
        ValidateFeatures(features);
        TrustedDevice device = new(id, cleanName, features, (approvedAt ?? _time.GetUtcNow()).ToUniversalTime(), null);
        lock (_sync)
        {
            _devices[id] = device;
            Save();
        }
        return device;
    }

    /// <summary>Updates name, granted features and/or lastSeen for an existing trusted device. Throws KeyNotFoundException if absent.</summary>
    public TrustedDevice Update(string deviceId, string? name = null, ConnectionFeatures? features = null, DateTimeOffset? lastSeen = null)
    {
        string id = DevicePin.Normalize(deviceId);
        string? cleanName = name is null ? null : ValidateName(name);
        if (features is not null) ValidateFeatures(features.Value);
        lock (_sync)
        {
            if (!_devices.TryGetValue(id, out TrustedDevice? existing)) throw new KeyNotFoundException("Device is not in the trusted store.");
            TrustedDevice updated = existing with
            {
                Name = cleanName ?? existing.Name,
                Features = features ?? existing.Features,
                LastSeen = lastSeen is null ? existing.LastSeen : lastSeen.Value.ToUniversalTime(),
            };
            _devices[id] = updated;
            Save();
            return updated;
        }
    }

    public bool Revoke(string? deviceId)
    {
        if (!DevicePin.TryNormalize(deviceId, out string id)) return false;
        lock (_sync)
        {
            if (!_devices.Remove(id)) return false;
            Save();
            return true;
        }
    }

    private static string ValidateName(string? name)
    {
        if (!DiscoveryBeaconCodec.TryValidateName(name, out string clean)) throw new ArgumentException("Name is required (max 128 chars, no control characters).", nameof(name));
        return clean;
    }

    private static void ValidateFeatures(ConnectionFeatures features)
    {
        if ((features & ~ConnectionFeatures.Default) != 0) throw new ArgumentOutOfRangeException(nameof(features), "Features contain unknown bits.");
    }

    private void Load()
    {
        LastLoadError = null;
        LastQuarantinedFile = null;
        if (!File.Exists(_filePath)) return;
        try
        {
            byte[] data = File.ReadAllBytes(_filePath);
            if (data.Length == 0) return;
            StoreDocument? document = JsonSerializer.Deserialize<StoreDocument>(data, JsonOptions);
            if (document is null || document.Version != 1) throw new JsonException("Unsupported trusted-store document version.");
            foreach (TrustedDevice? raw in document.Devices ?? new List<TrustedDevice>())
            {
                if (raw is null || !DevicePin.TryNormalize(raw.DeviceId, out string id)) continue;
                if (!DiscoveryBeaconCodec.TryValidateName(raw.Name, out string name)) continue;
                if ((raw.Features & ~ConnectionFeatures.Default) != 0) continue;
                _devices[id] = raw with { DeviceId = id, Name = name, ApprovedAt = raw.ApprovedAt.ToUniversalTime(), LastSeen = raw.LastSeen?.ToUniversalTime() };
            }
        }
        catch (Exception ex) when (ex is JsonException or IOException or UnauthorizedAccessException or NotSupportedException)
        {
            LastLoadError = ex.Message;
            _devices.Clear();
            QuarantineCorruptFile();
        }
    }

    private void QuarantineCorruptFile()
    {
        try
        {
            if (!File.Exists(_filePath)) return;
            string quarantine = _filePath + ".corrupt-" + _time.GetUtcNow().ToUnixTimeMilliseconds();
            int suffix = 0;
            while (File.Exists(quarantine)) quarantine = _filePath + ".corrupt-" + _time.GetUtcNow().ToUnixTimeMilliseconds() + "-" + (++suffix);
            File.Move(_filePath, quarantine, overwrite: false);
            LastQuarantinedFile = quarantine;
        }
        catch (Exception)
        {
            // Keep the original corrupt file if it cannot be moved; the store still starts empty.
        }
    }

    private void Save()
    {
        string? directory = Path.GetDirectoryName(_filePath);
        if (!string.IsNullOrEmpty(directory)) Directory.CreateDirectory(directory);
        StoreDocument document = new()
        {
            Version = 1,
            Devices = _devices.Values.OrderBy(d => d.DeviceId, StringComparer.Ordinal).ToList(),
        };
        byte[] bytes = JsonSerializer.SerializeToUtf8Bytes(document, JsonOptions);
        string temp = _filePath + ".tmp-" + Guid.NewGuid().ToString("N");
        try
        {
            using (FileStream stream = new(temp, FileMode.CreateNew, FileAccess.Write, FileShare.None))
            {
                stream.Write(bytes, 0, bytes.Length);
                stream.Flush(flushToDisk: true);
            }
            File.Move(temp, _filePath, overwrite: true);
        }
        finally
        {
            try { if (File.Exists(temp)) File.Delete(temp); }
            catch (Exception) { }
        }
    }
}
