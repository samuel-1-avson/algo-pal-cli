<#
.SYNOPSIS
    Hash-stamped green gate for Algo Pal (V-01).

.DESCRIPTION
    Matches scripts/dev/preflight.sh: format check, clippy with warnings
    denied, workspace tests, parity, doctests, cargo deny, cargo audit and
    cargo llvm-cov coverage. With -Stamp it also writes
    target/preflight-stamp.json with the commit SHA, the system and its tools,
    every gate's state and duration, test counts and coverage state.

    All ALGOPAL_* directories point at an isolated preflight sandbox; Run 4
    (~/.algopal/soak-e07c) is never touched.

.PARAMETER Quick
    Format, clippy and the staged-.env guard only; skip tests/deny/audit.

.PARAMETER Deny
    Accepted for compatibility; cargo deny and cargo audit are part of every
    full run, with or without this switch.

.PARAMETER Stamp
    Write target/preflight-stamp.json (or -StampPath).

.PARAMETER Coverage
    Accepted for compatibility; every full run includes
    `cargo llvm-cov --workspace --summary-only --json` (requires
    cargo-llvm-cov and the llvm-tools-preview component).

.PARAMETER NoCoverage
    Skip the coverage gate on a full run (the stamp records it as skipped).

.PARAMETER StampPath
    Where to write the stamp; relative paths are repo-relative.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts/dev/preflight.ps1 -Stamp
#>
[CmdletBinding()]
param(
    [switch]$Quick,
    [switch]$Deny,
    [switch]$Stamp,
    [switch]$Coverage,
    [switch]$NoCoverage,
    [string]$StampPath = 'target/preflight-stamp.json'
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Push-Location $root

# Choose the target dir before dot-sourcing: cargo-env.ps1 forces its own.
# Prefer the audit target (the one the bash gate and the healed DuckDB build
# use); fall back to an inherited/root target elsewhere (e.g. GitHub runners).
$targetDir = $env:CARGO_TARGET_DIR
if (Test-Path -LiteralPath 'C:/Users/samue/.algopal-audit-20261213/target') {
    $targetDir = 'C:/Users/samue/.algopal-audit-20261213/target'
}
if (-not $targetDir -or -not (Test-Path -LiteralPath $targetDir)) {
    $targetDir = Join-Path $root 'target'
}

try {
    if (Test-Path -LiteralPath (Join-Path $root 'scripts\dev\cargo-env.ps1')) {
        # Local Windows host: prepare the MSVC environment. On GitHub runners
        # the hardcoded VS path below does not exist (VS 18 Community is a
        # local install), and hosted images already expose link.exe, so only
        # dot-source when the local VS toolchain is actually present.
        if (Test-Path -LiteralPath 'C:/Program Files/Microsoft Visual Studio/18/Community/VC/Tools/MSVC/14.51.36231') {
            . (Join-Path $root 'scripts\dev\cargo-env.ps1')
        }
    }
    $env:CARGO_TARGET_DIR = $targetDir
    if (-not $env:CARGO_BUILD_JOBS) { $env:CARGO_BUILD_JOBS = '4' }
    $env:CARGO_INCREMENTAL = '0'
    $env:CARGO_TERM_COLOR = 'never'
    if (-not $env:INSTA_UPDATE) { $env:INSTA_UPDATE = 'no' }
    Remove-Item Env:GATE_SANDBOX -ErrorAction SilentlyContinue
    $cargoBin = Join-Path $env:USERPROFILE '.cargo\bin'
    if ((Test-Path -LiteralPath $cargoBin) -and ($env:PATH -notlike "*$cargoBin*")) {
        $env:PATH = "$cargoBin;$env:PATH"
    }

    $sandbox = if ($env:ALGOPAL_PREFLIGHT_SANDBOX) { $env:ALGOPAL_PREFLIGHT_SANDBOX } else { Join-Path ([System.IO.Path]::GetTempPath()) 'algopal-preflight' }
    if ($sandbox -match 'soak-e07c') { throw "preflight: refusing sandbox '$sandbox' (Run 4 path)" }
    foreach ($name in @('config', 'data', 'cache', 'logs', 'history')) {
        New-Item -ItemType Directory -Force -Path (Join-Path $sandbox $name) | Out-Null
    }
    # The program takes every ALGOPAL_* variable for a setting. The name above is
    # not one, and a setting of this account must not change what is tested.
    Get-ChildItem Env:ALGOPAL_* | Remove-Item
    $env:ALGOPAL_ALERTS__DESKTOP = 'false'
    $env:ALGOPAL_CONFIG_DIR = Join-Path $sandbox 'config'
    $env:ALGOPAL_DATA_DIR = Join-Path $sandbox 'data'
    $env:ALGOPAL_CACHE_DIR = Join-Path $sandbox 'cache'
    $env:ALGOPAL_LOG_DIR = Join-Path $sandbox 'logs'
    $env:ALGOPAL_HISTORY_DIR = Join-Path $sandbox 'history'
    $logDir = Join-Path $sandbox 'logs'

    $commitSha = 'unknown'
    $branch = 'unknown'
    try { $commitSha = (& git rev-parse HEAD 2>$null | Select-Object -First 1) } catch { }
    try { $branch = (& git rev-parse --abbrev-ref HEAD 2>$null | Select-Object -First 1) } catch { }
    $dirtyLines = @(& git status --porcelain 2>$null | Where-Object { $_ })
    $dirtyCount = $dirtyLines.Count
    Write-Host "preflight: commit $($commitSha.Substring(0, [Math]::Min(7, $commitSha.Length))) on $branch"
    Write-Host "preflight: CARGO_TARGET_DIR=$($env:CARGO_TARGET_DIR) sandbox=$sandbox"

    # Stage guard: no .env file may ever reach a commit.
    $secretDetail = 'no .env* file staged'
    $secretState = 'PASS'
    $staged = @()
    try {
        $staged = @(& git -c core.quotepath=false diff --cached --name-only 2>$null | Where-Object { $_ })
    } catch { }
    $stagedBad = @($staged | Where-Object { ($_ -match '(^|/)\.env($|\.)') -and ($_ -notmatch '\.env\.example$') })
    if ($stagedBad.Count -gt 0) {
        $secretState = 'FAIL'
        $secretDetail = 'staged credential-like file(s): ' + ($stagedBad -join ' ')
        Write-Host "preflight: FAIL $secretDetail" -ForegroundColor Red
    }

    $results = [ordered]@{}
    $failed = 0

    function Invoke-Gate {
        param([string]$Name, [string[]]$Arguments)
        $log = Join-Path $logDir ("preflight-{0}.log" -f $Name)
        $stopwatch = [System.Diagnostics.Stopwatch]::StartNew()
        $old = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try {
            & cargo @Arguments 2>&1 | ForEach-Object { "$_" } | Out-File -FilePath $log -Encoding utf8
            $code = $LASTEXITCODE
        } finally {
            $ErrorActionPreference = $old
            $stopwatch.Stop()
        }
        $seconds = [math]::Round($stopwatch.Elapsed.TotalSeconds, 1)
        $state = if ($code -eq 0) { 'PASS' } else { 'FAIL' }
        $colour = if ($code -eq 0) { 'Green' } else { 'Red' }
        Write-Host ("  {0,-28} {1,-4} {2,7}s  (exit {3}, log {4})" -f $Name, $state, $seconds, $code, $log) -ForegroundColor $colour
        if ($code -ne 0) {
            Write-Host "  ---- $Name failure excerpt ----" -ForegroundColor Red
            Get-Content -LiteralPath $log | Select-String -Pattern '^error(\[|:)|^warning: unused|^\s+(FAIL|TIMEOUT) ' | Select-Object -First 15 | ForEach-Object { Write-Host "  $_" }
            $script:failed = $script:failed + 1
        }
        $script:results[$Name] = [ordered]@{
            state            = $state
            exit_code        = [int]$code
            duration_seconds = [double]$seconds
        }
    }

    function Get-NextestCounts {
        param([string]$LogPath)
        $counts = [ordered]@{ passed = 0; failed = 0; skipped = 0 }
        if (-not (Test-Path -LiteralPath $LogPath)) { return $counts }
        $line = Get-Content -LiteralPath $LogPath | Where-Object { $_ -match '^\s*Summary \[' } | Select-Object -Last 1
        if (-not $line) {
            Write-Host "preflight: warning: no nextest Summary line in $LogPath" -ForegroundColor Yellow
            return $counts
        }
        foreach ($key in @('passed', 'failed', 'skipped')) {
            $m = [regex]::Match($line, '(\d+)\s+' + $key)
            if ($m.Success) { $counts[$key] = [int]$m.Groups[1].Value }
        }
        return $counts
    }

    # The first line that a command prints. Empty if it cannot run.
    function Get-FirstLine {
        param([string]$Command, [string[]]$Arguments)
        $old = $ErrorActionPreference
        $ErrorActionPreference = 'Continue'
        try { "$(& $Command @Arguments 2>$null | Select-Object -First 1)" } catch { '' } finally { $ErrorActionPreference = $old }
    }

    $testsCounts = $null
    $parityCounts = $null
    $coverageState = 'SKIPPED'
    $coveragePercent = $null
    $coverageReason = '-Coverage not requested'

    if ($secretState -eq 'FAIL') { $failed = $failed + 1 }

    Invoke-Gate 'fmt' @('fmt', '--all', '--check')
    Invoke-Gate 'clippy' @('clippy', '--workspace', '--all-targets', '--', '-D', 'warnings')

    if (-not $Quick) {
        Invoke-Gate 'nextest' @('nextest', 'run', '--workspace', '--no-fail-fast', '--failure-output', 'immediate')
        $testsCounts = Get-NextestCounts (Join-Path $logDir 'preflight-nextest.log')
        Invoke-Gate 'parity' @('nextest', 'run', '-p', 'ap-testkit', '--features', 'parity', '--no-fail-fast')
        $parityCounts = Get-NextestCounts (Join-Path $logDir 'preflight-parity.log')
        Invoke-Gate 'doctests' @('test', '--workspace', '--doc')
        Invoke-Gate 'deny' @('deny', 'check')
        Invoke-Gate 'audit' @('audit')
    }

    if ((-not $Quick) -and (-not $NoCoverage)) {
        $haveCoverage = $false
        try {
            $old = $ErrorActionPreference
            $ErrorActionPreference = 'Continue'
            & cargo llvm-cov --version *> $null
            if ($LASTEXITCODE -eq 0) { $haveCoverage = $true }
        } catch { $haveCoverage = $false } finally { $ErrorActionPreference = $old }
        if ($haveCoverage) {
            $coverageReason = 'cargo llvm-cov'
            Invoke-Gate 'coverage' @('llvm-cov', '--workspace', '--summary-only', '--json')
            if ($results['coverage'].state -eq 'PASS') {
                $coverageState = 'PASS'
                $raw = Get-Content -LiteralPath (Join-Path $logDir 'preflight-coverage.log') -Raw
                $start = $raw.IndexOf('{"data"')
                if ($start -lt 0) { $start = $raw.IndexOf('{"type"') }
                if ($start -ge 0) {
                    try {
                        $doc = $raw.Substring($start) | ConvertFrom-Json
                        $totals = if ($doc.data -is [System.Array]) { $doc.data[0].totals } else { $doc.data.totals }
                        $coveragePercent = [double]$totals.lines.percent
                    } catch {
                        Write-Host "preflight: warning: could not parse cargo llvm-cov JSON" -ForegroundColor Yellow
                    }
                }
            } else {
                $coverageState = 'FAIL'
            }
        } else {
            $coverageState = 'FAIL'
            $coverageReason = 'cargo-llvm-cov is not installed'
            $failed = $failed + 1
            Write-Host 'preflight: FAIL coverage requested but cargo-llvm-cov is not installed' -ForegroundColor Red
        }
    }

    Write-Host ''
    foreach ($key in $results.Keys) {
        $r = $results[$key]
        Write-Host ("  {0,-28} {1,6}  {2,7:N1}s" -f $key, $r.state, $r.duration_seconds)
    }
    Write-Host ''

    $overall = if ($failed -eq 0) { 'PASS' } else { 'FAIL' }
    if ($Stamp) {
        $stampAbs = if ($StampPath -match '^([A-Za-z]:|/|\\)') { $StampPath } else { Join-Path $root $StampPath }
        $stampDir = Split-Path -Parent $stampAbs
        if ($stampDir -and -not (Test-Path -LiteralPath $stampDir)) {
            New-Item -ItemType Directory -Force -Path $stampDir | Out-Null
        }
        $stampDoc = [ordered]@{
            schema_version     = '1.1'
            generated_at       = (Get-Date).ToUniversalTime().ToString("yyyy-MM-dd'T'HH:mm:ss'Z'")
            # The image is the one of a hosted runner; empty on a computer of ours.
            platform           = [ordered]@{
                system = '{0} {1}' -f [System.Runtime.InteropServices.RuntimeInformation]::OSDescription.Trim(), [System.Runtime.InteropServices.RuntimeInformation]::OSArchitecture
                image  = "$($env:ImageOS) $($env:ImageVersion)".Trim()
            }
            tools              = [ordered]@{
                rustc   = Get-FirstLine 'rustc' @('--version')
                cargo   = Get-FirstLine 'cargo' @('--version')
                nextest = Get-FirstLine 'cargo' @('nextest', '--version')
            }
            commit_sha         = $commitSha
            branch             = $branch
            working_tree_dirty = ($dirtyCount -gt 0)
            dirty_file_count   = $dirtyCount
            quick              = [bool]$Quick
            counts             = [ordered]@{
                tests  = $testsCounts
                parity = $parityCounts
            }
            coverage           = [ordered]@{
                enabled      = [bool]((-not $Quick) -and (-not $NoCoverage))
                state        = $coverageState
                line_percent = $coveragePercent
                note         = $coverageReason
            }
            secret_scan        = [ordered]@{
                state  = $secretState
                detail = $secretDetail
            }
            gates              = $results
            overall            = $overall
        }
        $json = $stampDoc | ConvertTo-Json -Depth 8
        $utf8 = New-Object System.Text.UTF8Encoding($false)
        [System.IO.File]::WriteAllText($stampAbs, $json + [Environment]::NewLine, $utf8)
        Write-Host "preflight: stamp written to $stampAbs (overall $overall)"
    }

    if ($failed -gt 0) {
        throw "preflight: FAILED ($failed gate(s))"
    }
    Write-Host 'preflight: all gates passed' -ForegroundColor Green
} finally {
    Pop-Location
}
