"""Make the run script for the small-copies-on-the-card experiment.

Reads run_gpu_upload_small2.bat and writes run_small_min64.bat, adding one
switch and its explanation. Done in Python rather than sed because the comment
text has parentheses and backticks that the shell eats.
"""
import io
import sys
from pathlib import Path

sys.stdout = io.TextIOWrapper(sys.stdout.buffer, encoding="utf-8", errors="replace")

REPO = Path(r"E:\victory-fork")
src = REPO / "run_gpu_upload_small2.bat"
dst = REPO / "run_small_min64.bat"

text = src.read_text(encoding="utf-8", errors="replace")

anchor = 'set "VICTORY_WINDOW_UPLOAD_MAX_KB=1024"'
if anchor not in text:
    raise SystemExit(f"anchor not found in {src}")

block = anchor + """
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
"""

text = text.replace(anchor, block, 1)
dst.write_text(text, encoding="utf-8")

for line in dst.read_text(encoding="utf-8").splitlines():
    if any(k in line for k in ("CARD_BUFFERS_MIN_KB", "WINDOW_UPLOAD_MAX_KB", "KeyCount", "SECONDS_ARG=")):
        print(line)
print(f"\nwritten: {dst}")
