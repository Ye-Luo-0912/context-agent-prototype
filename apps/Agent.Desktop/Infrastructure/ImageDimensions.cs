using System;
using System.Buffers.Binary;
using System.IO;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 从文件头读图片的真实像素尺寸。只认能无歧义解析的格式（目前是 PNG）：
/// 解析不出来就返回 null，界面上不显示尺寸——宁可少显示，也不显示错。
/// 注意这与「解码尺寸」是两件事：解码时可能缩放，缩放后的尺寸不是原图尺寸。
/// </summary>
internal static class ImageDimensions
{
    private static readonly byte[] PngSignature = [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];

    /// <summary>读 PNG 的 IHDR 宽高；不是 PNG 或头不完整时返回 null。</summary>
    public static (int Width, int Height)? TryReadPng(Stream stream)
    {
        Span<byte> header = stackalloc byte[24];
        if (!TryFill(stream, header))
        {
            return null;
        }
        if (!header[..8].SequenceEqual(PngSignature))
        {
            return null;
        }
        // IHDR 必须是第一个块：长度(4) 类型(4) 宽(4) 高(4)
        if (header[12] != (byte)'I' || header[13] != (byte)'H'
            || header[14] != (byte)'D' || header[15] != (byte)'R')
        {
            return null;
        }
        var width = BinaryPrimitives.ReadInt32BigEndian(header[16..20]);
        var height = BinaryPrimitives.ReadInt32BigEndian(header[20..24]);
        return width > 0 && height > 0 ? (width, height) : null;
    }

    private static bool TryFill(Stream stream, Span<byte> buffer)
    {
        var read = 0;
        while (read < buffer.Length)
        {
            var got = stream.Read(buffer[read..]);
            if (got <= 0)
            {
                return false;
            }
            read += got;
        }
        return true;
    }
}
