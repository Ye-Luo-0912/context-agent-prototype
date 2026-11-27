# 占位词闸门：禁止引入约定之外的第五种说法。
#
# 约定（见 MainWindowViewModel.cs 顶部注释）：
#   未连接 = 连接不存在
#   未读取 = 本机还没去读（点「刷新」可改变）
#   未报告 = 宿主/服务端没提供该字段（我们拿不到）
#   不可用 = 某项能力当前不可用（如剪贴板失败），不是"数据缺失"
#
# 这个脚本只拦"同义反复"的词（未获取/未读到/无法获取…），
# 不拦 未连接/未读取/未报告/不可用 这四个本身。
#
# 用法：pwsh -File scripts/check-vocabulary.ps1
param(
    [string[]]$Paths = @(
        'apps/Agent.Desktop/ViewModels',
        'apps/Agent.Desktop/MainWindow.axaml',
        'apps/Agent.Desktop/MainWindow.axaml.cs'
    )
)
$ErrorActionPreference = 'Stop'

# 约定的四类之外的同义说法：出现即视为漂移。
$banned = @('未获取', '未读到', '无法获取', '拿不到', '没有数据', '尚不可知')

$files = @()
foreach ($p in $Paths) {
    if (-not (Test-Path $p)) { continue }
    if ((Get-Item $p).PSIsContainer) {
        $files += Get-ChildItem $p -Filter '*.cs' -File
    } else {
        $files += Get-Item $p
    }
}

$hits = @()
foreach ($file in $files) {
    $lines = Get-Content $file.FullName
    for ($i = 0; $i -lt $lines.Count; $i++) {
        # 只看用户可见文案：注释行不算（注释里"拿不到"这类大白话是正常的）。
        $probe = $lines[$i].Trim()
        if ($probe -match '^(//|\*|<!---|/\*)') { continue }
        foreach ($word in $banned) {
            if ($lines[$i].Contains($word)) {
                $hits += [pscustomobject]@{
                    文件 = $file.Name
                    行号 = $i + 1
                    词   = $word
                    内容 = $lines[$i].Trim()
                }
            }
        }
    }
}

if ($hits.Count -eq 0) {
    Write-Host 'PASS 占位词未漂移（约定：未连接 / 未读取 / 未报告 / 不可用）' -ForegroundColor Green
    exit 0
}
Write-Host ("FAIL 出现约定之外的说法 {0} 处：" -f $hits.Count) -ForegroundColor Red
$hits | Format-Table -AutoSize | Out-String -Width 220 | Write-Host
Write-Host '     —— 按上面的约定换成四类之一；确有必要新类时先改约定注释。' -ForegroundColor Yellow
exit 1
