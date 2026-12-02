"""Write today's two proven settings into the run scripts, idempotently.

What is being made permanent, and the measurements behind it
(notes/PLAN-PLACE-ACCOUNTING.md sections 10-14, 2026-11-30):

**Placed textures** (VICTORY_TEXTURE_PLACE, 640 MB):
    host textures 3,852 -> 2,688 MB  (-1,164 MB)
    private       13,560 -> 12,850 MB (-710 MB)
    frames_in_5s  148-151 in both    (no cost)
    Caps measured: 255 MB ok, 511 MB ok, 639 MB ok, 765 MB the title crashes.
    Four preconditions, without which `placed` stays 0 and nothing is tested:
        VICTORY_INPLACE=2             else place_for_at_least returns at its
                                      first line (level() < 1)
        VICTORY_INPLACE_SECTION=1     else in_section is None and every ask
                                      falls through to WHY_HOLES
        VICTORY_SECTION_CHUNK_MB=256  else the page pool (SEC_RESERVE) cannot
                                      be opened as a heap
        VKD3D_TEXTURE_IN_PLACE=1      else vkd3d fills the heap flags with
                                      ALLOW_ONLY_BUFFERS and refuses textures

**GPU upload heaps** (GPU_UPLOAD=1, WINDOW_UPLOAD_MAX_KB=1024,
CARD_BUFFERS_MIN_KB=64) belong to run_past_burst.bat already. The A/B today:
    98 -> 3,328 copies on the card, PC-side cross-bus copies 231 MB -> 8 MB
    private 20.57 GB, lowest free physical 5.31 GB (baseline 5.06: safer)
    and with every window on the card instead (no MAX_KB): free physical
    fell to 3.00 GB and private rose to 20.78 - hence the 1024 KiB bound.
play_vkd3d.bat keeps GPU_UPLOAD=0: its guard is MaxPrivateGB 15, so it cannot
reach a state where the trade is worth anything, and its comment about the
11-27 crash is corrected below rather than acted on.
"""
import io
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

REPO = Path(r"E:\victory-fork")

PLACEMENT = """rem ---- PLACED TEXTURES (2026-11-30, measured; notes/PLAN-PLACE-ACCOUNTING.md) ----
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
set "VICTORY_TEXTURE_PLACE=1"
set "VICTORY_TEXTURE_PLACE_MB=640"
rem  What the doors counted, once per memory line: with `placed=0` in this line
rem  a run has tested nothing, whatever its other numbers say.
set "VICTORY_TEXTURE_PLACE_DOORS=1"
rem  And the census of what the title's own memory would allow, before any copy.
set "VICTORY_TEXTURE_IN_PLACE=1"
"""

FIXED_GPU_COMMENT = """rem  GPU upload heaps: vkd3d reports support, and with them on the title died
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
"""


def insert_once(text: str, anchor: str, addition: str, marker: str) -> str:
    if marker in text:
        print(f"  already has {marker!r}, skipped")
        return text
    if anchor not in text:
        raise SystemExit(f"anchor not found: {anchor!r}")
    return text.replace(anchor, anchor + "\n" + addition, 1)


# ---- play_vkd3d.bat: placement in, GPU comment corrected ----
p = REPO / "play_vkd3d.bat"
s = p.read_text(encoding="utf-8", errors="replace")
old_comment = """rem  GPU upload heaps: vkd3d reports support, and with them on the title died
rem  writing to address 0 (victory-image+0x23cf683, the 4 MiB window hash) —
rem  a crash the same build does not have under Microsoft's D3D12. With them off
rem  the crash is gone (0 in the run after, 1 before). They are the one place
rem  here that takes a device capability at its word, so they go first.
set "VICTORY_GPU_UPLOAD=0"
"""
if "CORRECTED 2026-11-30" not in s and old_comment in s:
    s = s.replace(old_comment, FIXED_GPU_COMMENT, 1)
    print("play_vkd3d.bat: GPU upload comment corrected")
s = insert_once(s, 'set "VICTORY_BVH_BUILDER=1"', PLACEMENT, "VICTORY_TEXTURE_PLACE_MB")
p.write_text(s, encoding="utf-8")
print(f"written: {p}")

# ---- run_past_burst.bat: placement in (it has the GPU side already) ----
p = REPO / "run_past_burst.bat"
s = p.read_text(encoding="utf-8", errors="replace")
s = insert_once(s, 'set "VICTORY_CARD_BUFFERS_MIN_KB=64"', PLACEMENT, "VICTORY_TEXTURE_PLACE_MB")
p.write_text(s, encoding="utf-8")
print(f"written: {p}")

print()
for f in ("play_vkd3d.bat", "run_past_burst.bat"):
    print(f"=== {f} ===")
    for line in (REPO / f).read_text(encoding="utf-8", errors="replace").splitlines():
        if line.startswith("set ") and any(k in line for k in (
            "VICTORY_INPLACE", "TEXTURE_PLACE", "SECTION_CHUNK", "GPU_UPLOAD",
            "WINDOW_UPLOAD", "CARD_BUFFERS_MIN_KB")):
            print("   ", line)