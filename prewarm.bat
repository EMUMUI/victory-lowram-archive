@echo off
rem ============================================================================
rem  Prewarm the shader and pipeline caches, away from a play session.
rem
rem  Why: with the title running, the CPU is already saturated by its own x86
rem  code, and every pipeline that still has to be translated competes with it.
rem  Doing that work first, with the title not running, leaves the play session
rem  with cached SPIR-V and cached PSOs to load instead of compile.
rem
rem  Two stages, because they cache different things:
rem
rem    1. victory --warm <hashes.txt>   translates the title's shaders into
rem       victory's own shader cache (DXIL). CPU only: no device, no title.
rem    2. victory.exe in the title      vkd3d turns that DXIL into SPIR-V and
rem       the driver into machine code; both land in victory's host pipeline
rem       library (host-pipelines.bin, ~300 MB after a full pass).
rem
rem  Stage 1 reads the shader hashes out of a previous run's log: every line
rem  that names one carries 16 hex digits (victory_gpu::pipeline: ...hash=...).
rem  With no log to read, stage 1 is skipped and stage 2 does everything.
rem
rem  Usage:  prewarm.bat [seconds]        (default 420)
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=420"

set "REPO=E:\victory-lowram"
set "EXE=%REPO%\target\diag\victory.exe"
set "CACHE=E:\victory-cache"
set "DATA=E:\victory-data"
set "GAME=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "LOGS=%REPO%\scripts\logs"
set "HASHES=%CACHE%\prewarm-hashes.txt"

if not exist "%EXE%" (
  echo [x] not built: %EXE%
  echo     run:  cd /d %REPO% ^&^& cargo build -p victory --profile diag
  exit /b 1
)

echo ============================================================
echo  stage 0  collect the shader hashes a previous run named
echo ============================================================
powershell -NoProfile -Command ^
  "$logs = Get-ChildItem '%LOGS%\guard-*.err' -ErrorAction SilentlyContinue | Sort-Object LastWriteTime; " ^
  "if (-not $logs) { 'no logs yet - stage 1 will be skipped'; exit 0 }; " ^
  "$set = [System.Collections.Generic.HashSet[string]]::new(); " ^
  "foreach ($l in $logs) { Select-String -Path $l.FullName -Pattern 'hash=([0-9a-f]{16})' -AllMatches | ForEach-Object { foreach ($m in $_.Matches) { [void]$set.Add($m.Groups[1].Value) } } }; " ^
  "$set | Set-Content '%HASHES%' -Encoding ASCII; " ^
  "'hashes collected: ' + $set.Count"

set "HASHCOUNT=0"
for /f %%c in ('powershell -NoProfile -Command "if (Test-Path '%HASHES%') { (Get-Content '%HASHES%' | Measure-Object -Line).Lines } else { 0 }"') do set "HASHCOUNT=%%c"

echo.
echo ============================================================
echo  stage 1  translate those shaders into the cache (CPU only)
echo ============================================================
if "%HASHCOUNT%"=="0" (
  echo   skipped: no hashes collected yet
) else (
  echo   hashes: %HASHCOUNT%
  echo   VICTORY_HOST_WAVE must match what a run's log says, or every
  echo   translation lands under a key no run asks for.
  set "VICTORY_HOST_WAVE=32"
  rem The translation config must match a run's exactly, or every
  rem container lands under a key no run asks for (measured once: 2,958 of
  rem 2,960 translated again, none found). `VICTORY_WAVE_LOCAL=any`
  rem changes the DXIL too - a compute that only lowers when it is set
  rem takes a different path - so the warm-up carries it as well.
  set "VICTORY_WAVE_LOCAL=any"
  set "VICTORY_VIEW_LIMIT=1000000"
  set "VICTORY_CACHE_DIR=%CACHE%"
  set "VICTORY_DATA_DIR=%DATA%"
  "%EXE%" --warm "%HASHES%"
  echo   stage 1 exit: %ERRORLEVEL%
)

echo.
echo ============================================================
echo  stage 2  one pass with the title, to fill the PSO library
echo   (this is the part that needs the device: DXIL to SPIR-V to
echo    machine code; the result is host-pipelines.bin)
echo ============================================================
if exist "%CACHE%\pipelines\host-pipelines.bin" (
  for %%f in ("%CACHE%\pipelines\host-pipelines.bin") do echo   library before: %%~zf bytes
)

set "VICTORY_GAME_DIR=%GAME%"
set "VICTORY_CACHE_DIR=%CACHE%"
set "VICTORY_DATA_DIR=%DATA%"
set "VKD3D_SHADER_CACHE_PATH=0"
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=512"
rem 50, not 95: this pass is not looked at, and the point is to build every
rem pipeline - which needs a run long enough to reach them, while the memory
rem the textures take is what the watchdog stops on at 19 GB. Fewer textures
rem in the card means the run lasts, and the library is written when it ends.
set "VICTORY_TEXTURE_ROOM_PERCENT=50"
set "VICTORY_PIPELINE_WORKERS=8"
set "VICTORY_LOG=info"

rem The grace window is shorter than the run: a grace as long as the run
rem puts the physical floor out of action for the whole session, and one such
rem run took this PC to a black screen at 22.84 GB (notes section 9).
rem Workers 4, not 12: twelve starve the title own loading and render
rem threads and the run never leaves the menus.
powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" -Seconds %SECONDS_ARG% -Keys -KeyCount 2 -KeyAt 90,170 -GraceSeconds 180 -GraceFloorGB 4 -MinFreePhysGB 4.5 -MinFreeCommitGB 13 -MaxPrivateGB 19 -Console series-x -Exe "%EXE%"

if exist "%CACHE%\pipelines\host-pipelines.bin" (
  for %%f in ("%CACHE%\pipelines\host-pipelines.bin") do echo   library after:  %%~zf bytes
)
echo.
echo done. the next play session starts from these caches.
endlocal