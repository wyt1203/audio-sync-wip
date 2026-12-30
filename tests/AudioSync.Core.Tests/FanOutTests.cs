using System.Collections.Concurrent;
using System.Net;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

namespace AudioSync.Core.Tests;

public class FanOutTests
{
    private static IPEndPoint Ep(int port) => new(IPAddress.Loopback, port);

    private static byte[] Secret(int seed) => Enumerable.Range(0, 32).Select(i => (byte)(seed + i)).ToArray();

    private static readonly byte[] Payload = Enumerable.Range(0, 24).Select(i => (byte)i).ToArray();

    private static MediaHeader Template(FrameDuration frame = FrameDuration.Ms10) =>
        new(PacketType.Audio, MediaFlags.Fec, CodecId.Opus, frame, (ushort)Payload.Length, 0, 0, 0, 0, 0);

    [Fact]
    public void ThreeTargets_UseIndependentKeysSessionsStreamsAndSequences()
    {
        byte[] s1 = Secret(1), s2 = Secret(40), s3 = Secret(80);
        MediaFanOutTarget[] targets =
        {
            new(Ep(10001), s1, 0x11111111u, initialSequence: 5, name: "a", pipelineId: 1, streamId: 10),
            new(Ep(10002), s2, 0x22222222u, initialSequence: 100, name: "b", pipelineId: 2, streamId: 20),
            new(Ep(10003), s3, 0x33333333u, initialSequence: 1000, name: "c", pipelineId: 3, streamId: 30),
        };
        Dictionary<EndPoint, List<byte[]>> captured = targets.ToDictionary(t => t.Endpoint, _ => new List<byte[]>());
        using MediaFanOut fanOut = new(targets, (datagram, endpoint) => captured[endpoint].Add(datagram));

        MediaFanOutSendResult first = fanOut.Send(Template(), Payload);
        MediaFanOutSendResult second = fanOut.Send(Template(), Payload);
        Assert.Equal(3, first.Targets);
        Assert.Equal(3, first.Succeeded);
        Assert.Equal(0, first.Failed);
        Assert.Equal(3, second.Succeeded);
        Assert.Equal(first.Bytes, second.Bytes);

        IReadOnlyList<MediaFanOutTargetStats> stats = fanOut.GetStats();
        uint[] sessions = { 0x11111111u, 0x22222222u, 0x33333333u };
        uint[] initials = { 5u, 100u, 1000u };
        ushort[] pipelines = { 1, 2, 3 };
        ushort[] streams = { 10, 20, 30 };
        byte[][] secrets = { s1, s2, s3 };
        for (int i = 0; i < 3; i++)
        {
            MediaFanOutTarget target = targets[i];
            List<byte[]> datagrams = captured[target.Endpoint];
            Assert.Equal(2, datagrams.Count);
            Assert.Equal(2, stats[i].Sent);
            Assert.Equal(0, stats[i].Failed);
            Assert.Equal(initials[i] + 2, stats[i].NextSequence);
            Assert.Equal(datagrams.Sum(d => (long)d.Length), stats[i].Bytes);
            Assert.Equal(target.Endpoint, stats[i].Endpoint);
            Assert.Equal(targets[i].Name, stats[i].Name);

            using MediaProtector receiver = MediaProtector.CreateFromSessionSecret(secrets[i], sessions[i], "receiver", "host");
            using MediaProtector wrongSecret = MediaProtector.CreateFromSessionSecret(Secret(200 + i), sessions[i], "receiver", "host");
            using MediaProtector wrongRole = MediaProtector.CreateFromSessionSecret(secrets[i], sessions[i], "host", "receiver");
            for (int frame = 0; frame < 2; frame++)
            {
                byte[] datagram = datagrams[frame];
                Assert.True(receiver.TryOpen(datagram, out MediaHeader header, out byte[] openedPayload));
                Assert.Equal(Payload, openedPayload);
                Assert.Equal(PacketType.Audio, header.Type);
                Assert.Equal(MediaFlags.Fec, header.Flags);
                Assert.Equal(CodecId.Opus, header.Codec);
                Assert.Equal(FrameDuration.Ms10, header.Frame);
                Assert.Equal((ushort)Payload.Length, header.PayloadLength);
                Assert.Equal(sessions[i], header.SessionId);
                Assert.Equal(pipelines[i], header.PipelineId);
                Assert.Equal(streams[i], header.StreamId);
                Assert.Equal(initials[i] + (uint)frame, header.Sequence);
                Assert.Equal((initials[i] + (uint)frame) * 480u, header.Timestamp);
                Assert.False(wrongSecret.TryOpen(datagram, out _, out _));
                Assert.False(wrongRole.TryOpen(datagram, out _, out _));
            }
        }
    }

    [Fact]
    public void FailedTarget_DoesNotBlockOthers_AndItsSequenceContinues()
    {
        MediaFanOutTarget[] targets =
        {
            new(Ep(10011), Secret(1), 0xAAAA0001u, name: "a"),
            new(Ep(10012), Secret(2), 0xAAAA0002u, name: "b"),
            new(Ep(10013), Secret(3), 0xAAAA0003u, name: "c"),
        };
        Dictionary<EndPoint, List<byte[]>> captured = targets.ToDictionary(t => t.Endpoint, _ => new List<byte[]>());
        bool failB = true;
        using MediaFanOut fanOut = new(targets, (datagram, endpoint) =>
        {
            if (failB && endpoint.Equals(targets[1].Endpoint)) throw new IOException("boom");
            captured[endpoint].Add(datagram);
        });

        MediaFanOutSendResult first = fanOut.Send(Template(), Payload);
        Assert.Equal(2, first.Succeeded);
        Assert.Equal(1, first.Failed);
        IReadOnlyList<MediaFanOutTargetStats> afterFirst = fanOut.GetStats();
        Assert.Equal(1, afterFirst[0].Sent);
        Assert.Equal(0, afterFirst[0].Failed);
        Assert.Equal(0, afterFirst[1].Sent);
        Assert.Equal(1, afterFirst[1].Failed);
        Assert.Equal(0, afterFirst[1].Bytes);
        Assert.Equal(1u, afterFirst[1].NextSequence);
        Assert.Contains("boom", afterFirst[1].LastError);
        Assert.Equal(1, afterFirst[2].Sent);
        Assert.Single(captured[targets[0].Endpoint]);
        Assert.Empty(captured[targets[1].Endpoint]);
        Assert.Single(captured[targets[2].Endpoint]);

        failB = false;
        MediaFanOutSendResult second = fanOut.Send(Template(), Payload);
        Assert.Equal(3, second.Succeeded);
        Assert.Equal(0, second.Failed);
        IReadOnlyList<MediaFanOutTargetStats> afterSecond = fanOut.GetStats();
        Assert.Equal(1, afterSecond[1].Sent);
        Assert.Equal(1, afterSecond[1].Failed);
        Assert.Equal(2u, afterSecond[1].NextSequence);
        Assert.Null(afterSecond[1].LastError);
        Assert.Single(captured[targets[1].Endpoint]);
        Assert.True(MediaHeader.TryParse(captured[targets[1].Endpoint][0].AsSpan(0, MediaHeader.Size), out MediaHeader retried, out _));
        Assert.Equal(1u, retried.Sequence);
        Assert.Equal(480u, retried.Timestamp);

        using MediaProtector receiver = MediaProtector.CreateFromSessionSecret(Secret(2), 0xAAAA0002u, "receiver", "host");
        Assert.True(receiver.TryOpen(captured[targets[1].Endpoint][0], out MediaHeader opened, out byte[] payload));
        Assert.Equal(1u, opened.Sequence);
        Assert.Equal(Payload, payload);
    }

    [Fact]
    public void DefaultInitialSequence_IsZero_AndTimestampTracksFrameDuration()
    {
        MediaFanOutTarget target = new(Ep(10021), Secret(5), 0xBBBB0001u);
        List<byte[]> captured = new();
        using MediaFanOut fanOut = new(new[] { target }, (datagram, _) => captured.Add(datagram));
        for (int i = 0; i < 3; i++) Assert.Equal(1, fanOut.Send(Template(FrameDuration.Ms20), Payload).Succeeded);
        using MediaProtector receiver = MediaProtector.CreateFromSessionSecret(Secret(5), 0xBBBB0001u, "receiver", "host");
        for (uint expected = 0; expected < 3; expected++)
        {
            Assert.True(receiver.TryOpen(captured[(int)expected], out MediaHeader header, out _));
            Assert.Equal(expected, header.Sequence);
            Assert.Equal(expected * 960u, header.Timestamp);
            Assert.Equal(FrameDuration.Ms20, header.Frame);
        }
    }

    [Fact]
    public void ConcurrentSends_AreThreadSafe_WithUniquePerTargetSequences()
    {
        MediaFanOutTarget[] targets =
        {
            new(Ep(10031), Secret(10), 0xCCCC0001u, initialSequence: 10, name: "a"),
            new(Ep(10032), Secret(20), 0xCCCC0002u, initialSequence: 20, name: "b"),
            new(Ep(10033), Secret(30), 0xCCCC0003u, initialSequence: 30, name: "c"),
        };
        ConcurrentBag<(EndPoint Endpoint, byte[] Datagram)> bag = new();
        using MediaFanOut fanOut = new(targets, (datagram, endpoint) => bag.Add((endpoint, datagram)));
        const int threads = 8, framesPerThread = 50;
        Parallel.For(0, threads, _ =>
        {
            for (int i = 0; i < framesPerThread; i++)
            {
                MediaFanOutSendResult result = fanOut.Send(Template(), Payload);
                Assert.Equal(3, result.Succeeded);
                Assert.Equal(0, result.Failed);
            }
        });
        IReadOnlyList<MediaFanOutTargetStats> stats = fanOut.GetStats();
        int total = threads * framesPerThread;
        for (int i = 0; i < 3; i++)
        {
            EndPoint endpoint = targets[i].Endpoint;
            List<byte[]> datagrams = bag.Where(x => x.Endpoint.Equals(endpoint)).Select(x => x.Datagram).ToList();
            Assert.Equal(total, datagrams.Count);
            Assert.Equal(total, stats[i].Sent);
            Assert.Equal(0, stats[i].Failed);
            Assert.Equal((uint)total, stats[i].NextSequence - targets[i].InitialSequence);
            Assert.Equal(datagrams.Sum(d => (long)d.Length), stats[i].Bytes);
            List<(uint Sequence, byte[] Datagram)> sequenced = new();
            foreach (byte[] datagram in datagrams)
            {
                Assert.True(MediaHeader.TryParse(datagram.AsSpan(0, MediaHeader.Size), out MediaHeader header, out _));
                sequenced.Add((header.Sequence, datagram));
            }
            sequenced.Sort((a, b) => a.Sequence.CompareTo(b.Sequence));
            uint[] expectedSequences = Enumerable.Range(0, total).Select(n => targets[i].InitialSequence + (uint)n).ToArray();
            Assert.Equal(expectedSequences, sequenced.Select(s => s.Sequence).ToArray());
            using MediaProtector receiver = MediaProtector.CreateFromSessionSecret(Secret(10 * (i + 1)), targets[i].SessionId, "receiver", "host");
            for (int n = 0; n < total; n++)
            {
                Assert.True(receiver.TryOpen(sequenced[n].Datagram, out MediaHeader header, out byte[] payload));
                Assert.Equal(targets[i].InitialSequence + (uint)n, header.Sequence);
                Assert.Equal((targets[i].InitialSequence + (uint)n) * 480u, header.Timestamp);
                Assert.Equal(Payload, payload);
            }
        }
    }
}