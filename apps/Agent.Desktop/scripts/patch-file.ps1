# 精确改文件：**锚点必须命中，命中数必须符合预期**，否则直接失败退出。
#
# 为什么需要它：本项目反复用 `(Get-Content -Raw).Replace(...)` 做批量替换，
# 缩进或措辞一变就静默不生效——构建照过、断言照绿，只有真机才看得出没改。
# 已经踩过至少三次（断言锚点 ×2、计时器调用点 ×1）。
#
# 用法：
#   pwsh -File scripts/patch-file.ps1 -File apps/Agent.Desktop/X.axaml `
#        -From '<Border DockPanel.Dock="Top"' -To '<Border x:Name="Banner"' -Expect 1
#
#   -Expect 0 表示「断言这段文本不存在」（用于验证已删除）
#   -DryRun    只报告命中数，不写文件
param(
    [Parameter(Mandatory = $true)][string]$File,
    [Parameter(Mandatory = $true)][string]$From,
    [Parameter(Mandatory = $true)][string]$To,
    # 期望命中次数；默认 1。0 表示期望不存在。
    [int]$Expect = 1,
    [switch]$DryRun
)

$ErrorActionPreference = 'Stop'
$repoRoot = Resolve-Path (Join-Path $PSScriptRoot '..\..\..')
$path = if ([System.IO.Path]::IsPathRooted($File)) { $File } else { Join-Path $repoRoot $File }
if (-not (Test-Path $path)) { Write-Host "FAIL 文件不存在：$path" -ForegroundColor Red; exit 1 }

$original = Get-Content $path -Raw
$normalized = $original -replace "`r`n", "`n"
$needle = $From -replace "`r`n", "`n"
$replacement = $To -replace "`r`n", "`n"

$hits = ([regex]::Matches($normalized, [regex]::Escape($needle))).Count

if ($Expect -eq 0) {
    if ($hits -eq 0) {
        Write-Host "PASS 期望不存在：命中 0 次（$([System.IO.Path]::GetFileName($path))）" -ForegroundColor Green
        exit 0
    }
    Write-Host ("FAIL 期望这段文本不存在，但命中了 {0} 次：{1}" -f $hits, $needle.Substring(0, [Math]::Min(60, $needle.Length))) -ForegroundColor Red
    exit 1
}

if ($hits -eq 0) {
    Write-Host ("FAIL 锚点未命中（0 次）：{0}" -f $needle.Substring(0, [Math]::Min(80, $needle.Length))) -ForegroundColor Red
    Write-Host '     —— 缩进、换行或措辞与文件实际内容不符；请先打印原文核对。' -ForegroundColor Yellow
    exit 1
}

if ($hits -ne $Expect) {
    Write-Host ("FAIL 命中 {0} 次，期望 {1} 次：锚点不唯一，批量替换会误伤其它位置。" -f $hits, $Expect) -ForegroundColor Red
    Write-Host ("     —— " + $needle.Substring(0, [Math]::Min(80, $needle.Length))) -ForegroundColor Yellow
    exit 1
}

if ($DryRun) {
    Write-Host ("PASS 命中 {0} 次（未写入，DryRun）" -f $hits) -ForegroundColor Green
    exit 0
}

$updated = $normalized.Replace($needle, $replacement)
Set-Content $path $updated -Encoding utf8 -NoNewline

$check = Get-Content $path -Raw
if (-not ($check -replace "`r`n", "`n").Contains($replacement)) {
    Write-Host 'FAIL 写入后回读不到替换内容' -ForegroundColor Red
    exit 1
}
Write-Host ("PASS 已替换 {0} 处：{1}（{2} → {3} 字节）" -f $hits, $path, $original.Length, $check.Length) -ForegroundColor Green
exit 0
