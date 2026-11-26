# 组合属性通知检查：找出"由其它状态派生、但没人 Raise"的属性。
#
# 背景：这个项目已经踩过三次同类 bug——属性值算得对，但集合/字段变化时没人通知，
# 界面就一直显示旧值：
#   · StatusSummary（工作区绑定后仍显示「未绑定工作区」）
#   · ShowEmptyState（矮窗口下空态没收回）
#   · HasLastConversation（空态「继续上次」不出现）
#
# 规则（只报警，不判定）：
#   找出表达式体属性 `public T Name => ...`，其表达式引用了字段、集合或其它属性，
#   且整个 ViewModels 目录里找不到 `Raise(nameof(Name))`。
#
# 用法：pwsh -File scripts/check-vm-notifications.ps1 [-Path <目录>]
param(
    [string]$Path = 'apps/Agent.Desktop/ViewModels'
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Path)) { throw "找不到目录：$Path" }

$files = Get-ChildItem $Path -Filter '*.cs' -File
$text = ($files | ForEach-Object { Get-Content $_.FullName -Raw }) -join "`n"

# 表达式体属性：public <type> Name => ...
$propRx = [regex]'(?m)^\s*public\s+(?:static\s+)?(?:readonly\s+)?[\w\.<>,\[\]\?\s]+?\s+(\w+)\s*=>\s*(.+?);\s*$'

$suspects = @()
foreach ($file in $files) {
    $content = Get-Content $file.FullName -Raw
    foreach ($match in $propRx.Matches($content)) {
        $name = $match.Groups[1].Value
        $expr = $match.Groups[2].Value
        # 只看引用了内部状态（字段 `_x`、集合、或另外一个属性名）的表达式
        $referencesState = $expr -match '_\w+' -or $expr -match '\.(Count|Length)\b' -or $expr -match '\b[A-Z]\w+\.(Any|All|First|Last|Select|Contains)'
        if (-not $referencesState) { continue }
        $hasRaise = $text.Contains("Raise(nameof($name))")
        if (-not $hasRaise) {
            $suspects += [pscustomobject]@{
                文件 = $file.Name
                属性 = $name
                表达式 = ($expr -replace '\s+', ' ').Trim()
            }
        }
    }
}

if ($suspects.Count -eq 0) {
    Write-Host '未发现"派生但没通知"的属性。' -ForegroundColor Green
    exit 0
}
$suspects | Sort-Object 文件, 属性 | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
Write-Host ("共 {0} 条待复查（含误报：只读常量式派生本来就不需要通知）。" -f $suspects.Count) -ForegroundColor Yellow
exit 0
