@echo off
rem ============================================================================
rem  Free physical memory before a run, then run watched.
rem
rem  Why this exists: the world-load burst asks for about 15 GB of working set in
rem  18 s (measured 2026-11-30, run-20261130-223906: +7.2 GB at ~400 MB/s from
rem  100 s to 118 s), while only ~8.7 GB was available by then. Of what is not
rem  free on this machine, the largest reclaimable piece is the standby cache -
rem  7.7 GB measured - which Windows counts as "available" but only gives back
rem  as the trimmer retires it. The burst arrives faster than that.
rem
rem  Two levers, and this script reports which one it got:
rem
rem    1  MemoryPurgeStandbyList (NtSetSystemInformation) - empties the standby
rem       list outright. Needs SeProfileSingleProcessPrivilege, i.e. an elevated
rem       shell. scripts\purge_standby.py raises it on its own token and says so
rem       when it cannot.
rem    2  TrimProcessWorkingSet - works unelevated for this process only, and is
rem       worth nothing here because this script is not the one holding memory.
rem
rem  So: run this from an elevated prompt to get the 7.7 GB. Unelevated it still
rem  runs the game, just with the cache in the way - and says which happened, so
rem  a comparison between two runs is never read as "the run differed" when only
rem  the memory floor did.
rem
rem  Usage:  run_fresh.bat [seconds]        (default 150)
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=150"
set "REPO=E:\victory-lowram"

echo ============================================================
echo   before
echo ============================================================
python "%REPO%\scripts\purge_standby.py"

echo.
echo ============================================================
echo   run: %SECONDS_ARG%s, watched from outside
echo ============================================================
set "STAMP=%DATE:~0,4%%DATE:~5,2%%DATE:~8,2%-%TIME:~0,2%%TIME:~3,2%%TIME:~6,2%"
set "STAMP=%STAMP: =0%"
set "WATCH=%REPO%\captures\fresh-%STAMP%.csv"

start "" /b cmd /c "python -u "%REPO%\scripts\watch_proc.py" --name victory --ms 1000 --max 260 --out "%WATCH%" > nul 2>&1"
ping -n 2 127.0.0.1 >nul

call "%REPO%\run_past_burst.bat" %SECONDS_ARG%

ping -n 5 127.0.0.1 >nul
echo.
echo ============================================================
echo   after
echo ============================================================
python "%REPO%\scripts\purge_standby.py" --report
echo outside view: %WATCH%
endlocal
