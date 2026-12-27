#!/usr/bin/env python3
"""Verify isolated VP9 desktop runs and export only numeric measurements.

Example: python3 qa_summary.py --output report mp3-paired-ab*-*.log
Name logs mp3-SUITE-abNUMBER-VARIANT-CONDITION.log. Label a rebuilt MP2.1 as
old, default MP3 as new, single-stream MP3 as bbr or cubic, and the fixed
relay comparisons as tcp or quic. Build identity is supplied by the operator.
Never point this at application logs. Run only on trusted local test output.
"""
import argparse
import csv
import hashlib
from pathlib import Path
import re
from statistics import median

NAME = re.compile(r"mp3-([a-z][a-z0-9]{0,23})-ab([1-9]\d{0,3})-"
                  r"(old|new|bbr|cubic|tcp|quic)-(standard|lossy|narrow)\.log", re.ASCII)
IDENTITY = "suite round variant condition"
RESULT = (IDENTITY + " mode age_valid age_total median_ms p95_ms max_ms "
          "primary_returns host_tx_bytes relay_tx_bytes host_mib viewer_mib service_mib "
          "keys timed_keys key_median_ms key_p95_ms key_max_ms cleanup")
SAMPLES = IDENTITY + " elapsed_s age_ms grab_ms"
SUMMARY = ("suite variant condition rounds age_valid age_total median_of_medians_ms "
           "median_of_p95_ms min_p95_ms max_p95_ms primary_returns median_host_tx_bytes "
           "median_relay_tx_bytes keys timed_keys key_median_of_medians_ms "
           "key_median_of_p95_ms cleanup_warnings")


def require(condition, message):
    if not condition:
        raise ValueError(message)


def measure(identity, text):
    suite, number, variant, condition = identity
    mode = variant + "-load" if variant in ("tcp", "quic") else "queue"
    cc = {"old": "default", "cubic": "cubic"}.get(variant, "bbr")
    frames = "N" if variant in ("old", "bbr", "cubic") else "Y"
    expected = f"PROFILE cc={cc} condition={condition} frames={frames}\nTEST {mode}\n"
    require(text.startswith(expected), "check run arguments against file name")
    final = "PASS " + mode + " same session"
    body, end, remainder = text.partition("\n" + final + "\n")
    require(end and "Traceback" not in body and body.count("\nTEST ") == 1, "incomplete session")
    cleanup = "ok"
    if remainder.strip():
        require(remainder.startswith("Traceback") and
                "subprocess.TimeoutExpired: Command '['docker', 'rm', '-f'," in remainder and
                "\nTEST " not in remainder, "unexpected output after session")
        cleanup = "remove-timeout"
    lines = body.splitlines()
    for label in ("PASS VP9 encoder", "PASS exact input start", "PASS exact input end",
                  "PASS received desktop video", "PASS new pixels reached the viewer",
                  "PASS new pixels cleared from the viewer"):
        require(label in lines, "missing " + label)
    require(re.search(r"^t=[\d.]+ PASS 600 ordered characters under load$", body, re.M),
            "missing exact input check")
    if mode == "queue":
        require("PASS IPv6 direct with backup" in lines, "missing direct")
    if mode == "quic-load":
        require("PASS QUIC relay under load" in lines, "missing relay")

    def find_one(pattern):
        matches = re.findall("^" + pattern + "$", body, re.M)
        require(len(matches) == 1, "expected exactly one " + pattern)
        return matches[0]

    samples = []
    valid = []
    for time, age, grab in re.findall(r"^t=([\d.]+) screen_ms=(-?\d+) grab_ms=(\d+)$", body, re.M):
        ms = int(age)
        require(-1 <= ms < 30000, "invalid timecode")
        samples.append([*identity, float(time), ms if ms >= 0 else "NA", int(grab)])
        if ms >= 0:
            valid.append(ms)
    valid.sort()
    n, total, mid, tail, returns = find_one(
        r"t=[\d.]+ clock_samples=(\d+)/(\d+) median_ms=([\d.]+) p95_ms=(\d+) fallbacks=(\d+)")
    require(int(total) == len(samples) and int(n) == len(valid) >= max(15, len(samples) * .8),
            "insufficient or missing samples")
    p95 = valid[(len(valid) * 95 - 1) // 100]
    require(float(mid) == median(valid) and int(tail) == p95, "clock summary mismatch")
    memory = re.findall(r" cgroup_MiB_host_viewer_server=\[(\d+), (\d+), (\d+)\]$", body, re.M)
    require(bool(memory), "missing memory counters")
    peak = [max(map(int, column)) for column in zip(*memory)]
    tx = list(map(int, find_one(r"TX bytes host, relay (\d+) (\d+)")))
    timing = [0, "NA", "NA", "NA"]
    if "input_samples=" in body:
        values = find_one(r"t=[\d.]+ input_samples=600 median_ms=([\d.]+) p95_ms=([\d.]+) max_ms=([\d.]+)")
        timing = [600, *map(float, values)]
        require(0 <= timing[1] <= timing[2] <= timing[3], "key percentiles out of order")
    row = [*identity, mode, len(valid), len(samples), median(valid), p95, max(valid),
           int(returns), *tx, *peak, 600, *timing, cleanup]
    return dict(zip(RESULT.split(), row, strict=True)), samples


def summarize(key, rows):
    def column(name):
        return [row[name] for row in rows]

    def med(name):
        return median(column(name))

    def total(name):
        return sum(column(name))

    timed = total("timed_keys")
    require(timed in (0, total("keys")), "separate timed input into its own suite")
    return [*key, len(rows), total("age_valid"), total("age_total"), med("median_ms"),
            med("p95_ms"), min(column("p95_ms")), max(column("p95_ms")),
            total("primary_returns"), med("host_tx_bytes"), med("relay_tx_bytes"),
            total("keys"), timed, med("key_median_ms") if timed else "NA",
            med("key_p95_ms") if timed else "NA", column("cleanup").count("remove-timeout")]


def export(logs, output):
    seen = set()
    measurements = {}
    samples = []
    for file in logs:
        match = NAME.fullmatch(file.name)
        require(match and not file.is_symlink() and file.is_file()
                and file.stat().st_size < 256 * 1024, "expected a small named QA log")
        suite, number, variant, condition = match.groups()
        identity = (suite, int(number), variant, condition)
        text = file.read_text(encoding="utf-8")
        digest = hashlib.sha256(text.encode()).digest()
        require(digest not in seen and identity[:2] not in measurements, "duplicate run")
        seen.add(digest)
        try:
            result, data = measure(identity, text)
        except ValueError as err:
            raise ValueError(f"{suite} {number}: {err}") from err
        measurements[identity[:2]] = result
        samples.extend(data)

    groups = {}
    records = []
    for key, row in sorted(measurements.items()):
        records.append(row.values())
        group = row["suite"], row["variant"], row["condition"]
        groups.setdefault(group, []).append(row)
    summary = [summarize(key, rows) for key, rows in sorted(groups.items())]
    output.mkdir(exist_ok=False)
    for name, head, values in [("network", RESULT, records), ("samples", SAMPLES, sorted(samples)),
                               ("summary", SUMMARY, summary)]:
        with (output / f"mp3-{name}.csv").open("x", newline="", encoding="utf-8") as stream:
            writer = csv.writer(stream, lineterminator="\n")
            writer.writerow(head.split())
            writer.writerows(values)
    print(len(records), "runs,", len(samples), "samples,", len(summary), "groups,",
          sum(r[-1] for r in summary), "cleanup warnings")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("logs", type=Path, nargs="+")
    parser.add_argument("--output", type=Path, required=True, help="new report directory")
    args = parser.parse_args()
    export(args.logs, args.output)
