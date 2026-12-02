"""Insert a block of Rust source before the last closing brace of a file,
keeping the file's own line endings (inplace.rs is CRLF).

Usage: python scripts/insert_before_last_brace.py <target> <block-file>
"""
import sys

target, block_path = sys.argv[1], sys.argv[2]
with open(target, "rb") as f:
    data = f.read()
with open(block_path, "rb") as f:
    block = f.read()

crlf = b"\r\n" in data
block = block.replace(b"\r\n", b"\n")
if crlf:
    block = block.replace(b"\n", b"\r\n")

# The last closing brace of the file closes the tests module.
at = data.rfind(b"\n}")
if at < 0:
    raise SystemExit("no closing brace at the end")
out = data[: at + 1] + block + data[at + 1 :]
with open(target, "wb") as f:
    f.write(out)
print("inserted %d bytes at offset %d (crlf=%s)" % (len(block), at, crlf))
