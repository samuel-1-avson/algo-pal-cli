<#
.SYNOPSIS
    Safe, DuckDB-preserving Rust build artifact cleanup for Algo Pal (PowerShell 5.1+).
.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dev\cargo-cleanup.ps1 --dry-run
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\dev\cargo-cleanup.ps1 --apply --prune-pdbs
#>
param(
    [Parameter(ValueFromRemainingArguments = $true)]
    [string[]]$CleanupArgs
)

$scriptPath = Join-Path $PSScriptRoot 'cargo-cleanup.py'
if (-not $CleanupArgs -or $CleanupArgs.Count -eq 0) {
    $CleanupArgs = @('--dry-run')
}

$py = Get-Command py -ErrorAction SilentlyContinue
if ($py) {
    & py -3 $scriptPath @CleanupArgs
    exit $LASTEXITCODE
}

$python = Get-Command python -ErrorAction SilentlyContinue
if ($python) {
    & python $scriptPath @CleanupArgs
    exit $LASTEXITCODE
}

Write-Error 'Python 3 was not found on PATH.'
exit 1
