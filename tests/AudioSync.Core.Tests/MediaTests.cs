using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using AudioSync.Core.Control;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

namespace AudioSync.Core.Tests;

public class MediaPacketTests
{
    private static MediaHeader SampleHeader(ushort payloadLength = 120) =>
        new(PacketType.Nack, MediaFlags.Fec | MediaFlags.Retransmit, CodecId.Opus, FrameDuration.Ms10, payloadLength, 0x12345678u, 7, 2, 0xAABBCCDDu, 0x11223344u);

    [Fact]
    public void Header_RoundTrips_AllFields()
    {
        MediaHeader header = SampleHeader();
        byte[] buffer = new byte[MediaHeader.Size];
        header.Write(buffer);
        Assert.True(MediaHeader.TryParse(buffer, out MediaHeader parsed, out string error));
        Assert.Equal(string.Empty, error);
        Assert.Equal(PacketType.Nack, parsed.Type);
        Assert.Equal(MediaFlags.Fec | MediaFlags.Retransmit, parsed.Flags);
        Assert.Equal(CodecId.Opus, parsed.Codec);
        Assert.Equal(FrameDuration.Ms10, parsed.Frame);
        Assert.Equal((ushort)120, parsed.PayloadLength);
        Assert.Equal(0x12345678u, parsed.SessionId);
        Assert.Equal((ushort)7, parsed.PipelineId);
        Assert.Equal((ushort)2, parsed.StreamId);
        Assert.Equal(0xAABBCCDDu, parsed.Sequence);
        Assert.Equal(0x11223344u, parsed.Timestamp);
    }

    [Fact]
    public void Header_IsBigEndian_AndVersionIsInTopBits()
    {
        byte[] buffer = new byte[MediaHeader.Size];
        SampleHeader().Write(buffer);
        Assert.Equal((byte)((1 << 6) | (2 << 4) | 6), buffer[0]);
        Assert.Equal((byte)((0 << 4) | 1), buffer[1]);
        Assert.Equal((byte)0x00, buffer[2]);
        Assert.Equal((byte)0x78, buffer[3]);
        Assert.Equal((byte)0x12, buffer[4]);
        Assert.Equal((byte)0xAA, buffer[12]);
        Assert.Equal((byte)0x11, buffer[16]);
        Assert.Equal((byte)0x44, buffer[19]);
    }

    [Theory]
    [InlineData(0)]
    [InlineData(7)]
    [InlineData(19)]
    public void Header_RejectsShortBuffers(int length)
    {
        Assert.False(MediaHeader.TryParse(new byte[length], out _, out string error));
        Assert.NotEqual(string.Empty, error);
    }

    [Fact]
    public void Header_RejectsBadVersion()
    {
        byte[] buffer = new byte[MediaHeader.Size];
        SampleHeader().Write(buffer);
        buffer[0] = 0x80;
        Assert.False(MediaHeader.TryParse(buffer, out _, out string error));
        Assert.Contains("version", error);
    }

    [Fact]
    public void Header_RejectsOversizedPayload()
    {
        byte[] buffer = new byte[MediaHeader.Size];
        SampleHeader((ushort)(MediaHeader.MaxPayloadLength + 1)).Write(buffer);
        Assert.False(MediaHeader.TryParse(buffer, out _, out string error));
        Assert.Contains("exceeds", error);
    }

    [Fact]
    public void FrameDurations_MapCorrectly()
    {
        Assert.Equal(10.0, FrameDuration.Ms10.ToMilliseconds());
        Assert.Equal(20.0, FrameDuration.Ms20.ToMilliseconds());
        Assert.Equal(5.0, FrameDuration.Ms5.ToMilliseconds());
        Assert.Equal(2.5, FrameDuration.Ms2_5.ToMilliseconds());
        Assert.Equal(FrameDuration.Ms20, FrameDurations.FromMilliseconds(20));
    }
}

public class ReplayWindowTests
{
    [Fact]
    public void AcceptsFreshSequences_RejectsDuplicatesAndOldPackets()
    {
        ReplayWindow window = new(64);
        Assert.True(window.TryAccept(100));
        Assert.False(window.TryAccept(100));
        Assert.True(window.TryAccept(102));
        Assert.True(window.TryAccept(101));
        Assert.False(window.TryAccept(101));
        Assert.True(window.TryAccept(39));
        Assert.False(window.TryAccept(38)); // distance 64, outside window
        Assert.False(window.TryAccept(0)); // too old
    }

    [Fact]
    public void LargeJump_ResetsHistory()
    {
        ReplayWindow window = new(64);
        Assert.True(window.TryAccept(10));
        Assert.True(window.TryAccept(1000));
        Assert.True(window.TryAccept(937)); // distance 63 still inside the 64-packet window
        Assert.True(window.TryAccept(938));
        Assert.False(window.TryAccept(937)); // duplicate
        Assert.False(window.TryAccept(10));
    }
}

public class MediaProtectorTests
{
    private static readonly byte[] Secret = Enumerable.Range(0, 32).Select(i => (byte)i).ToArray();
    private static readonly byte[] Payload = { 0xFC, 0xFF, 0xFE, 0x01 };

    private static MediaHeader Header(uint sequence, uint session = 0x4153594Eu) =>
        new(PacketType.Audio, MediaFlags.None, CodecId.Opus, FrameDuration.Ms10, (ushort)Payload.Length, session, 1, 1, sequence, sequence * 480u);

    [Fact]
    public void SealThenOpen_RoundTrips_AndRejectsReplay()
    {
        using MediaProtector host = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "host", "client");
        using MediaProtector client = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "client", "host");
        MediaHeader header = Header(1);
        byte[] datagram = host.Seal(header, Payload);
        Assert.Equal(MediaHeader.Size + Payload.Length + MediaProtector.TagSize, datagram.Length);
        Assert.True(client.TryOpen(datagram, out MediaHeader opened, out byte[] payload));
        Assert.Equal(header, opened);
        Assert.Equal(Payload, payload);
        Assert.False(client.TryOpen(datagram, out _, out _)); // replay
        MediaHeader header2 = Header(2);
        Assert.True(client.TryOpen(host.Seal(header2, Payload), out MediaHeader opened2, out _));
        Assert.Equal(2u, opened2.Sequence);
    }

    [Fact]
    public void TamperedHeaderOrCiphertext_FailsAuthentication()
    {
        using MediaProtector host = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "host", "client");
        using MediaProtector client = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "client", "host");
        byte[] datagram = host.Seal(Header(10), Payload);
        byte[] headerTamper = (byte[])datagram.Clone();
        headerTamper[10] ^= 0x01;
        Assert.False(client.TryOpen(headerTamper, out _, out _));
        byte[] bodyTamper = (byte[])datagram.Clone();
        bodyTamper[MediaHeader.Size] ^= 0x01;
        Assert.False(client.TryOpen(bodyTamper, out _, out _));
        byte[] tagTamper = (byte[])datagram.Clone();
        tagTamper[^1] ^= 0x01;
        Assert.False(client.TryOpen(tagTamper, out _, out _));
        // The valid datagram must still open after rejected forgeries (replay window not poisoned).
        Assert.True(client.TryOpen(datagram, out _, out _));
    }

    [Fact]
    public void WrongSecret_AndShortDatagram_AreRejected()
    {
        using MediaProtector host = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "host", "client");
        using MediaProtector stranger = MediaProtector.CreateFromSessionSecret(Enumerable.Range(50, 32).Select(i => (byte)i).ToArray(), 0x4153594Eu, "client", "host");
        byte[] datagram = host.Seal(Header(1), Payload);
        Assert.False(stranger.TryOpen(datagram, out _, out _));
        Assert.False(stranger.TryOpen(datagram.AsSpan(0, datagram.Length - 1), out _, out _));
        Assert.False(stranger.TryOpen(Array.Empty<byte>(), out _, out _));
    }

    [Fact]
    public void EmptyPayload_SealsAndOpens()
    {
        using MediaProtector host = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "host", "client");
        using MediaProtector client = MediaProtector.CreateFromSessionSecret(Secret, 0x4153594Eu, "client", "host");
        MediaHeader header = new(PacketType.Audio, MediaFlags.Dtx, CodecId.Opus, FrameDuration.Ms10, 0, 0x4153594Eu, 1, 1, 5, 2400);
        byte[] datagram = host.Seal(header, ReadOnlySpan<byte>.Empty);
        Assert.True(client.TryOpen(datagram, out MediaHeader opened, out byte[] payload));
        Assert.Empty(payload);
        Assert.Equal(MediaFlags.Dtx, opened.Flags);
    }
}
