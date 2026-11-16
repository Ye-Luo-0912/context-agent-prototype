using System;
using System.IO;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 桌面端诊断日志：只记录「本地宿主生命周期」这类排查必需的事实
/// （拉起/复用/停止/失败原因），不记录对话内容。
///
/// 单文件追加，超过上限自动截断到最近一半，避免无限增长。
/// 任何失败都吞掉：诊断不能影响主流程。
/// </summary>
public static class DesktopLog
{
    private const long MaxBytes = 256 * 1024;

    private static string FilePath =>
        Path.Combine(
            Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
            "FocusAgent",
            "desktop.log");

    public static void Write(string message)
    {
        try
        {
            Directory.CreateDirectory(Path.GetDirectoryName(FilePath)!);
            var info = new FileInfo(FilePath);
            if (info.Exists && info.Length > MaxBytes)
            {
                var keep = File.ReadAllLines(FilePath);
                File.WriteAllLines(FilePath, keep[(keep.Length / 2)..]);
            }
            File.AppendAllText(FilePath, $"{DateTime.Now:yyyy-MM-dd HH:mm:ss} {message}{Environment.NewLine}");
        }
        catch (Exception)
        {
        }
    }
}
