"""Append a block to a file, keeping its line endings."""
import sys

path, block_path = sys.argv[1], sys.argv[2]
with open(path, "rb") as f:
    data = f.read()
with open(block_path, "rb") as f:
    block = f.read().replace(b"\r\n", b"\n")
if b"\r\n" in data:
    block = block.replace(b"\n", b"\r\n")
if not data.endswith(b"\n"):
    data += b"\r\n" if b"\r\n" in data else b"\n"
with open(path, "wb") as f:
    f.write(data + block)
print("appended %d bytes to %s" % (len(block), path))
