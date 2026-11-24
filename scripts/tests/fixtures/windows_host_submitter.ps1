param([Parameter(Mandatory = $true)][string]$Identity, [string]$EvidenceRelative = 'target')
$ErrorActionPreference = 'Stop'
& (Join-Path $PSScriptRoot '../../terminal_bench_pilot/launch_independent_e2e.ps1') -Identity $Identity -EvidenceRelative $EvidenceRelative -LocalFixture
Start-Sleep -Seconds 45
