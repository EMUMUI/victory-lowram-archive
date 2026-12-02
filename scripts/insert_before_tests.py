"""Insert a block just before the first `#[cfg(test)]` in a file."""
import sys

path, block_path = sys.argv[1], sys.argv[2]
with open(path, "rb") as f:
    data = f.read()
with open(block_path, "rb") as f:
    block = f.read().replace(b"\r\n", b"\n")
if b"\r\n" in data:
    block = block.replace(b"\n", b"\r\n")
marker = b"#[cfg(test)]"
at = data.find(marker)
if at < 0:
    raise SystemExit("no test module")
head = data[:at]
if not head.endswith(b"\n"):
    head += b"\r\n" if b"\r\n" in data else b"\n"
# One blank line between the last item and the new block.
head += b"\r\n" if b"\r\n" in data else b"\n"
with open(path, "wb") as f:
    f.write(head + block + (b"\r\n" if b"\r\n" in data else b"\n") + data[at:])
print("inserted %d bytes before the test module" % len(block))
