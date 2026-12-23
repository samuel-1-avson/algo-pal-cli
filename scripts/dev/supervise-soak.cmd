@echo off
rem Algo Pal supervisor of one paper run. Task Scheduler runs it directly through
rem cmd.exe /d /c, so that the exit status below reaches the history of the task.
rem
rem   supervise-soak.cmd RUN_FOLDER PROGRAM SHA256 LOG_FILE [no-feed]
rem
rem It has no defaults (D-183). RUN_FOLDER holds ledger.sqlite and supervised.txt.
rem The second file says that this run may be started again: delete it when the run
rem is over, and never put one into an archived run. SHA256 is that of PROGRAM.
rem LOG_FILE ends in .log. With no-feed the daemon gets no prices, for a rehearsal.
rem
rem It starts a daemon only when there is none and nobody stopped it, and at most
rem 5 times a day. It never stops a daemon and never releases a kill switch.
rem
rem Exit status: 0 the daemon runs, was started, or was stopped on purpose;
rem 3 it is gone or does not answer, and could not be started; 64 refused, nothing
rem was done; anything else is the status of a check that failed.
setlocal EnableExtensions DisableDelayedExpansion
set "SYS=%SystemRoot%\System32"
set "OPEN="

if "%~1"=="" goto USAGE
if "%~2"=="" goto USAGE
if "%~3"=="" goto USAGE
if "%~4"=="" goto USAGE
if not "%~6"=="" goto USAGE
set "FEED=--live --venue hyperliquid --symbols BTC/USD,ETH/USD,SOL/USD"
if "%~5"=="" goto GIVEN
if /i not "%~5"=="no-feed" goto USAGE
set "FEED="
:GIVEN

rem Runs 4 and 5 with their programs and logs are evidence. They are refused by
rem name, as they were typed, before anything on the disk is looked at, and again
rem as full paths. findstr says 1 when it finds none of the names.
set "WHY=this belongs to an archived run, which must never be started again"
set "NAMES=/c:soak-e07c /c:soak-run5-20261215 /c:algopal-20261214 /c:algopal-run5 /c:check-run4 /c:supervise-run5"
echo "%~1" "%~2" "%~4"| "%SYS%\findstr.exe" /i %NAMES% >nul
if not "%ERRORLEVEL%"=="1" goto REFUSE
set "RUN=%~f1"
if "%RUN:~-1%"=="\" set "RUN=%RUN:~0,-1%"
set "EXE=%~f2"
set "LOG=%~f4"
echo "%RUN%" "%EXE%" "%LOG%"| "%SYS%\findstr.exe" /i %NAMES% >nul
if not "%ERRORLEVEL%"=="1" goto REFUSE

set "WHY=the run folder has no supervised.txt, so nobody prepared this run for supervision; never add one to an archived run"
if not exist "%RUN%\supervised.txt" goto REFUSE
set "LEDGER=%RUN%\ledger.sqlite"
set "WHY=the run folder has no ledger.sqlite"
if not exist "%LEDGER%" goto REFUSE
set "WHY=the name of the log file has to end in .log"
if /i not "%~x4"==".log" goto REFUSE
set "WHY=the log file cannot be written"
(>>"%LOG%" echo [%DATE% %TIME%] supervisor start run="%RUN%" program="%EXE%") 2>nul || goto REFUSE
set "OPEN=1"

set "WHY=there is no such program"
if not exist "%EXE%" goto REFUSE
set "FOUND="
for /f "skip=1 delims=" %%H in ('%SYS%\certutil.exe -hashfile "%EXE%" SHA256') do if not defined FOUND set "FOUND=%%H"
set "WHY=the program does not have the given SHA-256"
if /i not "%FOUND%"=="%~3" goto REFUSE

rem The keys of the daemon lie in the profile of the user. Without one they would
rem go to a temporary folder, and nobody could stop the daemon.
set "WHY=neither LOCALAPPDATA nor USERPROFILE is set, so nobody could reach the daemon; the task has to run with the profile of its user"
if not defined LOCALAPPDATA if not defined USERPROFILE goto REFUSE

rem A folder of its own for the answers of the program. Two supervisors that start
rem in the same second get the same random numbers, but only one makes the folder.
set "WHY=the run folder cannot be written"
set "TRIES=0"
:MAKE
set /a TRIES+=1
set "OWN=%RUN%\supervisor-%RANDOM%.tmp"
mkdir "%OWN%" 2>nul && goto MADE
if %TRIES% LSS 20 goto MAKE
goto REFUSE
:MADE
set "ANSWER=%OWN%\answer.txt"

rem Keep the logs of the daemon and the history it fetches inside the run.
set "ALGOPAL_LOG_DIR=%RUN%\logs"
set "ALGOPAL_HISTORY_DIR=%RUN%\history"
set "STARTS=%RUN%\supervisor-starts.txt"
set "START="
set "LOOKS=0"

rem Its answer tells the cases apart; an answer that is not known starts nothing.
:LOOK
set /a LOOKS+=1
"%EXE%" daemon check --store "%LEDGER%" >"%ANSWER%" 2>&1
set "CHECK=%ERRORLEVEL%"
type "%ANSWER%" >>"%LOG%"
if "%CHECK%"=="0" goto WELL
if not "%CHECK%"=="3" goto FAILED
"%SYS%\findstr.exe" /c:"no daemon runs on this ledger" "%ANSWER%" >nul && goto GONE
"%SYS%\findstr.exe" /c:"does not answer" "%ANSWER%" >nul && goto SILENT
goto FAILED

:WELL
set "EXIT=0"
"%SYS%\findstr.exe" /b /c:"a daemon runs on " "%ANSWER%" >nul && goto RUNS
"%SYS%\findstr.exe" /c:"the last daemon was stopped at " "%ANSWER%" >nul && goto STOPPED
set "CHECK=1"
goto FAILED

:RUNS
>>"%LOG%" echo [%DATE% %TIME%] the daemon runs
goto END

:STOPPED
>>"%LOG%" echo [%DATE% %TIME%] the daemon was stopped on purpose; it is not started
goto END

:FAILED
set "EXIT=%CHECK%"
>>"%LOG%" echo [%DATE% %TIME%] the check failed, check=%CHECK%; nothing is known about the daemon and nothing is started
goto END

rem For a moment a daemon can be there and not answer, for example while it writes
rem a lost key file again.
:SILENT
set "STATE=is there and does not answer; somebody has to look at it"
goto AGAIN

:GONE
set "STATE=is gone"
if defined START goto AGAIN
set "EXIT=3"
set "DAY=%DATE%"
set "COUNT=0"
if not exist "%STARTS%" goto COUNTED
set "COUNT=5"
for /f %%N in ('%SYS%\find.exe /c "%DAY%" ^< "%STARTS%"') do set "COUNT=%%N"
:COUNTED
if %COUNT% LSS 5 goto START
>>"%LOG%" echo [%DATE% %TIME%] the daemon is gone and was already started 5 times today; somebody has to look at it
goto END

rem A start is counted before it is made: one that cannot be counted has no limit.
:START
set /a COUNT+=1
(>>"%STARTS%" echo %DAY% %TIME%) 2>nul || goto UNCOUNTED
>>"%LOG%" echo [%DATE% %TIME%] the daemon is gone; start %COUNT% of 5 today
"%EXE%" daemon start %FEED% --store "%LEDGER%" >"%ANSWER%" 2>&1
set "START=%ERRORLEVEL%"
type "%ANSWER%" >>"%LOG%"
set "EXIT=0"
if "%START%"=="0" goto RUNS
rem It can refuse because another one was faster, or need longer for a long ledger.
set "LOOKS=0"
goto AGAIN

:UNCOUNTED
>>"%LOG%" echo [%DATE% %TIME%] the daemon is gone and is not started: supervisor-starts.txt cannot be written
goto END

:AGAIN
set "EXIT=3"
if %LOOKS% GEQ 5 goto GIVE_UP
"%SYS%\ping.exe" -n 2 127.0.0.1 >nul
goto LOOK

:GIVE_UP
>>"%LOG%" echo [%DATE% %TIME%] the daemon %STATE%, check=%CHECK% start=%START%
goto END

:END
rmdir /s /q "%OWN%" 2>nul
exit /b %EXIT%

:USAGE
>&2 echo usage: supervise-soak.cmd RUN_FOLDER PROGRAM SHA256 LOG_FILE [no-feed]
exit /b 64

:REFUSE
>&2 echo refused: %WHY%
if defined OPEN >>"%LOG%" echo [%DATE% %TIME%] refused: %WHY%
exit /b 64
