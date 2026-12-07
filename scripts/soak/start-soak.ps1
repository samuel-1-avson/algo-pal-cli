<#
.SYNOPSIS
  Copies a freshly built soak binary and starts run-soak.ps1 detached.

.DESCRIPTION
  Copies the soak example out of the cargo target directory, so later cargo
  builds never hit a locked executable, then starts run-soak.ps1 through WMI
  (Win32_Process.Create). A WMI-created process is parented to the WMI
  provider host rather than to this shell, so it outlives the terminal or
  agent session that launched it. It still ends at logoff, reboot, or
  shutdown.

  Prints the wrapper's process id. Check on the run with:
    Get-Content "$env:LOCALAPPDATA\algopal\soak\soak-*.err.log" -Tail 3
  Stop it early with:
    Stop-Process -Id <pid from soak-*.run.txt>

.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\soak\start-soak.ps1
#>
param(
    [string]$SourceExe = 'C:\Users\samue\.cargo-target\algopal\debug\examples\soak.exe',
    [string]$SoakDir = (Join-Path $env:LOCALAPPDATA 'algopal\soak'),
    [int]$Seconds = 86400,
    [int]$DisconnectEverySeconds = 1800
)

$ErrorActionPreference = 'Stop'

if (-not (Test-Path -LiteralPath $SourceExe)) {
    throw "Build the soak first: cargo build -p ap-data --example soak (missing $SourceExe)"
}
$binDir = Join-Path $SoakDir 'bin'
New-Item -ItemType Directory -Force -Path $binDir | Out-Null
$exe = Join-Path $binDir 'soak.exe'
Copy-Item -LiteralPath $SourceExe -Destination $exe -Force

$runner = Join-Path $PSScriptRoot 'run-soak.ps1'
$commandLine = 'powershell.exe -NoProfile -ExecutionPolicy Bypass -File "{0}" -Exe "{1}" -OutDir "{2}" -Seconds {3} -DisconnectEverySeconds {4}' -f `
    $runner, $exe, $SoakDir, $Seconds, $DisconnectEverySeconds

$startup = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ ShowWindow = [uint16]0 }
$result = Invoke-CimMethod -ClassName Win32_Process -MethodName Create -Arguments @{
    CommandLine = $commandLine
    CurrentDirectory = $SoakDir
    ProcessStartupInformation = $startup
}
if ($result.ReturnValue -ne 0) {
    throw "Win32_Process.Create failed with code $($result.ReturnValue)"
}
"wrapper_pid=$($result.ProcessId)"
