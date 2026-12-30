using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Text;
using AudioSync.Control;

namespace AudioSync.Control.Tests;

public class DiscoveryTests
{
    private static async Task WaitUntilAsync(Func<bool> condition, TimeSpan timeout, string message)
    {
        Stopwatch sw = Stopwatch.StartNew();
        while (!condition())
        {
            if (sw.Elapsed >= timeout) Assert.Fail("Timed out: " + message);
            await Task.Delay(25);
        }
    }

    [Fact]
    public void Beacon_Codec_RoundTrips_AndRejectsInvalidPayloads()
    {
        DiscoveryBeacon beacon = new(new string('a', 64), "Living Room PC", 29150, DiscoveryCapabilities.Host | DiscoveryCapabilities.Tls, 1_900_000_000);
        byte[] data = DiscoveryBeaconCodec.Encode(beacon);
        Assert.Equal(beacon, DiscoveryBeaconCodec.Decode(data));
        Assert.True(DiscoveryBeaconCodec.TryDecode(data, out DiscoveryBeacon? decoded));
        Assert.Equal(beacon, decoded);
        Assert.False(DiscoveryBeaconCodec.TryDecode(new byte[] { 1, 2, 3 }, out _));
        Assert.False(DiscoveryBeaconCodec.TryDecode(Encoding.UTF8.GetBytes("{\"v\":2,\"id\":\"" + new string('a', 64) + "\",\"name\":\"x\",\"port\":29150,\"caps\":1,\"ts\":1}"), out _));
        Assert.False(DiscoveryBeaconCodec.TryDecode(Encoding.UTF8.GetBytes("{\"v\":1,\"id\":\"bad\",\"name\":\"x\",\"port\":29150,\"caps\":1,\"ts\":1}"), out _));
        Assert.False(DiscoveryBeaconCodec.TryDecode(Encoding.UTF8.GetBytes("{\"v\":1,\"id\":\"" + new string('a', 64) + "\",\"name\":\"x\",\"port\":0,\"caps\":1,\"ts\":1}"), out _));
        Assert.Throws<ArgumentException>(() => DiscoveryBeaconCodec.Encode(beacon with { DeviceId = "bad" }));
        Assert.ThrowsAny<ArgumentException>(() => DiscoveryBeaconCodec.Encode(beacon with { Name = " " }));
        Assert.ThrowsAny<ArgumentException>(() => DiscoveryBeaconCodec.Encode(beacon with { ControlPort = 70000 }));
    }

    [Fact]
    public async Task Udp_Broadcaster_Listener_Discovers_Updates_And_Expires()
    {
        await using DiscoveryListener listener = new(port: 0, bindAddress: IPAddress.Loopback, ttl: TimeSpan.FromMilliseconds(300));
        await listener.StartAsync();
        DiscoveryBeacon first = new(new string('b', 64), "Desk PC", 29150, DiscoveryCapabilities.Host | DiscoveryCapabilities.Tls, DateTimeOffset.UtcNow.ToUnixTimeSeconds());
        IPEndPoint target = new(IPAddress.Loopback, listener.Port);
        await using DiscoveryBroadcaster broadcaster = new(first, new[] { target }, TimeSpan.FromMilliseconds(40));
        await broadcaster.StartAsync();
        await WaitUntilAsync(() => listener.TryGet(first.DeviceId, out _), TimeSpan.FromSeconds(3), "listener did not receive the UDP beacon");
        Assert.True(listener.TryGet(first.DeviceId, out DiscoveredDevice? found));
        Assert.Equal("Desk PC", found!.Name);
        Assert.Equal(29150, found.ControlPort);
        Assert.Equal(IPAddress.Loopback, found.Address);
        Assert.Equal(first.Capabilities, found.Capabilities);
        Assert.Equal(DiscoverySource.UdpBroadcast, found.Source);
        Assert.True(broadcaster.SentCount > 0);
        await broadcaster.StopAsync();

        DiscoveryBeacon updated = first with { Name = "Desk PC 2", ControlPort = 29151, Capabilities = DiscoveryCapabilities.Receiver };
        await using DiscoveryBroadcaster broadcaster2 = new(updated, new[] { target }, TimeSpan.FromMilliseconds(40));
        await broadcaster2.StartAsync();
        await WaitUntilAsync(() => listener.TryGet(first.DeviceId, out DiscoveredDevice? d) && d!.Name == "Desk PC 2" && d.ControlPort == 29151, TimeSpan.FromSeconds(3), "device update was not applied");
        Assert.Equal(DiscoveryCapabilities.Receiver, listener.GetDevices().Single(d => d.DeviceId == first.DeviceId).Capabilities);
        await broadcaster2.StopAsync();

        await WaitUntilAsync(() => !listener.TryGet(first.DeviceId, out _), TimeSpan.FromSeconds(3), "device did not expire after TTL");
        Assert.Empty(listener.GetDevices());
    }

    [Fact]
    public void MdnsProfile_Contains_Version_Id_Name_And_SrvPort()
    {
        DiscoveryBeacon beacon = new(new string('e', 64), "Studio Mac", 29150, DiscoveryCapabilities.Host | DiscoveryCapabilities.Tls, 1_900_000_000);
        Makaretu.Dns.ServiceProfile profile = MdnsDiscovery.CreateProfile(beacon, new[] { IPAddress.Loopback });
        Makaretu.Dns.TXTRecord txt = profile.Resources.OfType<Makaretu.Dns.TXTRecord>().Single();
        Assert.Contains("v=1", txt.Strings);
        Assert.Contains("id=" + beacon.DeviceId, txt.Strings);
        Assert.Contains("name=" + beacon.Name, txt.Strings);
        Assert.Contains("caps=" + ((int)beacon.Capabilities), txt.Strings);
        Makaretu.Dns.SRVRecord srv = profile.Resources.OfType<Makaretu.Dns.SRVRecord>().Single();
        Assert.Equal(beacon.ControlPort, srv.Port);
        Assert.Contains("_audiosync._tcp", profile.QualifiedServiceName.ToString());
    }
}
