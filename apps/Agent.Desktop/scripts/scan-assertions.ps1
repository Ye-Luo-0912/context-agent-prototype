# 自检断言的「空转」扫描：找出可能永远为真的断言，供人工复查。
#
# 背景：第 37 轮发现一条断言「插入 two.txt，却检查 notepad.exe 不存在」——必然通过，
# 等于没有测试。人眼很难从 100 条里看出这种问题，所以用机械规则先筛一遍。
#
# 规则（只报警、不判定）：
#   1) 条件里 `Contains("字面量")`，而该字面量在同方法的其它位置从未出现
#      —— 可能是断言与被测输入无关（注意：期望输出文案会正常命中，属误报）
#   2) 条件形态恒真：`.Length >= 0`、`.Count >= 0`、`is not null`、`!= null` 结尾
#
# 用法：pwsh -File scripts/scan-assertions.ps1 [-Path <自检文件>]
param(
    [string]$Path = 'apps/Agent.Desktop/SelfCheck/SelfCheckRunner.cs'
)
$ErrorActionPreference = 'Stop'
if (-not (Test-Path $Path)) { throw "找不到自检文件：$Path" }

$text = Get-Content $Path -Raw
$methodRx = [regex]'(?s)private static (?:async )?(?:Task|void) (Check\w+)\(SelfCheckReport report\)\s*\{(.*?)\n    \}'
$expectRx = [regex]'(?s)report\.Expect\(\s*\n\s*"([^"]+)",\s*\n(.*?)\n\s*"'

$rows = @()
foreach ($m in $methodRx.Matches($text)) {
    $method = $m.Groups[1].Value
    $body = $m.Groups[2].Value
    foreach ($e in $expectRx.Matches($body)) {
        $name = $e.Groups[1].Value
        $condition = $e.Groups[2].Value

        foreach ($cm in [regex]::Matches($condition, 'Contains\(\s*"([^"]{2,80})"')) {
            $literal = $cm.Groups[1].Value
            if (([regex]::Matches($body, [regex]::Escape($literal))).Count -le 1) {
                $rows += [pscustomobject]@{ 方法 = $method; 断言 = $name; 类型 = '字面量只出现在断言里'; 详情 = $literal }
            }
        }

        if ($condition -match '\.Length\s*>=\s*0|\.Count\s*>=\s*0|is not null\s*$|!=\s*null\s*$') {
            $rows += [pscustomobject]@{ 方法 = $method; 断言 = $name; 类型 = '条件恒真形态'; 详情 = ($condition -replace '\s+', ' ').Trim() }
        }
    }
}

if ($rows.Count -eq 0) {
    Write-Host '未发现可疑断言。' -ForegroundColor Green
    exit 0
}
$rows | Format-Table -AutoSize | Out-String -Width 200 | Write-Host
Write-Host ("共 {0} 条待人工复查（含误报：期望输出文案会命中第一条规则）。" -f $rows.Count) -ForegroundColor Yellow
exit 0
