"""Replace one line of a file with a block of lines, keeping its endings.

Usage: python scripts/replace_line.py <file> <1-based line> <block-file>
"""
import sys

path, line_no, block_path = sys.argv[1], int(sys.argv[2]), sys.argv[3]
with open(path, "rb") as f:
    lines = f.readlines()
with open(block_path, "rb") as f:
    block = f.read().replace(b"\r\n", b"\n").split(b"\n")
if block and block[-1] == b"":
    block.pop()
eol = b"\r\n" if lines[0].endswith(b"\r\n") else b"\n"
target = lines[line_no - 1]
indent = target[: len(target) - len(target.lstrip())]
new = [indent + b.rstrip(b"\r") + eol for b in block]
lines[line_no - 1 : line_no] = new
with open(path, "wb") as f:
    f.writelines(lines)
print("replaced line %d with %d lines" % (line_no, len(new)))
