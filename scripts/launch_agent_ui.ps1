# 一键启动 Focus Agent 工作台（Rust host + Avalonia 桌面端）
#
# 用法：
#   pwsh -File scripts/launch_agent_ui.ps1 -Workspace D:\agent-lab\my-project
#
# 做的事：
#   1. 设置本地 .NET 10 运行时（DOTNET_ROOT）与模型通道环境变量
#   2. 如果默认命名管道没有 host 在听，就启动 target\debug\agent-host.exe
#   3. 启动 apps\Agent.Desktop 的调试构建
#
# 边界：host 只服务一个工作区；同一管道名同时只能有一个 host。
# 模型凭据仍走环境变量，不写入工作区、也不进 agent 的设置文件。

param(
    [string]$Workspace = (Get-Location).Path,
    [string]$DotnetRoot = "D:\agent-lab\dotnet",
    [string]$BaseUrl = "http://127.0.0.1:3425/v1",
    [string]$Model = "opencode-go/deepseek-v4.1-flash",
    [string]$Proxy = "http://127.0.0.1:7897",
    [switch]$SkipHost
)

$ErrorActionPreference = "Stop"
$repo = Split-Path -Parent $PSScriptRoot
$pipeName = "focus-agent.platform.v1"

if (-not (Test-Path $Workspace)) { throw "workspace not found: $Workspace" }
if (-not (Test-Path "$DotnetRoot\dotnet.exe")) { throw "local .NET runtime missing: $DotnetRoot" }

# 模型通道：本地中转不需要真实 key，但 provider 配置必须存在。
$env:OPENAI_API_KEY = "local-relay"
$env:OPENAI_BASE_URL = $BaseUrl
$env:OPENAI_MODEL = $Model
$env:OPENAI_API_PROTOCOL = "chat"
$env:OPENAI_CONTEXT_WINDOW = "65536"
$env:OPENAI_MAX_OUTPUT_TOKENS = "16384"
$env:OPENAI_CHAT_THINKING = "disabled"
$env:NO_PROXY = "127.0.0.1,localhost"
$env:HTTP_PROXY = $Proxy
$env:HTTPS_PROXY = $Proxy

# 桌面端与 host 都需要能找到我们本地安装的 .NET 10。
$env:DOTNET_ROOT = $DotnetRoot

$hostExe = Join-Path $repo "target\debug\agent-host.exe"
$desktopExe = Join-Path $repo "apps\Agent.Desktop\bin\Debug\net10.0\Agent.Desktop.exe"
foreach ($exe in @($hostExe, $desktopExe)) {
    if (-not (Test-Path $exe)) {
        throw "missing build artifact: $exe (run: cargo build -p agent-host; dotnet build apps/Agent.Desktop)"
    }
}

$listening = Get-ChildItem \\.\pipe\ -ErrorAction SilentlyContinue | Where-Object Name -eq $pipeName
if (-not $listening -and -not $SkipHost) {
    Write-Host "starting host for $Workspace"
    Start-Process -FilePath $hostExe -ArgumentList @("--workdir", $Workspace) -WindowStyle Hidden | Out-Null
    for ($i = 0; $i -lt 40; $i++) {
        Start-Sleep -Milliseconds 250
        $listening = Get-ChildItem \\.\pipe\ -ErrorAction SilentlyContinue | Where-Object Name -eq $pipeName
        if ($listening) { break }
    }
    if (-not $listening) { throw "host did not bind $pipeName" }
} elseif ($listening) {
    Write-Host "host already listening on $pipeName (workspace is whatever that host serves)"
}

Write-Host "starting desktop"
Start-Process -FilePath $desktopExe | Out-Null
