"""Insert a Rust block just before the last closing brace, with clean line
endings whatever the target file uses (the last two inserts doubled them)."""
import sys

path, block_path = sys.argv[1], sys.argv[2]
with open(path, "rb") as f:
    raw = f.read()
crlf = b"\r\n" in raw
text = raw.replace(b"\r\n", b"\n").decode()
with open(block_path, encoding="utf-8") as f:
    block = f.read().replace("\r\n", "\n")

close = text.rfind("\n}")
if close < 0:
    raise SystemExit("no closing brace")

out = text[: close + 1] + block + "\n" + text[close + 1 :]
out = out.replace("\r\n", "\n")
if crlf:
    out = out.replace("\n", "\r\n")
with open(path, "wb") as f:
    f.write(out.encode())
print("inserted %d bytes (crlf=%s)" % (len(block), crlf))