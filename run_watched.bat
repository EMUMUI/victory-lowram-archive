@echo off
rem ============================================================================
rem  One run, watched from outside: the guard kills the title, the watcher has
rem  a line a second from before the title appears to after it is gone.
rem
rem  Why outside: `scripts\watch_proc.py` opens the process and asks the system
rem  for its working set, private bytes, page faults and the machine's
rem  available physical / committed memory. That covers what victory's own
rem  memory line cannot - the memory the DRIVER holds for the process, and the
rem  seconds when the frame loop is stuck and nothing of victory's speaks.
rem
rem  The two records are kept apart on purpose:
rem    captures\watch-<stamp>.csv    the outside view, once a second
rem    scripts\logs\run-<stamp>\     victory's own view, as always
rem  Both are stamped with the same clock, so they can be lined up afterwards.
rem
rem  Usage: run_watched.bat [seconds]      (default 150)
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=150"

set "REPO=E:\victory-lowram"
for /f "tokens=1-4 delims=/-. " %%a in ('echo %DATE%') do set "D=%%a%%b%%c"
set "STAMP=%DATE:~0,4%%DATE:~5,2%%DATE:~8,2%-%TIME:~0,2%%TIME:~3,2%%TIME:~6,2%"
set "STAMP=%STAMP: =0%"
set "WATCH=%REPO%\captures\watch-%STAMP%.csv"

echo ============================================================
echo   run: %SECONDS_ARG%s   outside view: %WATCH%
echo ============================================================

rem  The watcher first, so it is already sampling when the title appears.
start /b cmd /c "python "%REPO%\scripts\watch_proc.py" --name game_scarlett_master --ms 1000 --out "%WATCH%" > "%WATCH%.log" 2>&1"

rem  A moment for it to start before the title does, so t=0 is the title's.
ping -n 2 127.0.0.1 >nul

call "%REPO%\run_past_burst.bat" %SECONDS_ARG%

rem  Let the watcher see the process go, then it exits on its own.
ping -n 5 127.0.0.1 >nul
taskkill /FI "WINDOWTITLE eq watch*" /T /F >nul 2>&1

echo.
echo outside view written to: %WATCH%
endlocal
