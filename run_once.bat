@echo off
rem ============================================================================
rem  One guarded diagnostic run: the full vkd3d switch set from play_vkd3d.bat,
rem  and a waitchdog set so the title reaches the world-load burst (that is where
rem  it dies) without the machine going into a swap storm.
rem
rem  Why not call play_vkd3d.bat: its guard is -MinFreePhysGB 6 -MaxPrivateGB 15,
rem  and the burst needs about 19.9 GB of private bytes, so that guard kills the
rem  title at the loading point every time and the crash is never reached.
rem  Measured on 2026-11-25: a physical floor of 4.0 GB kills at the world-load
rem  point; 2.0 GB holds. What stops the machine going black is private bytes
rem  and available RAM together, so both floors are below, and both are hard.
rem
rem  Usage: run_once.bat [seconds]        (default 240)
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=240"

set "REPO=E:\victory-lowram"
set "EXE=%REPO%\target\diag\victory.exe"
set "DIAG=%REPO%\target\diag"

rem ---- the title and its caches ----
set "VICTORY_GAME_DIR=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "VICTORY_CACHE_DIR=E:\victory-cache"
set "VICTORY_DATA_DIR=E:\victory-data"

rem ---- vkd3d ----
set "VKD3D_SHADER_CACHE_PATH=0"
set "VKD3D_WAVE_RELAX=1"

rem ---- the switches this run exists to test ----
rem  The structure builder OFF. This is the run that decides it.
rem  The best run this machine ever had (guard-20261126-172511) read
rem    14,606 draws/frame, 351 s, 0 faults, private peak 21.85 GB
rem  and its log holds the builder OFF: 0 "builder runs" lines against 50
rem  "a stage of the ray-tracing structure builder, which is off", and no
rem  VICTORY_BVH_BUILDER at all. Every run since 11-29 17:21 that dies has it
rem  ON, and with it on the title never passed 12 draws.
rem  That contradicts the note in play_vkd3d.bat ("with it off the drop list
rem  read 1,974/being made + 1,757/which is off"), which was measured in
rem  another configuration. One switch at a time: this run changes only this.
set "VICTORY_BVH_BUILDER=0"
set "VICTORY_LATE_WAIT=1"
rem  ---- this run's own question: how much title memory could be read in place ----
rem  `inplace` opens the title's own memory as a host heap and places a buffer
rem  over it, so shaders read those bytes and no copy stands between. Its
rem  census said why it mostly fails today: 415 asks (1,784 MB) were turned
rem  down as "a view with holes", and 51 more (244 MB) as "a run of a section
rem  when VICTORY_INPLACE_SECTION is off" - the title's page pool, which is
rem  made SEC_RESERVE and a reserved section cannot be opened as a heap.
rem  This run makes the pool openable: sections that are committed, cut
rem  small. `VICTORY_SECTION_CHUNK_MB` does that and is the safe way to it -
rem  a committed section is committed whole when it is made, so one 6.1 GiB
rem  section is what a busy host may refuse, while 256 MiB ones are pages
rem  the title would have committed in its own time anyway. It also keeps a
rem  call's pages consecutive inside one section, which is what a window
rem  has to be for a buffer to be placed over it.
set "VICTORY_SECTION_CHUNK_MB=256"
rem  Let a heap opened from a section take textures too: the run's real
rem  question is whether title textures can skip their host copies, and with
rem  ALLOW_ONLY_BUFFERS (`VKD3D_TEXTURE_IN_PLACE` unset) they cannot.
set "VKD3D_TEXTURE_IN_PLACE=1"
rem  And place over those sections rather than copying.
set "VICTORY_INPLACE=2"
set "VICTORY_INPLACE_SECTION=1"
set "VICTORY_INPLACE_WHY=1"
rem  Ask what the title's TEXTURE memory would allow, without placing any of
rem  it: the census line then says how many MB of the 5 GB of host textures
rem  could be read where they lie. This is the number that decides whether
rem  placing textures instead of copying them is worth the work.
set "VICTORY_TEXTURE_IN_PLACE=1"
rem  And actually place them: a texture whose memory can be opened is read
rem  where the title wrote it, in a tiled layout, and no host copy is made.
rem  Measured coverage before this was written: 1,870 MB of 4,580 MB.
rem OFF by default now: measured with 4 runs a configuration (`scripts/measure.py`),
rem placed at the largest safe size (96 textures, 92 MB) left private bytes
rem unchanged (17.09 vs 17.11 GB with it off) and took 6.6% off the frames
rem reached (median 1,551 against 1,661). It is a net loss at this size, so it
rem stays off and remains an experiment switch.
rem set "VICTORY_TEXTURE_PLACE=1"
rem  A thread of its own that says every five seconds whether frames move: the
rem  run that died had 31 silent seconds before the fault, and every other
rem  line is driven by the frame loop.
set "VICTORY_HEARTBEAT=1"
rem  Frames to PNG, to see what actually reaches the screen: every power-of-two
rem  frame is saved at half size. This is the check that the placed textures
rem  show what the console laid out in them.
set "VICTORY_CAPTURE=E:\victory-lowram\captures\placed"
ictory-fork\captures\placed"
rem  Choose by kind, not by a byte cap: the shape census (run 20261129-193945)
rem  says f28 placed 23 of 96 MB and turned down 3, f19 turned down all 41 MB
rem  of its one, dim4 f10 turned down 106 of 113. This places f28 alone.
rem  Widened from f28 alone: these six are the 2D single-mip kinds the shape
rem  census found placeable at all (f28 23/26, f42 3/8, f98 9/38, f65 2/3,
rem  f56 1/2, f67 2/8). f19 (41 MB, refused whole), f80 (none placed) and
rem  the 3D kinds (dim4: 106 of 113 refused) stay out.
rem  Bisecting which format breaks it: f28 alone is safe (0 faults, frame
rem  1,501), the six together fault at +0x15f12d0. This half is 42 and 98.
rem  Bisecting round two: 42 alone with f28. Faults here -> f42 is the
rem  one; clean -> f98 is.
rem  Bisecting done: f98 was the one (28,42 clean at frame 1,367, both
rem  28,42,98 and the six faulted at +0x15f12d0). This is the rest of the
rem  placeable kinds without it.
rem  Bisecting 65/56/67 (this trio faulted with a device loss at
rem  +0x12deb4d, unlike f98 at +0x15f12d0): 65 alone with the safe pair.
rem  The count hypothesis held (all formats, cap 80, clean). Now the exact
rem  edge: 90 lived, 96 faulted, so this is 92.
set "VICTORY_TEXTURE_PLACE_FORMATS=28,42,65,56,67,98,77,71,61,87"
set "VICTORY_TEXTURE_PLACE_COUNT=96"
rem  Only the textures the title placed itself: skipping those and placing
rem  the rest faulted 3 of 3 while placing only 62-77 (run 20261129-230812 and
rem  its neighbours), and the census says 98.7% of the title-filled copies are
rem  title-placed - so those are the safe ones.
set "VICTORY_TEXTURE_PLACE_TILED_ONLY=1"
rem  Place some, not all: with every texture placed the upload path went idle
rem  (8,649 textures/2,523 MB -> 475/100 MB) and the title waited on it
rem  forever. This leaves the path alive for the rest of the world.
rem  No cap for this run: it wants the whole shape census, and the census is
rem  printed every ten seconds before anything fails.
rem set "VICTORY_TEXTURE_PLACE_MB=200"
rem  NOT set, and the reason is measured (2026-11-29): with
rem  VICTORY_INPLACE_COMMIT_MB=2048 the run got WORSE, not better - windows in
rem  place 852 MB -> 400 MB, draws 1,234 -> 515, alive 140 s -> 54 s. It turned
rem  down every reservation that holds placeholders, and the page pool is made
rem  of those, so it filled none of the holes it was meant to fill and only
rem  spent commit early. Left here as the note of an experiment that failed.
rem  OFF for this run: it is the switch that made every start recompile ~2,300 compute
rem  pipelines instead of loading them (11-26 loaded=2469 made=0 -> 14,606 draws, 0
rem  crashes; 11-29 made=606 loaded=0 -> 12 draws, crash). Slower start, real world.
set "VICTORY_LIBRARY_SKIP_COMPUTE=0"
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=1536"
set "VICTORY_TEXTURE_ROOM_PERCENT=95"
set "VICTORY_GPU_UPLOAD=0"
set "VICTORY_PIPELINE_WORKERS=4"
set "VICTORY_LOG=info"

rem ---- the watchdog ----
rem  Available RAM floor 2.5 GB (the burst takes it to about 3.4-3.7 GB; a kill
rem  at 4.5 there is a false one and loses the crash), commit floor 11 GB, and a
rem  absolute private ceiling of 21 GB - the title reaches 19.9-21.2 GB at the
rem  burst, and past that the machine has nothing left.
rem ---- the watchdog ----
rem  THE FLOORS BELOW ARE THE POINT OF THIS FILE. Loosening them froze this
rem  machine twice (and once again on 2026-11-29 03:1x, when the floors in a
rem  earlier version of this file were put at 2.0/2 GB to reach the world-load
rem  burst - the machine was dead before the guard could act, because a sample
rem  every 1 s cannot catch the last 2 GB).
rem    -MinFreePhysGB 4.0   stop while the OS still has room to page calmly.
rem    -GraceFloorGB   4.5   higher than the normal floor: during the burst the
rem                          guard is the only thing watching, so it must act
rem                          earlier, not later.
rem    -MinFreeCommitGB 13  a commit near the limit is what blacks the screen.
rem    -MaxPrivateGB   20   raised from 17 for this run only: the page pool is
rem                          now committed in 256 MiB sections, and committed
rem                          bytes count here whether or not the title touches
rem                          them, so the figure the ceiling reads is higher
rem                          than in a reserved-pool run. The two floors that
rem                          actually keep the machine alive are unchanged:
rem                          available RAM 4.0 GB (4.5 in the grace window)
rem                          and free commit 13 GB. A committed page nobody
rem                          touches costs commit, not RAM, which is why the
rem                          RAM floor still holds while this one moves.
rem  A run that dies at the burst because of these is a cheap run. A machine
rem  that has to be rebooted costs the session.
rem  Two presses, at the times the script already uses by default: the first
rem  at 15 s, then every 25 s after it (15, 40, ...). `-KeyCount 2` therefore
rem  fixes the presses at 15 s and 40 s without `-KeyAt` - which cannot be
rem  used from a batch file at all: `-File` hands its arguments over as plain
rem  strings, so writing `-KeyAt 15,41` arrives as the single integer 1541
rem  (measured: Count=1, value 1541), and the press then waits for second
rem  1541 of a 60 s run and never happens. That is exactly what the run of
rem  20261129-154830 did: 0 presses, private never above 9.2 GB, 1 window in
rem  place - a run compared against another as if a switch had made the
rem  difference, when in fact the title had never been pressed at all.
rem  With the presses fixed by `-KeyCount` and the length fixed by the
rem  argument, two runs differ only in the switch under test.
powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" ^
  -Seconds %SECONDS_ARG% -Keys -KeyCount 2 ^
  -GraceSeconds 150 -GraceFloorGB 4.5 ^
  -MinFreePhysGB 4.0 -MinFreeCommitGB 13 -MaxPrivateGB 20 ^
  -Console series-x ^
  -Exe "%EXE%"

endlocal
