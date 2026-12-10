<#
.SYNOPSIS
    Build Algo Pal and walk its paper-trading surface in PowerShell.

.DESCRIPTION
    Sets the Rust build environment for this host, builds the `algopal` binary
    if it is missing, then runs the commands that exist today in a readable
    order: market data, quant, the daemon, the paper order loop, the ledger,
    the kill switch, and finally the interactive TUI.

    The daemon runs first on purpose. It owns the ledger and it pumps the paper
    venue; an order confirmed with no daemon running is recorded but never
    matched.

    Nothing here talks to a real exchange and nothing can place a real order:
    this build is paper only.

.PARAMETER Isolated
    Keep the paper ledger and caches in %TEMP%\algopal-demo instead of the real
    data directory. Stored history is still read from the real one.

.PARAMETER SkipBuild
    Do not run cargo; fail if the binary is not already built.

.PARAMETER NoTui
    Stop after the command tour and do not open the TUI.

.PARAMETER Live
    Open the TUI on the live WebSocket feed (`algopal live`) instead of the
    stored-history chart. Needs the network; the chart advances one closed
    1m bar per minute.

.PARAMETER Pause
    Wait for Enter before each section.

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\dev\try-it.ps1

.EXAMPLE
    powershell -ExecutionPolicy Bypass -File .\scripts\dev\try-it.ps1 -SkipBuild -Live
#>
[CmdletBinding()]
param(
    [switch]$Isolated,
    [switch]$SkipBuild,
    [switch]$NoTui,
    [switch]$Live,
    [switch]$Pause
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Push-Location $root

function Section([string]$title) {
    Write-Host ''
    Write-Host ("=" * 72) -ForegroundColor DarkGray
    Write-Host $title -ForegroundColor Cyan
    Write-Host ("=" * 72) -ForegroundColor DarkGray
    if ($Pause) { Read-Host 'press Enter' | Out-Null }
}

function Invoke-Algopal {
    param([string[]]$Arguments)
    Write-Host ("algopal " + ($Arguments -join ' ')) -ForegroundColor DarkYellow
    & $exe @Arguments
    if ($LASTEXITCODE -ne 0) {
        Write-Host ("  exit " + $LASTEXITCODE) -ForegroundColor Yellow
    }
}

try {
    . (Join-Path $root 'scripts\dev\cargo-env.ps1')
    $exe = Join-Path $env:CARGO_TARGET_DIR 'debug\algopal.exe'

    if ($SkipBuild) {
        if (-not (Test-Path -LiteralPath $exe)) {
            throw "No binary at $exe. Run without -SkipBuild."
        }
    }
    else {
        Section 'build (cold here means 30-60 minutes; later builds are minutes)'
        & cargo build -p ap-cli
        if ($LASTEXITCODE -ne 0) { throw "cargo build failed with exit $LASTEXITCODE" }
    }

    if ($Isolated) {
        $demo = Join-Path $env:TEMP 'algopal-demo'
        New-Item -ItemType Directory -Force -Path $demo | Out-Null
        $env:ALGOPAL_CONFIG_DIR = Join-Path $demo 'config'
        $env:ALGOPAL_DATA_DIR = Join-Path $demo 'data'
        $env:ALGOPAL_CACHE_DIR = Join-Path $demo 'cache'
        $env:ALGOPAL_LOG_DIR = Join-Path $demo 'logs'
        $env:ALGOPAL_HISTORY_DIR = Join-Path $env:LOCALAPPDATA 'algopal\history'
        Write-Host "isolated ledger dir: $demo" -ForegroundColor Yellow
        Write-Host 'history still read from your real store' -ForegroundColor Yellow
    }

    Section 'identity and paths'
    Invoke-Algopal @('--version')
    Invoke-Algopal @('doctor')
    Invoke-Algopal @('config', 'path')

    Section 'market data (local history, no network)'
    Invoke-Algopal @('candles', 'BTC/USD', '--tf', '1h', '--limit', '8')
    Invoke-Algopal @('candles', 'BTC/USD', '--tf', '1m', '--limit', '5')
    Invoke-Algopal @('sql')

    Section 'quant: strategies, a backtest, a scan'
    Invoke-Algopal @('strategy', 'list')
    Invoke-Algopal @('backtest', '--strategy', 'ema_crossover', '--symbol', 'BTC/USD', '--tf', '1h', '--from', '2025-01-01')
    Invoke-Algopal @('scan', 'BTC/USD', '--tf', '1h', '--limit', '6')

    Section 'the daemon owns the ledger while it runs'
    Write-Host 'stopping any daemon already running on this ledger (ignore a failure)' -ForegroundColor DarkGray
    $wasStop = $ErrorActionPreference
    $ErrorActionPreference = 'SilentlyContinue'
    & $exe daemon stop *> $null
    $ErrorActionPreference = $wasStop
    Write-Host 'starting `algopal daemon run` as a hidden background process' -ForegroundColor DarkYellow
    $daemon = Start-Process -FilePath $exe -ArgumentList @('daemon', 'run') -PassThru -WindowStyle Hidden
    Start-Sleep -Seconds 3
    Invoke-Algopal @('daemon', 'status')

    Section 'paper order loop: mark, preview, confirm, fill'
    Invoke-Algopal @('mark', 'set', 'BTC/USD', '95000')
    $previewJson = (& $exe --json order preview BTC/USD buy 0.01) -join "`n"
    if ($LASTEXITCODE -ne 0) { throw "order preview failed with exit $LASTEXITCODE" }
    $preview = $previewJson | ConvertFrom-Json
    Write-Host ("risk verdict: approved=" + $preview.data.approved) -ForegroundColor Green
    Write-Host ("intent: " + $preview.data.intentId)
    Invoke-Algopal @('order', 'confirm', $preview.data.intentId)

    $filled = $false
    for ($i = 0; $i -lt 12 -and -not $filled; $i++) {
        Start-Sleep -Milliseconds 500
        $tail = (& $exe --json audit tail -n 20) -join "`n"
        if ($tail -match 'ORDER_FILLED') { $filled = $true }
    }
    if ($filled) {
        Write-Host 'the daemon accepted and filled it' -ForegroundColor Green
    }
    else {
        Write-Host 'no fill within 6 s: the venue had no book for this symbol' -ForegroundColor Yellow
    }

    Section 'the ledger: risk, audit, verify'
    Invoke-Algopal @('risk', 'show')
    Invoke-Algopal @('audit', 'tail', '-n', '12')
    Invoke-Algopal @('audit', 'verify')

    Section 'the kill switch'
    Invoke-Algopal @('kill', 'halt', '--reason', 'demo')
    Invoke-Algopal @('kill', 'status')
    Write-Host 'the same order is now refused:' -ForegroundColor Yellow
    Invoke-Algopal @('order', 'preview', 'BTC/USD', 'buy', '0.01')
    Invoke-Algopal @('kill', 'off', '--reason', 'demo done')

    Section 'stop the daemon and verify the log one more time'
    Invoke-Algopal @('daemon', 'stop')
    if (-not $daemon.WaitForExit(15000)) { $daemon.Kill() }
    Write-Host 'daemon stopped' -ForegroundColor Green
    Invoke-Algopal @('audit', 'verify')

    Section 'stubs say so, and exit 69'
    Invoke-Algopal @('bots', 'list')

    if (-not $NoTui) {
        Section 'the TUI'
        Write-Host 'Controls (also on ? inside):' -ForegroundColor Yellow
        Write-Host '  workspaces      m markets  r research  e execution  i intelligence  g governance'
        Write-Host '  focus           h j k l  or  Tab / Shift-Tab        zoom  z     swap  s'
        Write-Host '  layout          p cycles presets      t cycles themes      f toggles the 2x2 MTF grid'
        Write-Host '  chart           c cycles chart style   o cycles overlays    , . move the crosshair'
        Write-Host '  timeframe       1 2 3 4 5 set 1m/5m/15m/1h/1d      Shift+Up / Shift+Down step the ladder'
        Write-Host '  command line    :     then try  :candles BTC/USD --tf 1h   or  :backtest ema_crossover'
        Write-Host '  help / quit     ? or F1            q  (Ctrl-C also quits)'
        Write-Host ''
        if ($Live) {
            Write-Host 'Starting the live TUI: Markets on BTC/USD 1m straight off the Hyperliquid WebSocket.' -ForegroundColor Yellow
            Write-Host 'The venue streams the forming candle; the parser closes it, so one new candle lands per minute.' -ForegroundColor Yellow
            Write-Host 'Simultaneous venues:  --venue kraken. 2x2 grid:  add --mtf. Paper only, no keys needed.' -ForegroundColor DarkGray
            if ($Pause) { Read-Host 'press Enter to start' | Out-Null }
            & $exe live
        }
        else {
            Write-Host 'Starting the TUI. It needs a real terminal, about 100x30 or larger.' -ForegroundColor Yellow
            Write-Host 'This one draws the stored history; run the script with -Live for the WebSocket feed.' -ForegroundColor DarkGray
            if ($Pause) { Read-Host 'press Enter to start' | Out-Null }
            & $exe --symbol BTC
        }
    }
}
finally {
    Pop-Location
}
