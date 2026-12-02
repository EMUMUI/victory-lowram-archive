import re, sys

s = sys.argv[1] if len(sys.argv) > 1 else '123155'
path = 'scripts/logs/guard-20261202-%s.err' % s
t = open(path, encoding='utf-8', errors='replace').read()

# Every creation of a >=1MB buf-uav-sys buffer, with its offset in the stream.
made = [(m.start(), m.group(0)) for m in re.finditer(r'buf-uav-sys made: \d+ MB \(placed \d\), bucket now \d+ MB in \d+', t)]
print('creations logged:', len(made))
if not made:
    sys.exit()

# The fastest growth: the last few, since the bucket ends highest.
window = made[-12:]
first_off = window[0][0]

# Victory's own timestamped lines before and inside that window, to see what the
# title was doing when the bucket took off.
vict = [(m.start(), m.group(0)) for m in re.finditer(r'2026-12-0\dT\d\d:\d\d:\d\d\.\d+Z  INFO victory_[a-z_:]+: [^\n]{0,150}', t)]

before = [v for v in vict if first_off - 60000 <= v[0] < first_off]
inside = [v for v in vict if first_off <= v[0] < window[-1][0]]

print('\n=== title/victory lines just BEFORE the burst window ===')
for off, line in before[-10:]:
    print('  ', line[:170])

print('\n=== burst window: buffer creations ===')
for off, line in window:
    print('  ', line)

print('\n=== victory lines inside the burst window ===')
for off, line in inside[:14]:
    print('  ', line[:170])
