using System.Diagnostics;
using System.Net;
using System.Net.Sockets;
using System.Security.Cryptography;
using AudioSync.Core.Net;
using AudioSync.Core.Protocol;
using AudioSync.Core.Security;

const string Version = "0.1.0-wip";

if (args.Length > 0 && (args[0] == "version" || args[0] == "--version"))
{
    Console.WriteLine($"audiosync {Version}");
    return 0;
}

string command = args.Length > 0 ? args[0] : "demo";
if (command != "demo" && command != "selftest")
{
    Console.Error.WriteLine("usage: audiosync [demo|selftest|version] [--frames N] [--loss 0.02] [--shuffle 0.0]");
    return 2;
}

int frames = 200;
double lossRate = 0.02;
double shuffleRate = 0.0;
for (int i = 1; i < args.Length - 1; i++)
{
    if (args[i] == "--frames" && int.TryParse(args[i + 1], out int f) && f > 0) frames = f;
    if (args[i] == "--loss" && double.TryParse(args[i + 1], System.Globalization.CultureInfo.InvariantCulture, out double l)) lossRate = Math.Clamp(l, 0.0, 0.9);
    if (args[i] == "--shuffle" && double.TryParse(args[i + 1], System.Globalization.CultureInfo.InvariantCulture, out double s)) shuffleRate = Math.Clamp(s, 0.0, 0.5);
}
if (frames < 8) frames = 8;

// Real UDP loopback + real AES-256-GCM wire format; network timing/playout is simulated on a synthetic clock
// so the self-test is deterministic on slow CI runners.
using Socket socket = new(AddressFamily.InterNetwork, SocketType.Dgram, ProtocolType.Udp);
socket.Bind(new IPEndPoint(IPAddress.Loopback, 0));
int port = ((IPEndPoint)socket.LocalEndPoint!).Port;
EndPoint remote = new IPEndPoint(IPAddress.Loopback, port);
socket.ReceiveTimeout = 40;

const uint SessionId = 0x4153594Eu; // 'ASYN'
byte[] secret = RandomNumberGenerator.GetBytes(32);
using MediaProtector tx = MediaProtector.CreateFromSessionSecret(secret, SessionId, "host", "client");
using MediaProtector rx = MediaProtector.CreateFromSessionSecret(secret, SessionId, "client", "host");
Random rng = new(20261230);
byte[] silenceFrame = { 0xFC, 0xFF, 0xFE }; // 3-byte Opus comfort/silence frame

uint[] transmitOrder = Enumerable.Range(0, frames).Select(i => (uint)i).ToArray();
for (int i = 0; i + 1 < frames; i += 2)
{
    if (shuffleRate > 0 && rng.NextDouble() < shuffleRate) (transmitOrder[i], transmitOrder[i + 1]) = (transmitOrder[i + 1], transmitOrder[i]);
}

Stopwatch clock = Stopwatch.StartNew();
int sent = 0, simulatedLoss = 0;
foreach (uint seq in transmitOrder)
{
    if (lossRate > 0 && seq >= 3 && rng.NextDouble() < lossRate) { simulatedLoss++; continue; }
    MediaHeader header = new(PacketType.Audio, MediaFlags.None, CodecId.Opus, FrameDuration.Ms10, (ushort)silenceFrame.Length, SessionId, 1, 1, seq, seq * 480u);
    byte[] datagram = tx.Seal(header, silenceFrame);
    socket.SendTo(datagram, remote);
    sent++;
}

// Receive everything from the loopback socket.
var received = new List<(uint Sequence, byte[] Payload)>();
byte[] receiveBuffer = new byte[2048];
int authFailures = 0;
long lastRecvAt = 0;
while (clock.ElapsedMilliseconds - lastRecvAt < 250 && clock.ElapsedMilliseconds < 4000)
{
    try
    {
        EndPoint from = new IPEndPoint(IPAddress.Any, 0);
        int n = socket.ReceiveFrom(receiveBuffer, ref from);
        lastRecvAt = clock.ElapsedMilliseconds;
        if (rx.TryOpen(receiveBuffer.AsSpan(0, n), out MediaHeader header, out byte[] payload))
            received.Add((header.Sequence, payload));
        else authFailures++;
    }
    catch (SocketException ex) when (ex.SocketErrorCode == SocketError.TimedOut || ex.SocketErrorCode == SocketError.WouldBlock) { }
}

// Feed a deterministic synthetic network timeline into the adaptive jitter buffer and play it out.
DateTimeOffset t0 = new(2026, 12, 30, 0, 0, 0, TimeSpan.Zero);
JitterBuffer jitter = new(new JitterBufferOptions(FrameDurationMs: 10, MinTargetFrames: 2, MaxTargetFrames: 12, InitialTargetFrames: 3, Adaptive: true));
for (int i = 0; i < received.Count; i++)
{
    (uint seq, byte[] payload) = received[i];
    DateTimeOffset arrival = t0.AddMilliseconds(i * 10.0 + (seq % 13 == 0 ? 6.0 : 0.0));
    MediaHeader h = new(PacketType.Audio, MediaFlags.None, CodecId.Opus, FrameDuration.Ms10, (ushort)payload.Length, SessionId, 1, 1, seq, seq * 480u);
    jitter.Offer(h, payload, arrival);
}
int delivered = 0, plc = 0;
DateTimeOffset now = t0;
DateTimeOffset end = t0.AddMilliseconds(frames * 10.0 + 600.0);
while (now < end)
{
    while (jitter.TryPop(now, out JitterFrame frame))
    {
        if (frame.Sequence >= (uint)frames) continue;
        if (frame.IsPlc) plc++; else delivered++;
    }
    now = now.AddMilliseconds(10);
}
JitterStats stats = jitter.Stats;
Console.WriteLine($"AudioSync {Version} — loopback self-test: real UDP + AES-256-GCM, synthetic playout clock");
Console.WriteLine($"frames={frames} sent={sent} simulated_loss={simulatedLoss} received={received.Count} auth_or_replay_failures={authFailures}");
Console.WriteLine($"playout: delivered={delivered} plc={plc} total={delivered + plc} jitter_buffer_target={stats.TargetFrames} jitter_ms={stats.JitterMs:F1} buffered={stats.BufferedFrames}");
Console.WriteLine($"elapsed_ms={clock.ElapsedMilliseconds} udp_port={port}");
bool ok = authFailures == 0 && received.Count == sent && delivered + plc == frames && delivered >= frames - simulatedLoss - 1;
if (!ok) { Console.Error.WriteLine("selftest failed"); return 1; }
return 0;
