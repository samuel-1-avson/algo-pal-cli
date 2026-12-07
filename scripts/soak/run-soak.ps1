<#
.SYNOPSIS
  Runs the Algo Pal market-data soak and samples its memory once a minute.

.DESCRIPTION
  Starts the soak example binary (crates/ap-data/examples/soak.rs) with
  stdout and stderr redirected to timestamped logs, samples the process's
  private bytes, working set, handle count, and thread count to a CSV, and
  records the exit code when the process ends. The soak uses only public
  market data and no credentials.

  While it runs, the script asks Windows not to enter idle sleep
  (SetThreadExecutionState). The request ends with this process; it does
  not change any power setting and cannot stop a manual sleep, a lid close,
  a reboot, or an update restart.

  Output files in -OutDir, all prefixed soak-<UTC stamp>:
    .run.txt         pid, start/end time, parameters, exit code
    .out.log         stdout (the final JSON summary)
    .err.log         stderr (a counter line every 60 s)
    -mem.csv         utc, elapsed_s, private_bytes, working_set, handles, threads
    -summary.json    final summary (algopal.soak.v2)
    -summary.progress.json  checkpoint rewritten every 5 minutes

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\soak\run-soak.ps1
#>
param(
    [string]$Exe = (Join-Path $env:LOCALAPPDATA 'algopal\soak\bin\soak.exe'),
    [string]$OutDir = (Join-Path $env:LOCALAPPDATA 'algopal\soak'),
    [int]$Seconds = 86400,
    [int]$DisconnectEverySeconds = 1800,
    [int]$SampleSeconds = 60
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $Exe)) {
    throw "Soak binary not found: $Exe"
}
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$stamp = (Get-Date).ToUniversalTime().ToString('yyyyMMddTHHmmssZ')
$base = Join-Path $OutDir "soak-$stamp"
$runFile = "$base.run.txt"
$memFile = "$base-mem.csv"

Add-Type -Namespace AlgoPal -Name Power -MemberDefinition @'
[System.Runtime.InteropServices.DllImport("kernel32.dll")]
public static extern uint SetThreadExecutionState(uint esFlags);
'@
# ES_CONTINUOUS | ES_SYSTEM_REQUIRED: no idle sleep while this process lives.
[void][AlgoPal.Power]::SetThreadExecutionState([uint32]'0x80000001')

$env:ALGOPAL_SOAK_SECONDS = "$Seconds"
$env:ALGOPAL_SOAK_DISCONNECT_EVERY_SECONDS = "$DisconnectEverySeconds"
$env:ALGOPAL_SOAK_OUT = "$base-summary.json"

$proc = Start-Process -FilePath $Exe -NoNewWindow -PassThru `
    -RedirectStandardOutput "$base.out.log" -RedirectStandardError "$base.err.log"
# Cache the handle now; without it ExitCode can read as empty after exit.
$null = $proc.Handle

$started = Get-Date
@(
    "pid=$($proc.Id)"
    "wrapper_pid=$PID"
    "started=$($started.ToUniversalTime().ToString('o'))"
    "exe=$Exe"
    "seconds=$Seconds"
    "disconnect_every_seconds=$DisconnectEverySeconds"
    "sample_seconds=$SampleSeconds"
) | Set-Content -LiteralPath $runFile

'utc,elapsed_s,private_bytes,working_set,handles,threads' | Set-Content -LiteralPath $memFile
while (-not $proc.HasExited) {
    try {
        $p = Get-Process -Id $proc.Id -ErrorAction Stop
        $now = Get-Date
        $elapsed = [int]($now - $started).TotalSeconds
        $row = '{0},{1},{2},{3},{4},{5}' -f $now.ToUniversalTime().ToString('o'), $elapsed,
            $p.PrivateMemorySize64, $p.WorkingSet64, $p.HandleCount, $p.Threads.Count
        Add-Content -LiteralPath $memFile -Value $row
    } catch {
        # The process exited between the check and the sample.
    }
    Start-Sleep -Seconds $SampleSeconds
}

$proc.WaitForExit()
@(
    "exit=$($proc.ExitCode)"
    "ended=$((Get-Date).ToUniversalTime().ToString('o'))"
) | Add-Content -LiteralPath $runFile
