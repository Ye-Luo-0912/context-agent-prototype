using System;
using System.Collections.Generic;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Security.Cryptography;
using System.Text;
using FocusAgent.Client;

namespace FocusAgent.Desktop.Infrastructure;

/// <summary>
/// 按工作区拉起本地 agent-host。
///
/// 边界：这里只做「进程 + 端点」的机械动作，不替宿主决定任何权限或任务事实。
/// Windows 上宿主默认管道是固定名，多个工作区会撞在同一管上，所以切换到别的
/// 工作区时必须显式给它一个按工作区摘要派生的管道名。
/// </summary>
public static class AgentHostLauncher
{
    private static readonly List<System.Diagnostics.Process> Started = [];

    /// <summary>当前仍存活的、由本应用启动的宿主数量。</summary>
    public static int ActiveCount
    {
        get
        {
            lock (Started)
            {
                Started.RemoveAll(process =>
                {
                    try
                    {
                        return process.HasExited;
                    }
                    catch (Exception)
                    {
                        return true;
                    }
                });
                return Started.Count;
            }
        }
    }

    /// <summary>停止由本应用启动的宿主；外部启动的不动。</summary>
    public static int StopStartedHosts()
    {
        var stopped = 0;
        var seen = 0;
        lock (Started)
        {
            foreach (var process in Started)
            {
                seen++;
                try
                {
                    if (!process.HasExited)
                    {
                        process.Kill();
                        stopped++;
                    }
                }
                catch (Exception failure)
                {
                    DesktopLog.Write($"stop host pid={SafeId(process)} failed: {failure.Message}");
                }
            }
            Started.Clear();
        }
        DesktopLog.Write($"exit stop: candidates={seen} stopped={stopped}");
        return stopped;
    }

    private static string SafeId(System.Diagnostics.Process process)
    {
        try
        {
            return process.Id.ToString();
        }
        catch (Exception)
        {
            return "?";
        }
    }

    /// <summary>与工作区一一对应的管道名；同一路径永远得到同一个名字。</summary>
    public static string PipeNameFor(string workspaceRoot) =>
        "focus-agent.ws-" + WorkspaceIdentity.Resolve(workspaceRoot).EndpointSuffix;

    /// <summary>端点是否已经有宿主在监听（Windows 命名管道目录里能看到同名对象）。</summary>
    public static bool PipeExists(string pipeName)
    {
        try
        {
            return Directory.EnumerateFiles(@"\\.\pipe\")
                .Any(path => path.EndsWith(pipeName, StringComparison.OrdinalIgnoreCase));
        }
        catch (Exception)
        {
            return false;
        }
    }

    /// <summary>先用显式宿主路径，再找发行包和仓库构建产物。</summary>
    public static string? ResolveHostPath() =>
        ResolveHostPath(AppContext.BaseDirectory, Environment.GetEnvironmentVariable("FOCUS_AGENT_HOST"));

    internal static string? ResolveHostPath(string baseDir, string? explicitPath)
    {
        if (!string.IsNullOrWhiteSpace(explicitPath) && File.Exists(explicitPath))
        {
            return explicitPath;
        }

        var name = OperatingSystem.IsWindows() ? "agent-host.exe" : "agent-host";
        var candidates = new[]
        {
            Path.Combine(baseDir, name),
            Path.GetFullPath(Path.Combine(baseDir, "..", name)),
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "..", "..", "..", "target", "debug", name)),
            Path.GetFullPath(Path.Combine(baseDir, "..", "..", "..", "..", "..", "target", "release", name)),
        };
        return candidates.FirstOrDefault(File.Exists);
    }

    /// <summary>
    /// 启动宿主并等待端点出现。返回 false 时 message 是给用户看的原因，
    /// 不会假装已经连上。
    /// </summary>
    public static bool TryStart(string workspaceRoot, string pipeName, out string message)
        => TryStartCore(workspaceRoot, pipeName, null, null, out message);

    public static bool TryStartOperatorSession(string workspaceRoot, string profilePath, string session,
        out string endpoint, out string message)
    {
        endpoint = string.Empty;
        if (session.Length is 0 or > 64 || session.Any(c =>
            !(char.IsAsciiLetterOrDigit(c) || c is '-' or '_')))
        {
            message = "请输入有效的命名会话名称";
            return false;
        }
        try
        {
            profilePath = Path.GetFullPath(profilePath);
            using var profile = new FileStream(profilePath, FileMode.Open, FileAccess.Read, FileShare.Read);
            if (profile.Length > 128 * 1024)
            {
                message = "会话配置超过 128 KB";
                return false;
            }
            var bytes = Convert.ToHexString(SHA256.HashData(profile));
            var key = Convert.ToHexString(SHA256.HashData(
                Encoding.UTF8.GetBytes($"{workspaceRoot}\n{profilePath}\n{session}\n{bytes}")))[..24].ToLowerInvariant();
            endpoint = OperatingSystem.IsWindows()
                ? $"focus-agent.operator-{key}"
                : Path.Combine(Path.GetDirectoryName(AgentTransports.DefaultEndpoint())!, $"focus-agent-operator-{key}.sock");
            return TryStartCore(workspaceRoot, endpoint, profilePath, session, out message);
        }
        catch (Exception failure)
        {
            message = $"无法打开会话配置（{failure.GetType().Name}）";
            return false;
        }
    }

    private static bool EndpointExists(string endpoint) =>
        OperatingSystem.IsWindows() ? PipeExists(endpoint) : File.Exists(endpoint);

    private static bool TryStartCore(string workspaceRoot, string endpoint, string? profilePath,
        string? session, out string message)
    {
        message = string.Empty;
        if ((!string.IsNullOrEmpty(workspaceRoot) || profilePath is null) && !Directory.Exists(workspaceRoot))
        {
            message = "工作区目录不存在";
            return false;
        }

        var host = ResolveHostPath();
        if (host is null)
        {
            message = "未找到本地宿主程序（可用 FOCUS_AGENT_HOST 指定）";
            return false;
        }

        // Reopening a named Task requires the child to validate the exact
        // profile and acquire the session lease. A file or pipe left behind by
        // another process is not a successful takeover.
        if (profilePath is null && EndpointExists(endpoint))
        {
            message = "本地宿主已在运行";
            DesktopLog.Write($"reuse host endpoint={endpoint}");
            return true;
        }

        try
        {
            var logPath = Path.Combine(
                Environment.GetFolderPath(Environment.SpecialFolder.LocalApplicationData),
                "FocusAgent",
                $"host-{Path.GetFileName(endpoint)}.log");
            Directory.CreateDirectory(Path.GetDirectoryName(logPath)!);

            var info = new ProcessStartInfo(host)
            {
                UseShellExecute = false,
                CreateNoWindow = true,
                RedirectStandardOutput = true,
                RedirectStandardError = true,
            };
            if (workspaceRoot.Length > 0)
            {
                info.ArgumentList.Add("--workdir");
                info.ArgumentList.Add(workspaceRoot);
            }
            info.ArgumentList.Add(OperatingSystem.IsWindows() ? "--pipe" : "--socket");
            info.ArgumentList.Add(endpoint);
            if (profilePath is not null)
            {
                info.ArgumentList.Add("--settings");
                info.ArgumentList.Add(profilePath);
                info.ArgumentList.Add("--session");
                info.ArgumentList.Add(session!);
            }

            // 外部能力（含 web 搜索）只能通过 MCP 接入，而 MCP 是启动参数。
            // 没配置就不传；配置了但文件不在也不传——绝不传一个坏路径让宿主
            // 启动失败（宿主对无法解析的配置是失败关闭的）。
            if (profilePath is null && McpConfigStore.ConfiguredPath is { Length: > 0 } mcpConfig)
            {
                info.ArgumentList.Add("--mcp-config");
                info.ArgumentList.Add(mcpConfig);
            }

            var process = new Process { StartInfo = info };
            // 逐行追加，不长期持有句柄：同一工作区多次启动不会互相锁日志文件。
            void LogLine(string? line)
            {
                if (line is null)
                {
                    return;
                }
                try
                {
                    File.AppendAllText(logPath, line + Environment.NewLine);
                }
                catch (Exception)
                {
                }
            }
            var namedReady = 0;
            var readyLine = OperatingSystem.IsWindows()
                ? $@"host: serving named pipe \\.\pipe\{endpoint}"
                : $"host: serving UDS {endpoint}";
            process.OutputDataReceived += (_, e) => LogLine(e.Data);
            process.ErrorDataReceived += (_, e) =>
            {
                LogLine(e.Data);
                if (e.Data == readyLine)
                {
                    System.Threading.Interlocked.Exchange(ref namedReady, 1);
                }
            };
            process.Start();
            DesktopLog.Write($"launch host pid={process.Id} workspace={workspaceRoot} endpoint={endpoint}");
            process.BeginOutputReadLine();
            process.BeginErrorReadLine();
            lock (Started)
            {
                Started.Add(process);
            }

            for (var attempt = 0; attempt < 40; attempt++)
            {
                if (process.HasExited)
                {
                    DesktopLog.Write($"host exited early code={process.ExitCode} endpoint={endpoint}");
                    message = $"本地宿主启动后立即退出（code {process.ExitCode}）";
                    return false;
                }
                if (EndpointExists(endpoint) && (profilePath is null || System.Threading.Volatile.Read(ref namedReady) == 1))
                {
                    message = "已启动本地宿主";
                    DesktopLog.Write($"host ready endpoint={endpoint}");
                    return true;
                }
                System.Threading.Thread.Sleep(150);
            }

            message = "本地宿主已启动但连接未就绪";
            return false;
        }
        catch (Exception failure)
        {
            DesktopLog.Write($"launch host failed: {failure.Message}");
            message = $"启动宿主失败：{failure.Message}";
            return false;
        }
    }
}
