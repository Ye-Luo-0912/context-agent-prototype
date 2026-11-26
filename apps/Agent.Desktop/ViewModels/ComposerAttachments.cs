using System;
using System.IO;

namespace FocusAgent.Desktop.ViewModels;

/// <summary>
/// 输入区里的一张文件引用卡片。
/// 只表示「本机文件被引用」，不代表宿主已读取，也不代表已上传。
/// </summary>
public sealed class AttachmentChip
{
    private AttachmentChip(string reference, bool isImage, string glyph, string sizeText, bool outsideWorkspace)
    {
        Reference = reference;
        IsImage = isImage;
        Glyph = glyph;
        SizeText = sizeText;
        IsOutside = outsideWorkspace;
        DisplayName = Path.GetFileName(reference);
        Folder = Path.GetDirectoryName(reference)?.Replace('\\', '/') ?? string.Empty;
    }

    /// <summary>提交时写进目标的引用文本（含前导 @）。</summary>
    public string Reference { get; }

    public string DisplayName { get; }

    public string Folder { get; }

    public bool IsImage { get; }

    /// <summary>按扩展名给的图标字形；没有缩略图时不假装有。</summary>
    public string Glyph { get; }

    /// <summary>文件大小；取不到就是空字符串，不猜。</summary>
    public string SizeText { get; }

    /// <summary>在工作区外（或工作区未知）：需要显式标注，不能默认为「在工作区内」。</summary>
    public bool IsOutside { get; }

    public string OutsideText => IsOutside ? "工作区外" : string.Empty;

    public string ToolTip => IsOutside
        ? $"{Reference}\n在工作区外：宿主按外部路径处理。本机文件引用，不是宿主工件。"
        : $"{Reference}\n本机文件引用，不是宿主工件；是否读取由宿主工具权限决定。";

    public static AttachmentChip From(string relativePath, string absolutePath, bool outsideWorkspace)
    {
        var extension = Path.GetExtension(relativePath).ToLowerInvariant();
        var isImage = extension is ".png" or ".jpg" or ".jpeg" or ".gif" or ".webp" or ".bmp";
        var glyph = extension switch
        {
            ".png" or ".jpg" or ".jpeg" or ".gif" or ".webp" or ".bmp" => "▤",
            ".md" or ".txt" or ".log" => "▦",
            ".cs" or ".rs" or ".ts" or ".js" or ".py" => "▧",
            ".json" or ".jsonl" or ".yaml" or ".yml" or ".toml" => "▨",
            _ => "▪",
        };
        return new AttachmentChip(
            "@" + relativePath,
            isImage,
            glyph,
            DescribeSize(absolutePath),
            outsideWorkspace);
    }

    /// <summary>
    /// 只读文件的元数据（长度），不读内容。
    /// 取不到就返回空——宁可少显示一个数字，也不编一个。
    /// </summary>
    private static string DescribeSize(string absolutePath)
    {
        try
        {
            var info = new FileInfo(absolutePath);
            if (!info.Exists)
            {
                return string.Empty;
            }
            var bytes = info.Length;
            return bytes switch
            {
                < 1024 => $"{bytes} B",
                < 1024 * 1024 => $"{bytes / 1024.0:0.#} KB",
                _ => $"{bytes / (1024.0 * 1024.0):0.#} MB",
            };
        }
        catch (IOException)
        {
            return string.Empty;
        }
        catch (UnauthorizedAccessException)
        {
            return string.Empty;
        }
        catch (ArgumentException)
        {
            return string.Empty;
        }
    }
}
/// <summary>空态里的「最近改动文件」入口：显示文件名，点击加进引用卡片。</summary>
public sealed class RecentFileChip(string path)
{
    public string Path { get; } = path;

    public string DisplayName { get; } = System.IO.Path.GetFileName(path) is { Length: > 0 } name ? name : path;

    public string ToolTip => Path;
}
