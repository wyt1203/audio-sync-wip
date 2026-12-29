using AudioSync.Control;

namespace AudioSync.Control.Tests;

public class PairingTests
{
    [Fact]
    public void PairingQr_RoundTrips_AndRejectsMalformedPayloads()
    {
        string id = new('a', 64);
        string token = Convert.ToBase64String(Enumerable.Range(0, 32).Select(i => (byte)i).ToArray()).Replace('+', '-').Replace('/', '_').TrimEnd('=');
        PairingQrPayload payload = new("192.168.1.50", 38470, id, token, 1_900_000_000);
        string uri = PairingQr.Encode(payload);
        Assert.StartsWith("audiosync://pair?", uri);
        PairingQrPayload parsed = PairingQr.Parse(uri);
        Assert.Equal(payload, parsed);
        Assert.Equal(1_900_000_000, parsed.ExpiresAtUnix);
        Assert.True(PairingQr.TryParse(uri, out PairingQrPayload? parsed2));
        Assert.Equal(id, parsed2!.DeviceId);
        Assert.False(PairingQr.TryParse("https://example.com/pair", out _));
        Assert.False(PairingQr.TryParse("audiosync://pair?host=x&id=bad&t=x&exp=1", out _));
        Assert.Throws<FormatException>(() => PairingQr.Parse("audiosync://pair?host=hostonly&id=" + id + "&t=t&exp=1"));
        PairingQrPayload v6 = payload with { Host = "fe80::1" };
        Assert.Equal(v6.Host, PairingQr.Parse(PairingQr.Encode(v6)).Host);
        Assert.Equal(v6.Port, PairingQr.Parse(PairingQr.Encode(v6)).Port);
    }

    [Fact]
    public void PairingOffer_TokenAndCode_AreOneTime_AndExpire()
    {
        DateTimeOffset now = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);
        PairingOffer offer = PairingOffer.Create(new string('b', 64), "10.0.0.2", 38470, TimeSpan.FromMinutes(2), now);
        Assert.False(offer.TryRedeemToken("wrong", now));
        Assert.False(offer.IsRedeemed);
        Assert.Equal(offer.Token, PairingQr.Parse(offer.Uri).Token);
        Assert.True(offer.TryRedeemToken(offer.Token, now.AddSeconds(30)));
        Assert.True(offer.IsRedeemed);
        Assert.False(offer.TryRedeemToken(offer.Token, now.AddSeconds(31)));
        Assert.False(offer.TryRedeemCode(offer.Code, now.AddSeconds(31)));

        PairingOffer offer2 = PairingOffer.Create(new string('c', 64), "10.0.0.3", 38470, TimeSpan.FromMinutes(2), now);
        string wrongCode = offer2.Code == "000000" ? "000001" : "000000";
        Assert.False(offer2.TryRedeemCode(wrongCode, now));
        Assert.Equal(1, offer2.Attempts);
        Assert.True(offer2.TryRedeemCode(offer2.Code, now.AddSeconds(5)));
        Assert.True(offer2.IsRedeemed);
        Assert.False(offer2.TryRedeemToken(offer2.Token, now.AddSeconds(6)));

        PairingOffer expired = PairingOffer.Create(new string('d', 64), "10.0.0.4", 38470, TimeSpan.FromMinutes(1), now);
        Assert.False(expired.TryRedeemToken(expired.Token, now.AddMinutes(1)));
        Assert.True(PairingQr.Parse(expired.Uri).IsExpired(now.AddMinutes(1)));
        Assert.Throws<ArgumentException>(() => PairingOffer.Create("bad-id", "10.0.0.5", 38470, TimeSpan.FromMinutes(1), now));
    }
}
