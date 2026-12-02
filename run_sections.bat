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

rem ---- the rest of play_vkd3d.bat's set, unchanged ----
set "VICTORY_LATE_WAIT=1"
rem  NOT SKIPPED (2026-12-01): compute pipelines load from the library again.
rem  `=1` was chosen on 2026-11-28 because one load took 11-15 s against 2.7 ms
rem  to make it. It also means they are never WRITTEN, so every run makes all of
rem  them: measured 2026-12-01, 1,084 makes / 922 distinct shaders in one run,
rem  with 8 workers holding 8 cores at 100% while the GPU idled 22.6 of every
rem  32 ms. The A/B: with it off, 514 makes and frames held 148-151.
rem  The 11-15 s load is the thing to fix, not something to route around.
rem set "VICTORY_LIBRARY_SKIP_COMPUTE=1"

rem ---- the pre-compile queue gets a ceiling (2026-12-01) ----
rem  Measured: `making` sat at 1,500-2,300 for a whole run. Depth alone did not
rem  cost frames (148-151 with it high), but unbounded early work means the
rem  workers never run dry and never stop competing for cores with the title.
rem  256 is well under the observed depth, and a REQUESTED pipeline - one a draw
rem  is waiting for - is never refused, so no frame can stall on this.
set "VICTORY_PIPELINE_EARLY_MAX=256"
set "VICTORY_DISPLAY_MODE=800x600"
set "VICTORY_WINDOW_MAX=800x450"
set "VICTORY_TEXTURE_NO_WAIT=1"
set "VICTORY_CARD_ROOM_FOR_TARGETS_MB=1536"
set "VICTORY_TEXTURE_ROOM_PERCENT=95"
set "VICTORY_BVH_BUILDER=1"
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
rem ---- the page pool's own accounting (it has never been on in a run) ----
rem  `xmem::say_pool` already reports, every 10 s: pages handed out, how many of
rem  them were ever mapped, and so how much of the pool is committed and never
rem  used. It has never been switched on in a run - 2026-11-30 found 0 lines of
rem  it in any log, which is why "the 13 GB of views came from where" could not
rem  be answered.
set "VICTORY_POOL_WHY=1"
rem ---- every memory ask, by size and kind (2026-11-30) ----
rem  `victory_hle::alloclog`: once every 10 s, how many asks arrived, how big,
rem  of which kind (reserve / commit / pages / map / release), the biggest single
rem  one, and how much physical memory was free at the end of the window.
rem  Nothing in the project recorded a single allocation before this, which is
rem  why the world-load burst could not be attributed to a call.
set "VICTORY_ALLOC_LOG=1"

rem ---- THE TWO SWITCHES UNDER TEST ----
rem  The card's own memory, mapped by the CPU. `gpu_upload_buffer` writes a
rem  pattern into the first one it makes and reads it back before any copy
rem  goes there, and turns the whole heap off for the run if they differ, so a
rem  broken path cannot quietly corrupt a frame.
rem  NOT SET (2026-11-30 21:10): measured a net LOSS twice over. With every
rem  window on the card (WINDOW_UPLOAD, no size bound) private rose to 20.78
rem  against 19.05 GB and free physical fell to 3.00 GB. With the 1024 KiB bound
rem  and CARD_BUFFERS_MIN_KB=64 the private peak was still 20.57 and `host
rem  copies` went 178 -> 2,648 MB. A CPU-mapped copy of the card's memory costs
rem  one buffer where it pays, but here it cost two on every small copy.
rem  The capability is real (`GPUUploadHeapSupported = true`); what is missing is
rem  a use that does not duplicate. Kept as a comment so the road is not lost.
rem set "VICTORY_GPU_UPLOAD=1"
rem  And let a window *outside* a buffer (a view over loose title memory) take
rem  the same road: one buffer in the card's memory instead of a copy in the
rem  PC's plus a card side. Never turned on before this run.
rem set "VICTORY_WINDOW_UPLOAD=1"
rem  EXPLICIT 0, not merely absent: `host.rs` reads
rem      let wanted = env("VICTORY_GPU_UPLOAD").ok().is_none_or(|v| v.trim() != "0");
rem  so UNSET means ON. Measured 2026-11-30 21:15: with it unset the run still
rem  reported `GPU upload heaps ... supported=true` and host textures were
rem  2,665 MB against 3,714 with it off - the trade the comment above calls a
rem  loss was still in play.
set "VICTORY_GPU_UPLOAD=0"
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
rem  VICTORY_CARD_BUFFERS_MIN_KB=64 is NOT set: measured 2026-11-30 it turns
rem  every small copy into TWO (a staging buffer in the PC's memory plus the
rem  card's buffer), and `host copies` went 178 -> 2,648 MB for 223 MB of
rem  cross-bus traffic saved - a net loss of about 2.2 GB. What it saves is a
rem  cost in TIME (PCIe round trips), what it costs is SPACE, and the two are
rem  not the same quantity. Left at the default 1 MiB.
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
rem  NOT SET (2026-11-30 22:35): this made the page pool a set of SEC_COMMIT
rem  sections - "a committed section is committed whole when it is made" - so
rem  6.2 GB of pool went from lazy to fully committed for the sake of
rem  VICTORY_INPLACE_SECTION, which is off. The committed section is what makes
rem  an in-place heap possible, and with in-place off it buys nothing. Visible
rem  as four 1024 MB blocks + one 401 MB block in the by-size line.
rem set "VICTORY_SECTION_CHUNK_MB=256"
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
set "VICTORY_TEXTURE_PLACE_MB=64"
rem ---- commit the pages a window covers, instead of copying them ----
rem  Measured 2026-12-01: of the asks turned down as "not private memory
rem  committed whole", ALL of them were `not committed` (`0 the query failed,
rem  97 not committed, 0 a view of a section, 0 an image's, ...`). The title
rem  reserves its heaps once and commits as it fills them, so a window over a
rem  page it has not reached yet meets MEM_RESERVE and gets a copy instead.
rem  Committing costs commit charge the title would spend anyway, and buys the
rem  copy back. The reason this was off - "these runs are already short of
rem  commit" - does not hold today: the guard's commit floor is 12 GB and the
rem  lowest it fell was 11.12, while the shortage is physical memory, not commit.
set "VICTORY_INPLACE_COMMIT_MB=2048"
rem ---- sections made COMMITTED, so they can be opened as heaps (2026-12-01 03:49) ----
rem  Measured: `committed_sections = 0` - the in-place census has three sections
rem  and not one is SEC_COMMIT, and `OpenExistingHeapFromFileMapping` refuses a
rem  reserved one. So `section_run` returns None for every ask, every range that
rem  has a view is refused, and placing stops at the 640 MB of private memory
rem  that has no view. The view table holds 134,081 entries - the data is all
rem  there, only the section shape blocks it.
rem
rem  This switch is the one that changes that shape, and it was turned OFF this
rem  morning because it makes the pool commit whole (+4 GB private). Both effects
rem  are real; which one wins is what this run measures. Judge by total private
rem  and working set, never by `placed` alone.
rem set "VICTORY_SECTION_CHUNK_MB=256"
rem  What the doors counted, once per memory line: with `placed=0` in this line
rem  a run has tested nothing, whatever its other numbers say.
set "VICTORY_TEXTURE_PLACE_DOORS=1"
rem  Why a window or texture was turned down, by reason (2026-12-01): the census
rem  said 11,910 turned down, all "view memory or not private memory committed
rem  whole", but that label covers four different refusals - not committed, a view
rem  of a section, read-only to a write guard, and a run that changed under us.
rem  Which one it is decides whether anything can be done about it.
set "VICTORY_INPLACE_WHY=1"
rem  And the census of what the title's own memory would allow, before any copy.
set "VICTORY_TEXTURE_IN_PLACE=1"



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