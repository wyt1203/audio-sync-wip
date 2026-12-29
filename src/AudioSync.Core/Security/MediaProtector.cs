using System.Buffers.Binary;
using System.Security.Cryptography;
using System.Text;
using AudioSync.Core.Protocol;

namespace AudioSync.Core.Security;

/// <summary>
/// Authenticated media datagram protection. Datagram = 20-byte header || ciphertext(payload) || 16-byte tag.
/// The header is authenticated as AAD. Keys are HKDF-SHA256 derived per session and direction.
/// Nonce = sessionId(4) || zero(4) || sequence(4). Retransmissions MUST resend the identical sealed datagram.
/// </summary>
public sealed class MediaProtector : IDisposable
{
    public const int TagSize = 16;
    private readonly AesGcm _sender;
    private readonly AesGcm _receiver;
    private readonly ReplayWindow _replay = new(64);
    private bool _disposed;

    private MediaProtector(byte[] sendKey, byte[] receiveKey)
    {
        _sender = new AesGcm(sendKey, TagSize);
        _receiver = new AesGcm(receiveKey, TagSize);
    }

    public static MediaProtector CreateFromSessionSecret(ReadOnlySpan<byte> secret, uint sessionId, string senderRole, string receiverRole)
    {
        if (secret.Length < 16) throw new ArgumentException("Session secret must be at least 16 bytes.", nameof(secret));
        byte[] salt = new byte[4];
        BinaryPrimitives.WriteUInt32BigEndian(salt, sessionId);
        byte[] ikm = secret.ToArray();
        byte[] sendKey = HKDF.DeriveKey(HashAlgorithmName.SHA256, ikm, 32, salt, Encoding.UTF8.GetBytes($"audiosync/v1 media {senderRole}->{receiverRole}"));
        byte[] receiveKey = HKDF.DeriveKey(HashAlgorithmName.SHA256, ikm, 32, salt, Encoding.UTF8.GetBytes($"audiosync/v1 media {receiverRole}->{senderRole}"));
        return new MediaProtector(sendKey, receiveKey);
    }

    public byte[] Seal(in MediaHeader header, ReadOnlySpan<byte> payload)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        if (payload.Length != header.PayloadLength) throw new ArgumentException("Payload length does not match header.", nameof(payload));
        if (payload.Length > MediaHeader.MaxPayloadLength) throw new ArgumentException("Payload too large.", nameof(payload));
        byte[] datagram = new byte[MediaHeader.Size + payload.Length + TagSize];
        header.Write(datagram);
        Span<byte> nonce = stackalloc byte[12];
        BuildNonce(header.SessionId, header.Sequence, nonce);
        Span<byte> ciphertext = datagram.AsSpan(MediaHeader.Size, payload.Length);
        Span<byte> tag = datagram.AsSpan(MediaHeader.Size + payload.Length, TagSize);
        _sender.Encrypt(nonce, payload, ciphertext, tag, datagram.AsSpan(0, MediaHeader.Size));
        return datagram;
    }

    public bool TryOpen(ReadOnlySpan<byte> datagram, out MediaHeader header, out byte[] payload)
    {
        ObjectDisposedException.ThrowIf(_disposed, this);
        header = default;
        payload = Array.Empty<byte>();
        if (datagram.Length < MediaHeader.Size + TagSize) return false;
        if (!MediaHeader.TryParse(datagram[..MediaHeader.Size], out header, out _)) return false;
        if (datagram.Length != MediaHeader.Size + header.PayloadLength + TagSize) return false;
        Span<byte> plaintext = header.PayloadLength == 0 ? Span<byte>.Empty : new byte[header.PayloadLength];
        Span<byte> nonce = stackalloc byte[12];
        BuildNonce(header.SessionId, header.Sequence, nonce);
        try
        {
            _receiver.Decrypt(nonce, datagram.Slice(MediaHeader.Size, header.PayloadLength),
                datagram.Slice(MediaHeader.Size + header.PayloadLength, TagSize), plaintext, datagram[..MediaHeader.Size]);
        }
        catch (CryptographicException) { return false; }
        if (!_replay.TryAccept(header.Sequence)) return false;
        payload = plaintext.ToArray();
        return true;
    }

    private static void BuildNonce(uint sessionId, uint sequence, Span<byte> nonce)
    {
        if (nonce.Length != 12) throw new ArgumentException("Nonce must be 12 bytes.", nameof(nonce));
        BinaryPrimitives.WriteUInt32BigEndian(nonce[..4], sessionId);
        nonce[4..8].Clear();
        BinaryPrimitives.WriteUInt32BigEndian(nonce[8..], sequence);
    }

    public void Dispose()
    {
        if (_disposed) return;
        _disposed = true;
        _sender.Dispose();
        _receiver.Dispose();
    }
}
