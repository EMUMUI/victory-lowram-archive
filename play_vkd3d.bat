@echo off
rem ============================================================================
rem  The vkd3d-proton route: our own d3d12.dll + our own dxgi.dll.
rem
rem  Separate from play_correct.bat on purpose. That one runs against Microsoft's
rem  D3D12, where VICTORY_CARD_ROOM_FOR_TARGETS_MB=512 is right: it is what fixed
rem  the black textures there (3072 -> 512 with room percent 90 -> 95). Under
rem  vkd3d the same 512 is wrong, and measured so:
rem
rem    CARD_ROOM=512   vram peak   ~700 MB   private peak 21.6 GB
rem    CARD_ROOM=3072  vram peak 5706 MB    private peak 20.3 GB
rem
rem  The card sat at 9% of its memory while 19.5 GB piled up in the host: the
rem  texture queue was refused for want of target room and everything fell back
rem  to system memory. With 3072 it fills the card to 71%.
rem
rem  Needs target\diag to hold d3d12.dll, d3d12core.dll and dxgi.dll (this
rem  project's). Deleting those three from that folder returns the folder to
rem  Microsoft's D3D12 with no other change.
rem
rem  Usage:  play_vkd3d.bat [seconds]      (default 420)
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=420"

set "REPO=E:\victory-lowram"
set "EXE=%REPO%\target\diag\victory.exe"
set "DIAG=%REPO%\target\diag"

if not exist "%EXE%" (
  echo [x] not built: %EXE%
  echo     cargo build -p victory --profile diag
  exit /b 1
)
if not exist "%DIAG%\d3d12.dll" (
  echo [x] no d3d12.dll beside the exe - this would run on Microsoft's D3D12 instead
  echo     copy it from E:\vkd3d-proton\build-win64\libs\d3d12\d3d12.dll
  exit /b 1
)

rem ---- the title and its caches ----
set "VICTORY_GAME_DIR=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "VICTORY_CACHE_DIR=E:\victory-cache"
set "VICTORY_DATA_DIR=E:\victory-data"

rem ---- vkd3d: let the application keep its own pipeline library ----
rem  With a global shader cache vkd3d forces GLOBAL_PIPELINE_CACHE, which makes
rem  ID3D12PipelineLibrary store no blobs, so this project's ~350 MB library of
rem  built pipelines was never reused and every launch compiled everything.
rem  "0" turns the global cache off and relies on the application cache instead.
set "VKD3D_SHADER_CACHE_PATH=0"
rem A shader that declares a 64-lane wave the card cannot promise (three of the
rem title's compute programs do) is run at the card's 32 lanes instead of being
rem refused: measured, host refusals went from 3 to 0. Cross-lane results may
rem differ from the console's; it is a patch of ours in vkd3d (device.c).
set "VKD3D_WAVE_RELAX=1"
rem Submissions are pipelined instead of prepared, sent, waited for and copied
rem back one at a time: measured, draws went from 3,222 to 3,862 a frame and fps
rem from 30 to 35.9. Nothing about the picture or the memory changes, only the
rem order the one submitting thread works in.
set "VICTORY_LATE_WAIT=1"
rem One of the title's compute programs (f133e35efed2a48a, its ray-tracing
rem structure builder) exchanged a lane mask where not every lane runs, which
rem the converter refused; the builder's stages run all or none, so it stayed
rem off and cost 335-1,481 draws a frame. With this the last-resort lowering
rem (each host wave its own) is tried for it too: measured, it translates, and
rem "the ray-tracing structure builder runs: all of its programs have host
rem pipelines pipelines=53". Its cross-lane answers are each half's, not the
rem console's - shadows and reflections may be slightly wrong, which is why it
rem is a switch and not the default.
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
rem Compute pipelines are made, not loaded from the library. Measured
rem 2026-11-28: loading one of them took 11-15 s, making it 2.7 ms, and 86
rem such loads were 497 of the 499 seconds a start spent loading pipelines.
rem With this the same start took 2.7 seconds in total (63 loads, none over
rem 0.5 s). 184x on the pipeline-loading part of a start.
set "VICTORY_LIBRARY_SKIP_COMPUTE=1"

rem ---- the renderer ----
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
rem  The card's own room for render targets. 3072 is the built-in default and the
rem  measured need is 2,255-3,100 MB in the world; 512 starves the texture queue.
rem 1536, measured on series-x WITH the picture checked every time (captures):
rem 3072 gives 2,558 draws a frame, 2048 gives about the same, 1536 gives 3,222
rem and a locked 30 fps, with 79 world-sized and 16 menu-sized frames saved. The
rem extra memory the targets do not take is what the texture queue was waiting
rem for ("the card has no room for more; they wait").
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=1536"
set "VICTORY_TEXTURE_ROOM_PERCENT=95"
rem  The console's ray-tracing structure builder is off unless asked for, and the
rem  world needs it: with it off the drop list read
rem    1,974/帧 being made + 1,757/帧 "a stage of the ray-tracing structure
rem    builder, which is off"
rem  and with VICTORY_BVH_BUILDER=1 the second line is gone and the first falls to
rem  3.4/帧. Those 3,700 dropped draws a frame are most of the world.
set "VICTORY_BVH_BUILDER=1"
rem ---- PLACED TEXTURES (2026-11-30, measured; notes/PLAN-PLACE-ACCOUNTING.md) ----
rem  A title texture is read where the title wrote it instead of being copied
rem  into a host texture of ours. Measured on this machine, same config and
rem  same moment, the only difference being the cap:
rem
rem      host textures  3,852 -> 2,688 MB   (-1,164 MB, -30%)
rem      private       13,560 -> 12,850 MB  (-710 MB)
rem      frames_in_5s    148-151 in both    (placement costs no frames)
rem
rem  The cap is 640 MB because that is where the boundary was measured:
rem      255 MB placed, ok        511 MB placed, ok
rem      639 MB placed, ok        765 MB placed, THE TITLE CRASHES (Breakpad)
rem  640 leaves a little headroom under the last good point.
rem
rem  All four switches below are preconditions, not tuning. Without any one of
rem  them `placed` stays 0 and a run tests nothing - four runs on 11-30 were
rem  read as "placement is broken" when in fact nothing had ever been placed:
rem      VICTORY_INPLACE=2             place_for_at_least returns at its first
rem                                    line unless level() >= 1
rem      VICTORY_INPLACE_SECTION=1     else in_section is None, so every ask
rem                                    falls through to WHY_HOLES/WHY_SCATTERED
rem      VICTORY_SECTION_CHUNK_MB=256  the page pool is SEC_RESERVE and a
rem                                    reserved section cannot be a heap
rem      VKD3D_TEXTURE_IN_PLACE=1      else vkd3d fills the heap flags with
rem                                    ALLOW_ONLY_BUFFERS and refuses textures
set "VICTORY_INPLACE=2"
set "VICTORY_INPLACE_SECTION=1"
set "VICTORY_SECTION_CHUNK_MB=256"
set "VKD3D_TEXTURE_IN_PLACE=1"
rem  NOT SET (2026-11-30 21:02): measured a net LOSS. Placing 640 MB of
rem  textures saved 1,330 MB of host textures but the opened heap locks WHOLE
rem  ranges into the PC's memory - "also those the title never touched"
rem  (inplace.rs, most()) - so "the title's own" share rose 2,100 MB and private
rem  ended 617 MB HIGHER. Locked pages cost more than the copies they replace.
rem  The switches below stay so the road can be re-opened once place_for_at_least
rem  can lock only the pages it uses; without VICTORY_TEXTURE_PLACE nothing is
rem  placed and they cost nothing.
rem  ENABLED again (2026-12-01 02:10): the "net loss" that turned this off was a
rem  confounded measurement. A clean A/B, one variable, same run length and keys,
rem  compared at the SAME moment - not by peak:
rem      t=60    placed  ws 7,011  priv 11,956  avail 9,618
rem              off     ws 7,879  priv 13,018  avail 7,970
rem      survival: placed reached 86 s, off was killed at 67 s.
rem  The 3.3x page-lock ratio that the earlier judgement rested on came from a
rem  whole game run with no baseline of its own, and an isolated probe then
rem  measured the lock at 0.00 bytes per byte (crates/victory-gpu/src/address_probe.rs:
rem  16/64/256 MB, working set +0 both opening the heap and placing).
rem  640 MB is the cap because 1024 measured WORSE at every moment (t=70: ws 8,406
rem  against 7,239) even though it placed more - more placed did not mean less held.
set "VICTORY_TEXTURE_PLACE=1"
rem  2048, not 640 (2026-12-01 04:09): 640 was the ceiling while the page pool
rem  had to be SEC_COMMIT to open a heap at all, and SEC_COMMIT stopped the title
rem  loading (`draws` 940 -> 3). Reading vkd3d's source (device.c:7664) showed it
rem  only needs the FIRST PAGE of a section mapping to be MEM_COMMIT, so
rem  `inplace::commit_section_first_page` commits just that page and the pool
rem  stays SEC_RESERVE. Refusals fell 11,910 -> 11 and placed went 160 -> 396
rem  textures (mapped 73 -> 148 MB) with no crash.
set "VICTORY_TEXTURE_PLACE_MB=2048"
rem  What the doors counted, once per memory line: with `placed=0` in this line
rem  a run has tested nothing, whatever its other numbers say.
set "VICTORY_TEXTURE_PLACE_DOORS=1"
rem  And the census of what the title's own memory would allow, before any copy.
set "VICTORY_TEXTURE_IN_PLACE=1"

rem  GPU upload heaps: vkd3d reports support, and with them on the title died
rem  writing to address 0 (victory-image+0x23cf683, the 4 MiB window hash) —
rem  a crash the same build does not have under Microsoft's D3D12. With them off
rem  the crash is gone (0 in the run after, 1 before). They are the one place
rem  here that takes a device capability at its word, so they go first.
rem
rem  CORRECTED 2026-11-30: that crash did NOT reproduce. Two A/B runs with the
rem  heaps on (run-20261130-173633 and -175839) reached the world with no fault
rem  at all, and the 4 MiB window hash class was traced on 11-29 to
rem  `UpdateTileMappings` removing the device on an inplace heap. The reason
rem  they stay off HERE is different and still stands: this file's guard is
rem  MaxPrivateGB 15, which ends the run before the trade could pay, and with
rem  every window on the card the peak is ~1.5 GB HIGHER (20.57 vs 19.05) and
rem  lowest free physical fell to 3.00 GB without the 1024 KiB bound.
rem  run_past_burst.bat carries them on, with that bound.
set "VICTORY_GPU_UPLOAD=0"
rem  Six logical cores, twelve threads — but four workers, not twelve.
rem  Measured, same build and configuration, three runs each:
rem    workers=12 : draws stuck at 10 (the title never leaves the menu)
rem    workers=4  : 4,850 / 5,496 / 4,556 draws, 350-535 ms in the world
rem  Twelve workers take every thread from the title's own loading and render
rem  threads, and the pipeline work they do is not what the frame is waiting
rem  for. Four leaves the title enough CPU to finish loading and start drawing.
rem  WORKERS=2 (2026-12-01, measured): the CPU question, answered.
rem  With 8 (what this file said) the process held 850-950% of a core per second,
rem  peaking at 1,055%, while the GPU idled 22.6 of every 32 ms. With 2:
rem      CPU 130-320%   frames_in_5s 148-150 (unchanged)   making 87-260
rem  The default when unset is `available_parallelism()` - 12 on this machine,
rem  clamped to 16 - so the number was never "one worker"; it was eight by
rem  configuration and twelve by default.
rem  Two workers build the queue slower, and the queue has a ceiling of its own
rem  (VICTORY_PIPELINE_EARLY_MAX=256), so a slow build cannot pile up either.
set "VICTORY_PIPELINE_WORKERS=2"
set "VICTORY_LOG=info"

powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" ^
  -Seconds %SECONDS_ARG% -Keys -KeyCount 12 ^
  -GraceSeconds 120 -GraceFloorGB 5 -MinFreePhysGB 6 -MinFreeCommitGB 15 -MaxPrivateGB 15 ^
rem series-x, NOT series-s: measured on 2026-11-28, series-s gives 906 black
rem frames out of 906 while series-x gives 150 world-sized and 32 menu-sized
frames - the picture is there on series-x. series-s saved 5.9 GB of memory and
cost the picture; it is why the DKING bundle renders black too.
  -Console series-x ^
  -Exe "%EXE%"

endlocal