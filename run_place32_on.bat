@echo off
rem ============================================================================
rem  LET IT LIVE PAST THE BURST - the one thing four runs have not done.
rem
rem  Every run today died at 64-91 s on `private>=19GB`. That ceiling, not the
rem  title, ended them, so the number called "the peak" (19.05 / 20.78 / 20.12 /
rem  20.57 GB) is a figure at the moment of the kill - the resident steady state
rem  after the burst has never been seen.
rem
rem  What changed here, and what deliberately did not:
rem
rem    MaxPrivateGB     19 -> 23   the ceiling that was ending the run
rem    SampleMs        500 -> 250  the burst is 4.2 GB/s; at 500 ms a sample can
rem                                miss 2 GB (run 173633 reached phys 3.00 GB
rem                                against a 5 GB floor - it was missed, not
rem                                respected)
rem    MinFreePhysGB   5.0        UNCHANGED, and it is the floor the machine
rem                               actually dies under: on 2026-11-29 it was put
rem                               at 2 GB and the machine was dead before the
rem                               watchdog could act
rem    GraceFloorGB    5.0        unchanged
rem    MinFreeCommitGB 12         unchanged
rem
rem  So the ceiling that ends runs moves; the floor that keeps the machine
rem  alive does not. If the title still dies, it dies on physical memory, with
rem  the machine intact - which is the failure this file wants.
rem
rem  The switches under test are the same as run_small_min64.bat:
rem    VICTORY_GPU_UPLOAD=1, VICTORY_WINDOW_UPLOAD=1,
rem    VICTORY_WINDOW_UPLOAD_MAX_KB=1024 (keeps big windows off the card),
rem    VICTORY_CARD_BUFFERS_MIN_KB=64 (the 3190 small copies on the card).
rem
rem  What to read afterwards, in scripts\logs\run-<stamp>\:
rem    timeline.txt   the 250 ms curve - is there a plateau after the burst, or
rem                   does it keep climbing until the floor stops it?
rem    devlog         host copies by size, and "stuck=" from the heartbeat
rem ============================================================================
rem ============================================================================
rem  A/B: the GPU upload heap, on. Everything else is play_vkd3d.bat's set.
rem
rem  The one variable this run changes against play_vkd3d.bat:
rem
rem      play_vkd3d.bat:  VICTORY_GPU_UPLOAD=0     (since 2026-11-27)
rem      this file:       VICTORY_GPU_UPLOAD=1  +  VICTORY_WINDOW_UPLOAD=1
rem
rem  Why it is worth asking again. On 2026-11-27 the switch was turned off after
rem  ONE comparison: with the heaps on, the title died writing to address 0 at
rem  victory-image+0x23cf683 (the 4 MiB window hash); with them off, no crash.
rem  "0 after, 1 before" was the whole case. Two things have changed since:
rem
rem    1. The crash class at that address was traced on 11-29 to
rem       UpdateTileMappings being called on a heap opened in place, which
rem       vkd3d answers by REMOVING THE DEVICE (see notes/HANDOFF-2026-11-29-
rem       PLACED-CLOSED.md, and the comment at the top of vkd3d_probe.rs).
rem       The heap that was on trial in 11-27 is the same one that removed the
rem       device on 11-29.
rem    2. The resizable BAR is on, and was never confirmed before today:
rem         vulkaninfo -> memoryTypes[4] is heapIndex 0 (the card's 7.71 GiB)
rem                        with HOST_VISIBLE | HOST_COHERENT
rem         CheckFeatureSupport(OPTIONS16) -> GPUUploadHeapSupported = true
rem       So the CPU can map the card's memory, and the runtime offers the heap.
rem
rem  What it is worth if it holds: `shadow.rs` builds a host copy of a title
rem  buffer with two sides -- one in the PC's memory the CPU fills, one in the
rem  card's that shaders read -- and copies between them before every
rem  submission. With a GPU upload heap it is ONE buffer, in the card's memory,
rem  that the CPU maps and shaders read (host.rs:gpu_upload_buffer). The copy
rem  between the sides, and the staging memory one of the sides needs, stop
rem  existing. The `host copies` line in the log says how much either way.
rem
rem  What it is NOT: the thing that put this machine into a TDR twice today was
rem  a CROSS-ADAPTER heap opened over host memory (OpenExistingHeapFromAddress1),
rem  which makes the GPU read the PC's memory over the bus. A GPU upload heap is
rem  the other direction -- the CPU writing the card's memory -- and needs no
rem  bus reads by the GPU. Different path, different risk.
rem
rem  Usage: run_gpu_upload.bat [seconds]        (default 150)
rem
rem  Read it here afterwards:
rem    scripts\logs\run-<stamp>\devlog\*.log
rem      "GPU upload heaps ... supported="        <- the switch took
rem      "host copies made so far, by where shaders read them"
rem      "GPU upload heaps: ... "                 <- WORKS self-check result
rem    scripts\logs\run-<stamp>\timeline.txt
rem      phys / avail / commit / private / ws every SampleMs
rem ============================================================================
setlocal EnableExtensions
set "SECONDS_ARG=%~1"
if "%SECONDS_ARG%"=="" set "SECONDS_ARG=240"

set "REPO=E:\victory-lowram"
set "EXE=%REPO%\target\diag\victory.exe"
set "DIAG=%REPO%\target\diag"

rem ---- the title and its caches (as play_vkd3d.bat) ----
set "VICTORY_GAME_DIR=E:\BaiduNetdiskDownload\GTA6.Xbox.v1.0.2.1-CYBERLEEK"
set "VICTORY_CACHE_DIR=E:\victory-cache"
set "VICTORY_DATA_DIR=E:\victory-data"

rem ---- vkd3d (as play_vkd3d.bat) ----
set "VKD3D_SHADER_CACHE_PATH=0"
set "VKD3D_WAVE_RELAX=1"
rem  Textures may be placed in a heap opened over host memory: without this
rem  vkd3d fills the heap's flags with ALLOW_ONLY_BUFFERS and refuses every
rem  texture (measured 2026-11-29: three tiled layouts placed ok with it, all
rem  refused without).
set "VKD3D_TEXTURE_IN_PLACE=1"
rem  And count what the title's own memory would allow, before any copy: the
rem  census behind every coverage number in the notes.
set "VICTORY_TEXTURE_IN_PLACE=1"


rem ---- the rest of play_vkd3d.bat's set, unchanged ----
set "VICTORY_LATE_WAIT=1"
set "VICTORY_LIBRARY_SKIP_COMPUTE=1"
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=1536"
set "VICTORY_TEXTURE_ROOM_PERCENT=95"
set "VICTORY_BVH_BUILDER=1"
set "VICTORY_PIPELINE_WORKERS=8"
set "VICTORY_LOG=info"

rem ---- THE TWO SWITCHES UNDER TEST ----
rem  The card's own memory, mapped by the CPU. `gpu_upload_buffer` writes a
rem  pattern into the first one it makes and reads it back before any copy
rem  goes there, and turns the whole heap off for the run if they differ, so a
rem  broken path cannot quietly corrupt a frame.
set "VICTORY_GPU_UPLOAD=1"
rem  And let a window *outside* a buffer (a view over loose title memory) take
rem  the same road: one buffer in the card's memory instead of a copy in the
rem  PC's plus a card side. Never turned on before this run.
set "VICTORY_WINDOW_UPLOAD=1"
rem ---- THE SIZE BOUND THIS RUN ADDS: only small copies go there ----
rem  Measured 17:36: letting every window (1005 MB) go to the card filled it
rem  (vram 1076 -> 395 MB) and private rose to 20.78 against 19.05 GB. The
rem  small copies are the ones every shader load crosses the bus for.
set "VICTORY_WINDOW_UPLOAD_MAX_KB=1024"
rem ---- THIS RUN: the small copies, 64 KiB up to 1 MiB, on the card too ----
rem  In every run so far these stayed in the PC's memory and were read over the
rem  bus on every load, store and atomic a shader makes on them:
rem
rem      3190 x 64 KiB  199 MB
rem        88 x 256 KiB  15 MB
rem        31 x 1 MiB     17 MB
rem
rem  Reason: card_limits() only takes a copy whose size is at or above
rem  CARD_BUFFERS_MIN, which defaults to 1 MiB, so a 64 KiB copy was never
rem  eligible however many switches were on. The source's own note on this
rem  switch says "64 is every title buffer" and "Not tried in a game yet".
rem
rem  What it costs: 64 KiB of the card's memory per copy and as much again for
rem  a copy shaders write. With 3,190 of them that is ~200 MB more in a card
rem  that has 8 GB, which is why VICTORY_WINDOW_UPLOAD_MAX_KB stays at 1024:
rem  the big windows must not also go there (that is what filled the card at
rem  17:36 and pushed free physical to 3.00 GB).
set "VICTORY_CARD_BUFFERS_MIN_KB=64"
rem ---- THIS RUN: place a known-bad amount, with the accounting switch below ----
rem  One variable against the failing seven-cap sweep: 32 MB broke frames_in_5s
rem  (142 -> 54 -> 21 -> 2). If the upload path's work is what the title waits
rem  on, this cap should now hold.
set "VICTORY_TEXTURE_PLACE=1"
set "VICTORY_TEXTURE_PLACE_MB=640"
rem set "VICTORY_TEXTURE_PLACE_ONE_LEVEL=1"
set "VICTORY_TEXTURE_PLACE_DOORS=1"

rem ---- THE TWO PRECONDITIONS THAT WERE MISSING (found 2026-11-30 20:21) ----
rem  `place_for_at_least` returns at its FIRST line unless `level()` >= 1 for a
rem  window, and `level()` is `VICTORY_INPLACE`; and with no
rem  `VICTORY_INPLACE_SECTION`, `in_section` is None so every ask falls through
rem  to WHY_HOLES or WHY_SCATTERED. Three earlier runs had neither set, so
rem  2,398 asks died before the coverage question was even asked - which is what
rem  `counts[8]=2398, placed=0` was saying.
rem  2 = sections and private memory both (the window road needs 1; the buffer
rem  road needs 2 - `place_for_at_least(.., window=true)` asks for 1, and
rem  `VICTORY_INPLACE_SECTION` is what makes `in_section` real).
set "VICTORY_INPLACE=2"
set "VICTORY_INPLACE_SECTION=1"
rem  The page pool's sections are SEC_RESERVE by default and a reserved section
rem  cannot be opened as a heap; 256 MiB committed chunks make them openable.
set "VICTORY_SECTION_CHUNK_MB=256"


rem ---- THE SWITCH UNDER TEST ----
rem  A placed texture records an empty step in each list that samples it, so the
rem  upload path keeps its work. Nothing is allocated: the closure is empty.
set "VICTORY_PLACE_KEEP_ACCOUNTING=1"



rem ---- a heartbeat, so a stall is visible before the fault ----
set "VICTORY_HEARTBEAT=1"

rem ---- the watchdog ----
rem  Deliberately TIGHTER than run_once.bat (4.0 / 4.5 / 13 / 20), because the
rem  point of this run is a crash with a new memory path, not reaching the
rem  world at any cost. Both floors the machine actually dies on are up:
rem
rem    -MinFreePhysGB   5.0   (run_once: 4.0)
rem    -GraceFloorGB    5.0   (run_once: 4.5)
rem    -MinFreeCommitGB 12    (run_once: 13 -> lower saves the run, the RAM
rem                            floor is what keeps the machine alive)
rem    -MaxPrivateGB    19    (run_once: 20)
rem    -SampleMs        500   the burst is +7 GB in about 3 s; 1 s misses it
rem
rem  A run that dies here is a cheap run. A machine that needs a reboot is not.
powershell -NoProfile -File "%REPO%\scripts\run_guarded.ps1" ^
  -Seconds %SECONDS_ARG% -Keys -KeyCount 3 ^
  -GraceSeconds 120 -GraceFloorGB 5.0 ^
  -MinFreePhysGB 5.0 -MinFreeCommitGB 12 -MaxPrivateGB 23 ^
  -SampleMs 250 ^
  -Console series-x ^
  -Exe "%EXE%"

endlocal