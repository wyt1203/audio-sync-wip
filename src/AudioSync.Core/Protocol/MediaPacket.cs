using System.Buffers.Binary;

namespace AudioSync.Core.Protocol;

public enum PacketType : byte { Audio = 0, Feedback = 1, Nack = 2, PingPong = 3, SessionControl = 4 }

[Flags]
public enum MediaFlags : byte { None = 0, Dtx = 1, Fec = 2, Retransmit = 4, Discontinuity = 8 }

public enum CodecId : byte { Opus = 0, Pcm16 = 1 }

public enum FrameDuration : byte { Ms20 = 0, Ms10 = 1, Ms5 = 2, Ms2_5 = 3 }

public static class FrameDurations
{
    public static double ToMilliseconds(this FrameDuration duration) => duration switch
    {
        FrameDuration.Ms20 => 20.0,
        FrameDuration.Ms10 => 10.0,
        FrameDuration.Ms5 => 5.0,
        FrameDuration.Ms2_5 => 2.5,
        _ => throw new ArgumentOutOfRangeException(nameof(duration)),
    };

    public static FrameDuration FromMilliseconds(int milliseconds) => milliseconds switch
    {
        20 => FrameDuration.Ms20,
        10 => FrameDuration.Ms10,
        5 => FrameDuration.Ms5,
        _ => throw new ArgumentOutOfRangeException(nameof(milliseconds), milliseconds, "Supported frame durations are 20, 10 and 5 ms."),
    };
}

/// <summary>
/// Fixed 20-byte AudioSync v1 media header. All multi-byte fields are big-endian.
/// byte 0: version[7:6] | type[5:4] | flags[3:0]
/// byte 1: codec[7:4] | frame-duration[3:0]
/// bytes 2-3: payload length; 4-7: session id; 8-9: pipeline id; 10-11: stream id;
/// 12-15: sequence; 16-19: 48 kHz timestamp.
/// </summary>
public readonly record struct MediaHeader(
    PacketType Type, MediaFlags Flags, CodecId Codec, FrameDuration Frame, ushort PayloadLength,
    uint SessionId, ushort PipelineId, ushort StreamId, uint Sequence, uint Timestamp)
{
    public const int Size = 20;
    public const byte Version = 1;
    public const int MaxPayloadLength = 1200;

    public void Write(Span<byte> destination)
    {
        if (destination.Length < Size) throw new ArgumentException("Destination must be at least 20 bytes.", nameof(destination));
        destination[0] = (byte)((Version << 6) | (((byte)Type & 0x03) << 4) | ((byte)Flags & 0x0F));
        destination[1] = (byte)((((byte)Codec & 0x0F) << 4) | ((byte)Frame & 0x0F));
        BinaryPrimitives.WriteUInt16BigEndian(destination[2..], PayloadLength);
        BinaryPrimitives.WriteUInt32BigEndian(destination[4..], SessionId);
        BinaryPrimitives.WriteUInt16BigEndian(destination[8..], PipelineId);
        BinaryPrimitives.WriteUInt16BigEndian(destination[10..], StreamId);
        BinaryPrimitives.WriteUInt32BigEndian(destination[12..], Sequence);
        BinaryPrimitives.WriteUInt32BigEndian(destination[16..], Timestamp);
    }

    public static bool TryParse(ReadOnlySpan<byte> source, out MediaHeader header, out string error)
    {
        header = default;
        error = string.Empty;
        if (source.Length < Size) { error = "datagram shorter than 20-byte header"; return false; }
        byte b0 = source[0];
        if ((b0 >> 6) != Version) { error = "unsupported protocol version"; return false; }
        byte typeBits = (byte)((b0 >> 4) & 0x03);
        if (typeBits > (byte)PacketType.SessionControl) { error = "unknown packet type"; return false; }
        byte b1 = source[1];
        byte codecBits = (byte)(b1 >> 4);
        byte frameBits = (byte)(b1 & 0x0F);
        if (codecBits > (byte)CodecId.Pcm16) { error = "unknown codec"; return false; }
        if (frameBits > (byte)FrameDuration.Ms2_5) { error = "unknown frame duration"; return false; }
        ushort payloadLength = BinaryPrimitives.ReadUInt16BigEndian(source[2..]);
        if (payloadLength > MaxPayloadLength) { error = "payload length exceeds limit"; return false; }
        header = new MediaHeader((PacketType)typeBits, (MediaFlags)(b0 & 0x0F), (CodecId)codecBits, (FrameDuration)frameBits,
            payloadLength, BinaryPrimitives.ReadUInt32BigEndian(source[4..]), BinaryPrimitives.ReadUInt16BigEndian(source[8..]),
            BinaryPrimitives.ReadUInt16BigEndian(source[10..]), BinaryPrimitives.ReadUInt32BigEndian(source[12..]),
            BinaryPrimitives.ReadUInt32BigEndian(source[16..]));
        return true;
    }
}

public sealed record MediaPacket(MediaHeader Header, byte[] Payload);
