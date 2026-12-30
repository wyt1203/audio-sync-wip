using AudioSync.Control;
using AudioSync.Core.Control;

namespace AudioSync.Control.Tests;

public class TrustedDeviceStoreTests
{
    private static string NewTempPath()
    {
        string dir = Path.Combine(AppContext.BaseDirectory, "test-data", Guid.NewGuid().ToString("N"));
        Directory.CreateDirectory(dir);
        return Path.Combine(dir, "trusted.json");
    }

    private static void Cleanup(string path)
    {
        try
        {
            string? dir = Path.GetDirectoryName(path);
            if (!string.IsNullOrEmpty(dir) && Directory.Exists(dir)) Directory.Delete(dir, recursive: true);
        }
        catch (Exception)
        {
        }
    }

    [Fact]
    public void Add_Update_List_Reload_Revoke_Persist_Without_Secrets()
    {
        string path = NewTempPath();
        try
        {
            DateTimeOffset t0 = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);
            TrustedDeviceStore store = new(path);
            TrustedDevice phone = store.Add(new string('a', 64), "Phone", ConnectionFeatures.CanReceiveAudio, t0);
            TrustedDevice tablet = store.Add(new string('b', 64), "Tablet", ConnectionFeatures.CanReceiveAudio | ConnectionFeatures.CanSendAudio, t0.AddMinutes(1));
            Assert.True(store.IsApproved(phone.DeviceId));
            Assert.True(store.IsApproved(tablet.DeviceId));
            Assert.False(store.IsApproved(new string('c', 64)));
            Assert.Equal(2, store.List().Count);
            TrustedDevice updated = store.Update(phone.DeviceId, name: "Phone 2", features: ConnectionFeatures.Default, lastSeen: t0.AddHours(1));
            Assert.Equal("Phone 2", updated.Name);
            Assert.Equal(ConnectionFeatures.Default, updated.Features);
            Assert.Equal(t0.AddHours(1), updated.LastSeen);
            Assert.Equal(ConnectionFeatures.Default, store.Find(phone.DeviceId)!.Features);

            TrustedDeviceStore reloaded = new(path);
            Assert.Equal(2, reloaded.List().Count);
            Assert.True(reloaded.IsApproved(phone.DeviceId));
            Assert.Equal("Phone 2", reloaded.Find(phone.DeviceId)!.Name);
            Assert.Equal(t0.AddHours(1), reloaded.Find(phone.DeviceId)!.LastSeen);
            Assert.Equal(ConnectionFeatures.CanReceiveAudio | ConnectionFeatures.CanSendAudio, reloaded.Find(tablet.DeviceId)!.Features);

            string json = File.ReadAllText(path);
            Assert.Contains("\"deviceId\"", json);
            Assert.False(json.Contains("secret", StringComparison.OrdinalIgnoreCase));
            Assert.Empty(Directory.GetFiles(Path.GetDirectoryName(path)!, "*.tmp-*"));

            Assert.True(reloaded.Revoke(phone.DeviceId));
            Assert.False(reloaded.Revoke(phone.DeviceId));
            Assert.False(reloaded.IsApproved(phone.DeviceId));
            TrustedDeviceStore reloaded2 = new(path);
            Assert.False(reloaded2.IsApproved(phone.DeviceId));
            Assert.True(reloaded2.IsApproved(tablet.DeviceId));
            Assert.Single(reloaded2.List());
        }
        finally
        {
            Cleanup(path);
        }
    }

    [Fact]
    public void CorruptFile_IsTolerated_And_Store_RemainsWritable()
    {
        string path = NewTempPath();
        try
        {
            File.WriteAllText(path, "{ this is not valid json");
            TrustedDeviceStore store = new(path);
            Assert.Empty(store.List());
            Assert.NotNull(store.LastLoadError);
            Assert.NotNull(store.LastQuarantinedFile);
            Assert.True(File.Exists(store.LastQuarantinedFile));
            TrustedDevice device = store.Add(new string('d', 64), "Recovered", ConnectionFeatures.CanReceiveAudio);
            Assert.True(store.IsApproved(device.DeviceId));
            TrustedDeviceStore reloaded = new(path);
            Assert.True(reloaded.IsApproved(device.DeviceId));
            Assert.Single(reloaded.List());
        }
        finally
        {
            Cleanup(path);
        }
    }

    [Fact]
    public void InvalidInputs_AreRejected()
    {
        string path = NewTempPath();
        try
        {
            TrustedDeviceStore store = new(path);
            Assert.Throws<ArgumentException>(() => store.Add("not-a-device-id", "Phone"));
            Assert.Throws<ArgumentException>(() => store.Add(new string('a', 64), " "));
            Assert.Throws<ArgumentOutOfRangeException>(() => store.Add(new string('a', 64), "Phone", (ConnectionFeatures)1024));
            Assert.Throws<KeyNotFoundException>(() => store.Update(new string('f', 64), name: "Missing"));
            Assert.False(store.Revoke("bad-id"));
            Assert.Null(store.Find("bad-id"));
            Assert.False(store.IsApproved("bad-id"));
            Assert.Empty(store.List());
        }
        finally
        {
            Cleanup(path);
        }
    }
}
