# 主题键一致性检查。
#
# 范围：**颜色类**键（`<Color>` 与 `<SolidColorBrush>`）。
# 浅色主题只覆盖颜色；字体、字号、圆角、高度这类令牌与主题无关，仍由 Theme.axaml 提供。
#
# 背景：第 9 轮浅色字典漏了 16 个组件键，启动直接崩在 StaticResource 上。
param(
    [string]$Dark = 'apps/Agent.Desktop/Theme.axaml',
    [string]$Light = 'apps/Agent.Desktop/ThemeLight.axaml'
)
$ErrorActionPreference = 'Stop'

function Get-ColorKeys([string]$path) {
    if (-not (Test-Path $path)) { throw "找不到主题文件：$path" }
    $text = Get-Content $path -Raw
    $colors = [regex]::Matches($text, '<Color x:Key="([^"]+)"') | ForEach-Object { $_.Groups[1].Value }
    $brushes = [regex]::Matches($text, '<SolidColorBrush x:Key="([^"]+)"') | ForEach-Object { $_.Groups[1].Value }
    return @(($colors + $brushes) | Sort-Object -Unique)
}

$darkKeys = Get-ColorKeys $Dark
$lightKeys = Get-ColorKeys $Light
$missing = @($darkKeys | Where-Object { $lightKeys -notcontains $_ })

Write-Host ("颜色键：深色 {0} 个，浅色 {1} 个" -f $darkKeys.Count, $lightKeys.Count)
if ($missing.Count -gt 0) {
    Write-Host ("FAIL 浅色缺少 {0} 个颜色键：{1}" -f $missing.Count, (($missing | Select-Object -First 12) -join '、')) -ForegroundColor Red
    exit 1
}
Write-Host "PASS 浅色覆盖深色的全部颜色键" -ForegroundColor Green
exit 0