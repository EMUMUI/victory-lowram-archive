@echo off
rem ============================================================================
rem  Launcher: warm what a play session would otherwise build while it plays,
rem  then decide whether the game is worth starting.
rem
rem  Why: the title's first minutes are spent making host pipelines. Measured
rem  on 2026-11-28, a world frame of 762 ms had `dropped 1370 ... (1741 being
rem  made)` - 1,741 pipelines still being compiled while it waited. They are
rem  the same pipelines every run, and `host-pipelines.bin` keeps them.
rem
rem  stage 1  the intro's shaders on the CPU (`victory --warm`). It needs
rem           VICTORY_HOST_WAVE=32 and VICTORY_VIEW_LIMIT=1000000 or every
rem           container lands under a key no run asks for (once measured:
rem           2,958 of 2,960 translated again, none found).
rem  stage 2  passes with the title at low texture room, to fill the pipeline
rem           library - the only part that needs the card. What stops a pass
rem           is the memory the textures take, so fewer of them means it runs
rem           long enough to build, and the library is written when it ends.
rem  stage 3  whether the library grew: if a pass does not grow it, there is
rem           nothing left to build in this configuration.
rem  stage 4  start the game, or not, as asked.
rem
rem  Usage:  launch.bat [--play] [--passes N] [--seconds S]
rem            --play      start the game after warming (default: ask)
rem            --passes N  warming passes (default 2)
rem            --seconds S each pass (default 150)
rem ============================================================================
setlocal EnableExtensions EnableDelayedExpansion
set "REPO=E:\victory-lowram"
set "EXE=%REPO%\target\diag\victory.exe"
set "GAME=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "CACHE=E:\victory-cache"
set "DATA=E:\victory-data"
set "LIB=%CACHE%\pipelines\host-pipelines.bin"

set "PLAY="
set "PASSES=2"
set "SECONDS_ARG=150"
set "EARLY=%CACHE%\prewarm-hashes.txt"

:args
if "%~1"=="" goto args_done
if /i "%~1"=="--play" set "PLAY=1"
if /i "%~1"=="--passes" set "PASSES=%~2"
if /i "%~1"=="--passes" shift
if /i "%~1"=="--seconds" set "SECONDS_ARG=%~2"
if /i "%~1"=="--seconds" shift
shift
goto args

:args_done
if not exist "%EXE%" (
  echo [x] not built: %EXE%
  echo     cd /d %REPO% ^&^& cargo build --profile diag -p victory --features diagnostics
  exit /b 1
)

echo ============================================================
echo  stage 1  the intro's shaders, on the CPU
echo ============================================================
set "VICTORY_CACHE_DIR=%CACHE%"
set "VICTORY_DATA_DIR=%DATA%"
set "VICTORY_GAME_DIR=%GAME%"
set "VICTORY_HOST_WAVE=32"
set "VICTORY_VIEW_LIMIT=1000000"
rem OFF on purpose. `VICTORY_WAVE_LOCAL=any` lets a compute program whose
rem lane mask is exchanged where not every lane runs lower anyway - which is
rem what a title's ray-tracing structure builder needed (it then ran, all 53
rem programs). But the ray-tracing shaders downstream of it are broken
rem upstream (community members patch them themselves), and with the builder
rem running the title crashed: 0xc0000005 reading 0xffffffffffffffff, twice.
rem A/B, same configuration otherwise: builder on -> 2 crashes in 3 runs;
rem builder off (VICTORY_BVH_BUILDER=0) -> 0 crashes and draws went 11 -> 1,930.
rem Turn it back on only when the ray-tracing shaders are fixed.
set "VICTORY_BVH_BUILDER=0"
if exist "%EARLY%" (
  "%EXE%" --warm "%EARLY%"
  echo   stage 1 exit: %ERRORLEVEL%
) else (
  echo   no hash list at %EARLY% - a run writes one; skipping
)

echo.
echo ============================================================
echo  stage 2  %PASSES% pass(es) with the title to fill the library
echo ============================================================
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=512"
set "VICTORY_TEXTURE_ROOM_PERCENT=50"
set "VICTORY_BVH_BUILDER=1"
set "VICTORY_GPU_UPLOAD=0"
set "VICTORY_PIPELINE_WORKERS=8"
set "VICTORY_LOG=info"
set "VICTORY_LATE_WAIT=1"
set "VKD3D_SHADER_CACHE_PATH=0"
set "VKD3D_WAVE_RELAX=1"
set "VICTORY_LIBRARY_SKIP_COMPUTE=1"

for /l %%p in (1,1,%PASSES%) do call :one_pass %%p

echo.
echo ============================================================
echo  stage 3  did the library grow?
echo ============================================================
set "FINAL=0"
if exist "%LIB%" for %%f in ("%LIB%") do set "FINAL=%%~zf"
echo   library now: !FINAL! bytes
echo   (a pass that does not grow it found nothing new to build)

echo.
echo ============================================================
echo  stage 4  start the game?
echo ============================================================
if not defined PLAY (
  set "ANSWER="
  set /p "ANSWER=  start it now? [y/N] "
)
if not defined PLAY if /i not "!ANSWER!"=="y" (
  echo   stopped. caches kept; run this again when wanted.
  endlocal
  exit /b 0
)

echo.
echo  starting the game with the caches filled...
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=1536"
set "VICTORY_TEXTURE_ROOM_PERCENT=95"
rem OFF on purpose. `VICTORY_WAVE_LOCAL=any` lets a compute program whose
rem lane mask is exchanged where not every lane runs lower anyway - which is
rem what a title's ray-tracing structure builder needed (it then ran, all 53
rem programs). But the ray-tracing shaders downstream of it are broken
rem upstream (community members patch them themselves), and with the builder
rem running the title crashed: 0xc0000005 reading 0xffffffffffffffff, twice.
rem A/B, same configuration otherwise: builder on -> 2 crashes in 3 runs;
rem builder off (VICTORY_BVH_BUILDER=0) -> 0 crashes and draws went 11 -> 1,930.
rem Turn it back on only when the ray-tracing shaders are fixed.
set "VICTORY_BVH_BUILDER=0"
powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" -Seconds 600 -Keys -KeyCount 2 -KeyAt 100,200 -GraceSeconds 200 -GraceFloorGB 4 -MinFreePhysGB 4.5 -MinFreeCommitGB 13 -MaxPrivateGB 19 -Console series-x -Exe "%EXE%"

echo.
echo done.
endlocal
exit /b 0

:one_pass
set "BEFORE=0"
if exist "%LIB%" for %%f in ("%LIB%") do set "BEFORE=%%~zf"
echo.
echo   --- pass %1 of %PASSES% (library !BEFORE! bytes) ---
powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" -Seconds %SECONDS_ARG% -Keys -KeyCount 2 -KeyAt 90,170 -GraceSeconds 150 -GraceFloorGB 4 -MinFreePhysGB 4.5 -MinFreeCommitGB 13 -MaxPrivateGB 19 -Console series-x -Exe "%EXE%"
set "AFTER=0"
if exist "%LIB%" for %%f in ("%LIB%") do set "AFTER=%%~zf"
echo   library !BEFORE! -^> !AFTER! bytes
goto :eof