<#
.SYNOPSIS
    Run the gate that GitHub Actions would have run.

.DESCRIPTION
    Actions are unavailable on this repository (billing), so the gate lives
    here: format check, clippy with warnings denied, and the workspace test
    suite. Run it before committing a phase or pushing a branch, and always
    before cutting a release.

.PARAMETER Quick
    Format and clippy only; skip the test suite.

.PARAMETER Deny
    Also run `cargo deny check` (needs Git for Windows on PATH).

.EXAMPLE
    .\scripts\dev\preflight.ps1
#>
[CmdletBinding()]
param(
    [switch]$Quick,
    [switch]$Deny
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Push-Location $root

$results = [System.Collections.Generic.List[object]]::new()

function Invoke-Gate([string]$name, [scriptblock]$block) {
    Write-Host ''
    Write-Host "== $name" -ForegroundColor Cyan
    $started = Get-Date
    & $block
    $code = $LASTEXITCODE
    $seconds = [math]::Round(((Get-Date) - $started).TotalSeconds, 1)
    $state = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
    $colour = if ($code -eq 0) { 'Green' } else { 'Red' }
    Write-Host "== $name $state (${seconds}s)" -ForegroundColor $colour
    $results.Add([pscustomobject]@{ Gate = $name; State = $state; Seconds = $seconds; Code = $code })
}

try {
    Write-Host 'preflight: preparing the Rust environment'
    . (Join-Path $root 'scripts\dev\cargo-env.ps1')

    $gitCmd = 'C:\Program Files\Git\cmd'
    if ((Test-Path -LiteralPath $gitCmd) -and ($env:PATH -notlike "*$gitCmd*")) {
        $env:PATH = "$gitCmd;$env:PATH"
    }

    Invoke-Gate 'cargo fmt --all --check' { cargo fmt --all --check }
    Invoke-Gate 'cargo clippy --workspace --all-targets -D warnings' {
        cargo clippy --workspace --all-targets -- -D warnings
    }
    if (-not $Quick) {
        Invoke-Gate 'cargo nextest run --workspace' { cargo nextest run --workspace }
    }
    if ($Deny) {
        Invoke-Gate 'cargo deny check' { cargo deny check }
    }
} finally {
    Pop-Location
}

Write-Host ''
$failed = @($results | Where-Object { $_.State -eq 'FAIL' })
foreach ($r in $results) {
    Write-Host ("  {0,-45} {1,6}  {2,7}s" -f $r.Gate, $r.State, $r.Seconds)
}
if ($failed.Count -gt 0) {
    throw "$($failed.Count) gate(s) failed: $(($failed | ForEach-Object { $_.Gate }) -join ', ')"
}
Write-Host 'preflight: all gates passed' -ForegroundColor Green
