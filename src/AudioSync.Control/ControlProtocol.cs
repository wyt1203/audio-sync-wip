using System.Buffers.Binary;
using System.Text.Json;
using System.Text.Json.Serialization;
using AudioSync.Core.Control;

namespace AudioSync.Control;

/// <summary>Control frame message types (numeric values are part of the wire contract).</summary>
public enum ControlMessageType
{
    RequestConnection = 1,
    RequestConnectionResult = 2,
    Approve = 3,
    Deny = 4,
    WatchApproval = 5,
    ApprovalEvent = 6,
    CreateSession = 7,
    CreateSessionResult = 8,
    Error = 9,
}

/// <summary>
/// Length-prefixed JSON control frame payload. Field names are camelCase; null fields are omitted.
/// This is the MVP control-frame schema; the gRPC/protobuf service remains planned (see docs/PROTOCOL.md).
/// </summary>
public sealed class ControlMessage
{
    public ControlMessageType Type { get; set; }
    public string? RequestId { get; set; }
    public Guid ApprovalId { get; set; }
    public string? DeviceId { get; set; }
    public string? DisplayName { get; set; }
    public string? Platform { get; set; }
    public int? RequestedFeatures { get; set; }
    public int? Features { get; set; }
    public string? Status { get; set; }
    public long? ExpiresAtUnix { get; set; }
    public string? PairingToken { get; set; }
    public uint? SessionId { get; set; }
    public string? SessionSecret { get; set; }
    public string? Codec { get; set; }
    public int? FrameMs { get; set; }
    public int[]? Pipelines { get; set; }
    public string? Error { get; set; }
    public string? Message { get; set; }
}

public sealed record ApprovalHandle(Guid ApprovalId, string DeviceId, ApprovalStatus Status, ConnectionFeatures RequestedFeatures, DateTimeOffset ExpiresAt);

public sealed record ControlApprovalEvent(Guid ApprovalId, ApprovalStatus Status, ConnectionFeatures Features, DateTimeOffset ExpiresAt);

public sealed record SessionGrant(Guid ApprovalId, uint SessionId, byte[] SessionSecret, string Codec, int FrameMs, IReadOnlyList<int> Pipelines);

public sealed class ControlProtocolException : Exception
{
    public string Code { get; }

    public ControlProtocolException(string code, string message) : base(message)
    {
        Code = code;
    }
}

/// <summary>Wire framing: 4-byte big-endian body length (max 1 MiB) followed by UTF-8 JSON.</summary>
public static class ControlFraming
{
    public const int HeaderSize = 4;
    public const int MaxFrameBytes = 1024 * 1024;

    private static readonly JsonSerializerOptions JsonOptions = new()
    {
        PropertyNamingPolicy = JsonNamingPolicy.CamelCase,
        DefaultIgnoreCondition = JsonIgnoreCondition.WhenWritingNull,
    };

    public static byte[] Serialize(ControlMessage message)
    {
        ArgumentNullException.ThrowIfNull(message);
        byte[] body = JsonSerializer.SerializeToUtf8Bytes(message, JsonOptions);
        if (body.Length == 0 || body.Length > MaxFrameBytes) throw new ControlProtocolException("frame_too_large", "Control frame exceeds the maximum size.");
        byte[] frame = new byte[HeaderSize + body.Length];
        BinaryPrimitives.WriteUInt32BigEndian(frame.AsSpan(0, HeaderSize), (uint)body.Length);
        body.CopyTo(frame, HeaderSize);
        return frame;
    }

    public static ControlMessage DeserializeBody(byte[] body)
    {
        if (body is null || body.Length == 0) throw new ControlProtocolException("empty_frame", "Control frame body is empty.");
        ControlMessage? message;
        try
        {
            message = JsonSerializer.Deserialize<ControlMessage>(body, JsonOptions);
        }
        catch (JsonException ex)
        {
            throw new ControlProtocolException("invalid_json", "Control frame is not valid JSON: " + ex.Message);
        }
        if (message is null) throw new ControlProtocolException("invalid_message", "Control frame body is null.");
        if (!Enum.IsDefined(typeof(ControlMessageType), message.Type)) throw new ControlProtocolException("invalid_message_type", "Unknown control message type.");
        return message;
    }

    public static async Task WriteAsync(Stream stream, ControlMessage message, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(stream);
        byte[] frame = Serialize(message);
        await stream.WriteAsync(frame.AsMemory(), cancellationToken).ConfigureAwait(false);
        await stream.FlushAsync(cancellationToken).ConfigureAwait(false);
    }

    /// <summary>Reads one frame; returns null on a clean EOF at a frame boundary.</summary>
    public static async Task<ControlMessage?> ReadAsync(Stream stream, CancellationToken cancellationToken = default)
    {
        ArgumentNullException.ThrowIfNull(stream);
        byte[] header = new byte[HeaderSize];
        int first = await stream.ReadAsync(header.AsMemory(0, HeaderSize), cancellationToken).ConfigureAwait(false);
        if (first == 0) return null;
        int total = first;
        while (total < HeaderSize)
        {
            int n = await stream.ReadAsync(header.AsMemory(total, HeaderSize - total), cancellationToken).ConfigureAwait(false);
            if (n == 0) throw new EndOfStreamException("Control frame header was truncated.");
            total += n;
        }
        uint length = BinaryPrimitives.ReadUInt32BigEndian(header);
        if (length == 0 || length > MaxFrameBytes) throw new ControlProtocolException("invalid_frame_length", $"Control frame length {length} is outside 1..{MaxFrameBytes}.");
        byte[] body = new byte[length];
        total = 0;
        while (total < body.Length)
        {
            int n = await stream.ReadAsync(body.AsMemory(total, body.Length - total), cancellationToken).ConfigureAwait(false);
            if (n == 0) throw new EndOfStreamException("Control frame body was truncated.");
            total += n;
        }
        return DeserializeBody(body);
    }
}
