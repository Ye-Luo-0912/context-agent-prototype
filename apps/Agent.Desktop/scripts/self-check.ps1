<#
.SYNOPSIS
    构建 apps/Agent.Desktop 并运行无界面自检。

.DESCRIPTION
    自检不打开窗口、不连接真实宿主、不写用户数据目录（LOCALAPPDATA 临时指向 %TEMP%）。
    退出码：自检 0=全通过 1=有断言失败 2=自检自身异常 3=超时；构建失败返回构建的退出码。

.EXAMPLE
    pwsh -File apps/Agent.Desktop/scripts/self-check.ps1
    pwsh -File apps/Agent.Desktop/scripts/self-check.ps1 -NoBuild
#>
param(
    [string]$DotnetRoot = 'D:\agent-lab\dotnet',
    [switch]$NoBuild,
    [string]$ReportPath = (Join-Path $env:TEMP 'agent-desktop-selfcheck.txt')
)

$ErrorActionPreference = 'Stop'
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$project = Join-Path $repoRoot 'apps\Agent.Desktop\Agent.Desktop.csproj'
$exe = Join-Path $repoRoot 'apps\Agent.Desktop\bin\Debug\net10.0\Agent.Desktop.exe'

if (Test-Path $DotnetRoot) { $env:DOTNET_ROOT = $DotnetRoot }
# 必须用显式路径：只设 DOTNET_ROOT 不会改变 PATH 里 dotnet 的解析结果，
# 而这台机器 PATH 上的 dotnet 是没有目标 SDK 的（会直接构建失败）。
$dotnet = if (Test-Path (Join-Path $DotnetRoot 'dotnet.exe')) {
    Join-Path $DotnetRoot 'dotnet.exe'
} else {
    'dotnet'
}
$env:DOTNET_CLI_TELEMETRY_OPTOUT = '1'
$env:DOTNET_NOLOGO = '1'

# 先确保没有旧进程占着可执行文件（Windows 上会锁住 bin 下的 exe）。
Get-Process Agent.Desktop -ErrorAction SilentlyContinue | Stop-Process -Force

if (-not $NoBuild) {
    Write-Host '构建 Agent.Desktop…'
    & $dotnet build $project -v q
    if ($LASTEXITCODE -ne 0) {
        Write-Host "构建失败（退出码 $LASTEXITCODE）" -ForegroundColor Red
        exit $LASTEXITCODE
    }
}

if (-not (Test-Path $exe)) {
    Write-Host "找不到可执行文件：$exe" -ForegroundColor Red
    exit 2
}

Remove-Item $ReportPath -ErrorAction SilentlyContinue
$process = Start-Process -FilePath $exe -ArgumentList '--self-check','--self-check-out',$ReportPath -PassThru
# 自检内部有 90 秒看门狗，这里再兜一层，避免卡死整条流水线。
$deadline = (Get-Date).AddSeconds(120)
while (-not $process.HasExited -and (Get-Date) -lt $deadline) { Start-Sleep -Milliseconds 300 }
if (-not $process.HasExited) {
    $process.Kill()
    Write-Host '自检超时（120 秒）' -ForegroundColor Red
    exit 3
}

if (Test-Path $ReportPath) {
    Get-Content $ReportPath -Encoding UTF8
} else {
    Write-Host "自检没有产出报告：$ReportPath" -ForegroundColor Red
}

$code = $process.ExitCode
if ($code -eq 0) {
    Write-Host '自检通过。' -ForegroundColor Green
} else {
    Write-Host "自检失败（退出码 $code）" -ForegroundColor Red
}
exit $code
