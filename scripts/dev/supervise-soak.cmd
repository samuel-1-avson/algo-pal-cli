@echo off
rem Algo Pal soak supervisor, run by Task Scheduler directly through cmd.exe /c.
rem Checks the daemon, restarts it with a live paper feed when it is gone, and
rem exits with the real failure code for Task Scheduler.
rem
rem Optional arguments (used by scratch rehearsals; the scheduled task passes
rem none): %1 ledger, %2 exe, %3 log.
setlocal EnableExtensions DisableDelayedExpansion

set "EXE=C:\Users\samue\.algopal\bin\algopal-run5.exe"
set "LEDGER=C:\Users\samue\.algopal\soak-run5-20261215\ledger.sqlite"
set "LOG=%~dp0supervise-run5.log"
if not "%~1"=="" set "LEDGER=%~1"
if not "%~2"=="" set "EXE=%~2"
if not "%~3"=="" set "LOG=%~3"

rem Keep daemon logs and fetched history inside the soak directory.
for %%F in ("%LEDGER%") do set "SOAK=%%~dpF"
set "ALGOPAL_LOG_DIR=%SOAK%logs"
set "ALGOPAL_HISTORY_DIR=%SOAK%history"

>>"%LOG%" echo [%DATE% %TIME%] supervisor start ledger="%LEDGER%" exe="%EXE%"
"%EXE%" daemon check --store "%LEDGER%" >>"%LOG%" 2>&1
set "CHECK=%ERRORLEVEL%"
if "%CHECK%"=="0" (
  >>"%LOG%" echo [%DATE% %TIME%] daemon healthy, check=0
  exit /b 0
)

>>"%LOG%" echo [%DATE% %TIME%] daemon check=%CHECK%; calling daemon start --live
"%EXE%" daemon start --live --venue hyperliquid --symbols BTC/USD,ETH/USD,SOL/USD --store "%LEDGER%" >>"%LOG%" 2>&1
set "START=%ERRORLEVEL%"
if "%START%"=="0" (
  >>"%LOG%" echo [%DATE% %TIME%] daemon restarted, start=0
  exit /b 0
)

rem start can refuse because a daemon is alive but briefly unreachable (for
rem example while it repairs a missing token), because another instance won a
rem race, or because the exe is unusable. Confirm with check before failing.
set "TRY=1"
:RECHECK
if %TRY% GTR 5 goto GIVE_UP
ping -n 2 127.0.0.1 >nul
"%EXE%" daemon check --store "%LEDGER%" >>"%LOG%" 2>&1
set "RECHECK_CODE=%ERRORLEVEL%"
if "%RECHECK_CODE%"=="0" (
  >>"%LOG%" echo [%DATE% %TIME%] daemon became healthy after start=%START% (recheck %TRY%)
  exit /b 0
)
set /a TRY+=1
goto RECHECK

:GIVE_UP
>>"%LOG%" echo [%DATE% %TIME%] daemon still unhealthy: check=%CHECK% start=%START% recheck=%RECHECK_CODE%
exit /b %RECHECK_CODE%
