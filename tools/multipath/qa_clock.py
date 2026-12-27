#!/usr/bin/env python3
"""Read the test clock in the disposable X11 viewer.

Run from the Linux host with python3 qa.py CLIENT SERVER --mode queue.
Only the viewer container receives this script. No images are persisted.
"""
import itertools
import os
import subprocess
import time


def marker(pixel):
    r, g, b = pixel
    if g > 170 and b > 170 and r < 70:
        return 1
    if r > 170 and b > 170 and g < 70:
        return 2
    return 0


def decode(pixels, started):
    # Two cyan cells and two magenta cells delimit sixteen black/white
    # bits. Derive the cell width from the markers to allow viewer scaling.
    if len(pixels) != 640 * 400 * 3:
        raise ValueError("Expected one 640x400 RGB frame")
    for y in range(0, 400, 3):
        row = pixels[y * 1920:(y + 1) * 1920]
        runs, x = [], 0
        for key, group in itertools.groupby(zip(row[::3], row[1::3], row[2::3]), marker):
            length = sum(1 for _ in group)
            if key and 12 <= length <= 120:
                runs.append((key, x + length / 2, length))
            x += length
        for left, right in zip(runs, runs[1:]):
            if (left[0], right[0]) != (1, 2):
                continue
            width = (right[1] - left[1]) / 18
            if not 8 < width <= 28 or any(abs(obj[2] / width - 2) > .55 for obj in (left, right)):
                continue
            tick = 0
            for bit in range(16):
                x = int(left[1] + width * (bit + 1.5))
                level = sum(row[(x - 1) * 3:(x + 2) * 3]) // 9
                if 70 < level < 180:
                    break
                tick |= int(level >= 180) << bit
            else:
                # Host and viewer share the same Linux monotonic clock. Discard
                # invalid samples, including any timestamp after grab start.
                age = (started - tick * 10) % 655360
                if age < 30000:
                    return age
    return -1


if __name__ == "__main__":
    if os.getenv("DISPLAY") != ":90" or os.getenv("RDREV_TEST_CLOCK") != "1":
        raise SystemExit("Run through qa.py in the isolated test network")
    start = time.monotonic_ns() // 1_000_000
    data = subprocess.check_output(
        ["import", "-window", "root", "-resize", "640x400!", "-depth", "8", "RGB:-"],
        timeout=5,
    )
    stop = time.monotonic_ns() // 1_000_000
    print(decode(data, start), stop - start)
