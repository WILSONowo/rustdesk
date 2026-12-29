"""Read only synthetic Xvfb test markers. Run qa.py CLIENT SERVER --mode queue --motion-60."""
import ctypes as c
import itertools
import os
import time

if os.getenv("DISPLAY") != ":90" or os.getenv("RDREV_TEST_CLOCK") != "1":
    raise SystemExit("Use the disposable X11 pair in qa.py")
x = c.CDLL('libX11.so.6')
ptr = c.c_void_p

def fn(name, result, *args):
    f = getattr(x, name)
    f.argtypes = args
    f.restype = result
    return f
d = fn('XOpenDisplay', ptr, ptr)(None)
if not d:
    raise RuntimeError('No test X11 server')
w = fn('XDefaultRootWindow', c.c_ulong, ptr)(d)
width, height = [fn('XDisplay' + k, c.c_int, ptr, c.c_int)(d, 0) for k in ['Width', 'Height']]

class Info(c.Structure):
    # Prefix of XImage, through bits_per_pixel. Xlib owns this buffer.
    _fields_ = [
        ('width', c.c_int), ('height', c.c_int), ('xoffset', c.c_int), ('format', c.c_int),
        ('data', ptr), ('byte_order', c.c_int), ('unit', c.c_int), ('order', c.c_int),
        ('pad', c.c_int), ('depth', c.c_int), ('stride', c.c_int), ('bits', c.c_int),
    ]
get = fn('XGetImage', c.POINTER(Info), ptr, c.c_ulong, c.c_int, c.c_int, c.c_uint, c.c_uint, c.c_ulong, c.c_int)
destroy = fn('XDestroyImage', c.c_int, c.POINTER(Info))

def row(y):
    p = get(d, w, 0, y, width, 1, 4294967295, 2)
    if not p:
        raise RuntimeError('Cannot read test markers')
    try:
        if (p.contents.bits != 32 or p.contents.byte_order != 0
                or p.contents.stride < width * 4 or not p.contents.data):
            raise RuntimeError('Unsupported X11 image')
        return c.string_at(p.contents.data, width * 4)
    finally:
        destroy(p)

def color(bgr):
    b, g, r = bgr
    return 1 if g > 170 and b > 170 and (r < 70) else 2 if r > 170 and b > 170 and (g < 70) else 0

def find():
    for y in range(0, height, 4):
        data = row(y)
        pos = 0
        runs = []
        for k, g in itertools.groupby(zip(data[::4], data[1::4], data[2::4]), color):
            count = sum((1 for _ in g))
            if k and count >= 18:
                runs.append((k, pos + count / 2, count))
            pos += count
        for a, b in zip(runs, runs[1:]):
            step = (b[1] - a[1]) / 18
            if (a[0], b[0]) == (1, 2) and 9 < step < 60 and (b[1] < width) and all((abs(t[2] / step - 2) < 0.4 for t in [a, b])):
                return (y, [4 * int(a[1] + step * (1.5 + i)) for i in range(16)])
    raise RuntimeError('missing test markers')

y, cols = find()
last = None
ages = []
gaps = []
bad = repeated = 0
seconds = [0] * 24
begin = prev = time.monotonic()
while True:
    t = time.monotonic()
    if t - begin >= len(seconds):
        break
    data = row(y)
    levels = [sum(data[i:i + 3]) / 3 for i in cols]
    tick = sum((1 << i for i, b in enumerate(levels) if b > 180))
    age = (int(t * 1000) - tick * 10) % 655360
    if any((70 < b < 180 for b in levels)) or age > 4000:
        bad += 1
    elif last == tick:
        repeated += 1
    elif last is not None and (tick - last) % 65536 > 32768:
        bad += 1
    else:
        if last is not None:
            gaps.append(round(1000 * (t - prev)))
        seconds[int(t - begin)] += 1
        ages.append(age)
        last, prev = (tick, t)
    time.sleep(0.005)
if not gaps:
    raise RuntimeError('Need at least two distinct test markers')

def p95(v):
    return sorted(v)[(len(v) * 95 - 1) // 100]

print("unique_timecodes_s", round(len(ages) / len(seconds), 2), "valid", len(ages),
      "invalid_reads", bad, "repeat_reads", repeated, "worst_second", min(seconds),
      "age_p95", p95(ages), "gap_p95", p95(gaps), "max_gap", max(gaps),
      "gaps_100", sum(g >= 100 for g in gaps), "gaps_250", sum(g >= 250 for g in gaps),
      "stall_ms", sum(g for g in gaps if g >= 250))
