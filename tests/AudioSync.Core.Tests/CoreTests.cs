using AudioSync.Core.Control;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

namespace AudioSync.Core.Tests;

public class JitterBufferTests
{
    private static readonly DateTimeOffset T0 = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);

    private static MediaHeader Audio(uint seq, int frameMs = 10, ushort payloadLength = 1) =>
        new(PacketType.Audio, MediaFlags.None, CodecId.Opus, frameMs == 20 ? FrameDuration.Ms20 : FrameDuration.Ms10, payloadLength, 1, 1, 1, seq, seq * 480u);

    private static JitterBuffer Fixed(int target = 3) => new(new JitterBufferOptions(FrameDurationMs: 10, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: target, Adaptive: false));

    [Fact]
    public void StartsAfterTargetFilled_ThenPlaysInOrder_AndMarksMissingAsPlc()
    {
        JitterBuffer buffer = Fixed();
        for (uint i = 0; i < 3; i++) Assert.True(buffer.Offer(Audio(i, payloadLength: 3), new byte[] { 1, 2, 3 }, T0));
        Assert.True(buffer.IsStarted);
        Assert.False(buffer.TryPop(T0.AddMilliseconds(29), out _));
        Assert.True(buffer.TryPop(T0.AddMilliseconds(30), out JitterFrame f0));
        Assert.Equal(0u, f0.Sequence); Assert.False(f0.IsPlc);
        Assert.True(buffer.TryPop(T0.AddMilliseconds(40), out JitterFrame f1));
        Assert.Equal(1u, f1.Sequence);
        Assert.True(buffer.TryPop(T0.AddMilliseconds(50), out JitterFrame f2));
        Assert.Equal(2u, f2.Sequence);
        Assert.True(buffer.TryPop(T0.AddMilliseconds(60), out JitterFrame plc));
        Assert.True(plc.IsPlc); Assert.Equal(3u, plc.Sequence); Assert.Null(plc.Payload);
        JitterStats stats = buffer.Stats;
        Assert.Equal(1, stats.PlcFrames);
        Assert.Equal(4, stats.Emitted);
    }

    [Fact]
    public void ReorderedPackets_ArePlayedInSequenceOrder()
    {
        JitterBuffer buffer = Fixed();
        Assert.True(buffer.Offer(Audio(0), new byte[] { 0 }, T0));
        Assert.True(buffer.Offer(Audio(2), new byte[] { 2 }, T0));
        Assert.True(buffer.Offer(Audio(1), new byte[] { 1 }, T0.AddMilliseconds(5)));
        uint[] order = new uint[3];
        for (int i = 0; i < 3; i++) { Assert.True(buffer.TryPop(T0.AddMilliseconds(30 + i * 10), out JitterFrame f)); order[i] = f.Sequence; Assert.False(f.IsPlc); }
        Assert.Equal(new uint[] { 0, 1, 2 }, order);
    }

    [Fact]
    public void LatePackets_AreDropped_AfterPlayoutAdvanced()
    {
        JitterBuffer buffer = Fixed();
        for (uint i = 0; i < 3; i++) buffer.Offer(Audio(i), new byte[] { 1 }, T0);
        Assert.True(buffer.TryPop(T0.AddMilliseconds(30), out JitterFrame f));
        Assert.Equal(0u, f.Sequence);
        Assert.False(buffer.Offer(Audio(0), new byte[] { 1 }, T0.AddMilliseconds(31)));
        Assert.Equal(1, buffer.Stats.LateDropped);
        Assert.True(buffer.Offer(Audio(3), new byte[] { 1 }, T0.AddMilliseconds(32)));
    }

    [Fact]
    public void DuplicatePackets_AreRejected()
    {
        JitterBuffer buffer = Fixed();
        for (uint i = 0; i < 3; i++) buffer.Offer(Audio(i), new byte[] { 1 }, T0);
        Assert.False(buffer.Offer(Audio(1), new byte[] { 1 }, T0.AddMilliseconds(2)));
        Assert.Equal(1, buffer.Stats.Duplicates);
    }

    [Fact]
    public void MissingSequences_AreReportedForNack()
    {
        JitterBuffer buffer = Fixed();
        foreach (uint seq in new uint[] { 0, 2, 3, 5 }) Assert.True(buffer.Offer(Audio(seq), new byte[] { 1 }, T0));
        Assert.True(buffer.IsStarted);
        Assert.Equal(new uint[] { 1, 4 }, buffer.GetMissingSequences());
    }

    [Fact]
    public void AdaptiveBuffer_GrowsUnderJitter_AndStaysWithinBounds()
    {
        JitterBuffer buffer = new(new JitterBufferOptions(FrameDurationMs: 10, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 2, Adaptive: true));
        for (uint seq = 0; seq < 60; seq++)
        {
            DateTimeOffset arrival = T0.AddMilliseconds(seq * 10.0 + (seq % 2 == 0 ? 0 : 40));
            buffer.Offer(Audio(seq), new byte[] { 1 }, arrival);
        }
        Assert.True(buffer.JitterMs > 10.0, $"jitter should grow, was {buffer.JitterMs}");
        Assert.True(buffer.TargetFrames > 2, $"target should grow, was {buffer.TargetFrames}");
        Assert.InRange(buffer.TargetFrames, 2, 12);
    }

    [Fact]
    public void InvalidOptions_AreRejected()
    {
        Assert.Throws<ArgumentOutOfRangeException>(() => new JitterBuffer(new JitterBufferOptions(MinTargetFrames: 0)));
        Assert.Throws<ArgumentOutOfRangeException>(() => new JitterBuffer(new JitterBufferOptions(MinTargetFrames: 5, MaxTargetFrames: 3)));
        Assert.Throws<ArgumentOutOfRangeException>(() => new JitterBuffer(new JitterBufferOptions(InitialTargetFrames: 1)));
    }
}

public class HostApprovalGateTests
{
    private static readonly DateTimeOffset T0 = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);

    [Fact]
    public void Approve_GrantsRequestedFeatureSubset()
    {
        HostApprovalGate gate = new();
        Assert.Equal(TimeSpan.FromMinutes(5), gate.Timeout);
        ApprovalRequest req = gate.Request("device-a", "Pixel", T0);
        Assert.Equal(ApprovalStatus.Pending, gate.Poll(req.Id, T0.AddMinutes(1)).Status);
        Assert.True(gate.Approve(req.Id, T0.AddMinutes(1), ConnectionFeatures.CanSendAudio));
        ApprovalOutcome outcome = gate.Poll(req.Id, T0.AddMinutes(2));
        Assert.Equal(ApprovalStatus.Approved, outcome.Status);
        Assert.Equal(ConnectionFeatures.CanSendAudio, outcome.Features);
        Assert.False(gate.Approve(req.Id, T0.AddMinutes(2)));
        Assert.Equal(0, gate.PendingCount);
    }

    [Fact]
    public void Approve_MasksFeaturesByRequest()
    {
        HostApprovalGate gate = new();
        ApprovalRequest req = gate.Request("d", "Laptop", T0, ConnectionFeatures.CanReceiveAudio);
        Assert.True(gate.Approve(req.Id, T0, ConnectionFeatures.Default));
        Assert.Equal(ConnectionFeatures.CanReceiveAudio, gate.Poll(req.Id, T0).Features);
    }

    [Fact]
    public void Deny_ReturnsDenied()
    {
        HostApprovalGate gate = new();
        ApprovalRequest req = gate.Request("d", "Laptop", T0);
        Assert.True(gate.Deny(req.Id, T0.AddSeconds(2)));
        ApprovalOutcome outcome = gate.Poll(req.Id, T0.AddSeconds(3));
        Assert.Equal(ApprovalStatus.Denied, outcome.Status);
        Assert.Equal(ConnectionFeatures.None, outcome.Features);
    }

    [Fact]
    public void Request_ExpiresAfterTimeout_AndCannotBeApproved()
    {
        HostApprovalGate gate = new(TimeSpan.FromMinutes(5));
        ApprovalRequest req = gate.Request("d", "Laptop", T0);
        ApprovalOutcome outcome = gate.Poll(req.Id, T0.AddMinutes(5));
        Assert.Equal(ApprovalStatus.Expired, outcome.Status);
        Assert.False(gate.Approve(req.Id, T0.AddMinutes(5)));
        Assert.Equal(0, gate.PendingCount);
    }

    [Fact]
    public void UnknownRequests_ReturnUnknown()
    {
        HostApprovalGate gate = new();
        Assert.Equal(ApprovalStatus.Unknown, gate.Poll(Guid.NewGuid(), T0).Status);
        Assert.False(gate.Approve(Guid.NewGuid(), T0));
        Assert.False(gate.Deny(Guid.NewGuid(), T0));
    }
}

public class PairingTests
{
    private static readonly DateTimeOffset T0 = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);

    [Fact]
    public void Redeem_WorksOnce_AndRecordsWrongAttempts()
    {
        PairingSession session = PairingSession.Create(TimeSpan.FromMinutes(2), T0);
        Assert.Equal(6, session.Code.Length);
        Assert.True(session.Code.All(char.IsDigit));
        Assert.False(string.IsNullOrEmpty(session.Token));
        string wrong = session.Code == "000000" ? "000001" : "000000";
        Assert.False(session.TryRedeem(wrong, T0.AddSeconds(1)));
        Assert.Equal(1, session.Attempts);
        Assert.True(session.TryRedeem(session.Code, T0.AddSeconds(2)));
        Assert.True(session.IsRedeemed);
        Assert.False(session.TryRedeem(session.Code, T0.AddSeconds(3)));
    }

    [Fact]
    public void Lockout_AfterFiveWrongAttempts_BlocksCorrectCode()
    {
        PairingSession session = PairingSession.Create(TimeSpan.FromMinutes(2), T0);
        string wrong = session.Code == "000000" ? "000001" : "000000";
        for (int i = 0; i < PairingSession.MaxAttempts; i++) Assert.False(session.TryRedeem(wrong, T0));
        Assert.True(session.IsLocked);
        Assert.False(session.TryRedeem(session.Code, T0.AddSeconds(1)));
    }

    [Fact]
    public void ExpiredSession_CannotBeRedeemed()
    {
        PairingSession session = PairingSession.Create(TimeSpan.FromMinutes(1), T0);
        Assert.False(session.TryRedeem(session.Code, T0.AddMinutes(1)));
        Assert.False(session.IsRedeemed);
    }
}

public class DeviceIdentityTests
{
    [Fact]
    public void DeviceId_IsLowercaseHexSha256_OfSpkiDer()
    {
        string id = DeviceIdentity.ComputeDeviceId(System.Text.Encoding.UTF8.GetBytes("abc"));
        Assert.Equal("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", id);
        Assert.Equal(64, id.Length);
    }

    [Fact]
    public void EmptySpki_IsRejected()
    {
        Assert.Throws<ArgumentException>(() => DeviceIdentity.ComputeDeviceId(ReadOnlySpan<byte>.Empty));
    }
}
