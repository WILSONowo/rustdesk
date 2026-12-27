#!/usr/bin/env python3
"""Check concurrent RustDeskRev sessions inside disposable Docker networks.

Example: python3 -B tools/multipath/qa_shared.py ./RustDeskRev-Linux-x86_64 ./RustDeskRev-Server-linux-x86_64
See qa.py for the required image. Only local Xvfb desktops and ephemeral IDs are used.
"""
import argparse
import base64
from pathlib import Path
import secrets
import time

import qa


PAIRS = (1, 2, 3, 4)
LIVE = (1, 2, 3)
FIRST = "Received first video frame"
ARMED = "encrypted control backup armed"
ACTIVE = "sending video on QUIC/IPv6"
SURVIVED = "continuing on authenticated backup"


def peer(index):
    return f"9105210{11 + 2 * index}"


def has(index, side, event):
    return qa.log_count(f"{side}{index}", event) != 0


def exchange(indices, phase):
    # Match the complete per-session input stream, not only its last characters.
    expected = {}
    for i in indices:
        host, viewer = f"h{i}", f"v{i}"
        qa.shell(host, 'xdotool search --onlyvisible --name "MP-INPUT" windowactivate --sync')
        expected[i] = base64.b64decode(qa.shell(host, "base64 -w0 .keys"))
        qa.shell(viewer, f'w=$(xdotool search --onlyvisible --name "{peer(i)} - Remote Desktop" |head -n1); '
                         'xdotool windowactivate --sync "$w"')
    for i in indices:
        label = ("red", "blue", "orange", "green")[i - 1] + phase
        qa.shell(f"v{i}", "xdotool key --clearmodifiers --delay 85 " + " ".join(label), bg=True)
        expected[i] = base64.b64encode(expected[i] + label.encode()).decode()
    qa.until(lambda: all(qa.shell(f"h{i}", "base64 -w0 .keys") == expected[i] for i in indices),
             "distinct per-session keystrokes " + phase)
    time.sleep(.6)
    for i in indices:
        if qa.shell(f"h{i}", "base64 -w0 .keys") != expected[i]:
            raise RuntimeError("Unexpected late input")
        if qa.log_count(f"v{i}", FIRST) != 1:
            raise RuntimeError("Unexpected session replacement")


def check_tile(index, indices):
    # Only the intended viewer should see this new rectangle.
    color = """import -window root -resize '256x160!' -depth 8 RGB:- |python3 -c 'import sys;d=sys.stdin.buffer.read();print(sum(r>180 and g<85 and 80<b<185 for r,g,b in zip(d[::3],d[1::3],d[2::3])))'"""

    def count(i):
        return int(qa.shell(f"v{i}", color))

    qa.until(lambda: all(count(i) < 80 for i in indices), "clean screens")
    qa.shell(f"h{index}", qa.BUS + """xterm -T MP-FRAME -geometry 66x14+250+160 -bg '#db2085' -e sleep 30 & echo $! >.tilepid; wait""", bg=True)
    qa.until(lambda: count(index) > 500, "new pixels on pair " + str(index))
    for i in indices:
        if i != index and count(i) >= 80:
            raise RuntimeError("Unexpected pixels on other viewer")
    qa.shell(f"h{index}", 'kill "$(cat .tilepid)"')
    qa.until(lambda: count(index) < 80, "tile cleared")


def exercise(client, server, udp_relay=False):
    qa.V4, qa.V6 = "172.29.232.", "3ffe:ffff:73a0:a3::"
    with qa.CLEAN:
        qa.bridge(qa.NET, qa.V4 + "0/24", qa.V6 + "/64")
        mode = "quic-relay" if udp_relay else "traffic"
        pub = qa.server(server, mode, "bbr")
        for i in PAIRS:
            password = secrets.token_hex(15)
            for side in ("h", "v"):
                qa.desktop(client, side, pub, password, mode if i in LIVE else "h-off", pair=i)
                if udp_relay and i in LIVE:
                    dst = 2 * i + (12 if side == "h" else 11)
                    qa.shell(f"{side}{i}", f"ip -6 route replace unreachable {qa.V6}{dst}/128", root=True)
        time.sleep(6)
        qa.wait_registered(PAIRS)
        for i in PAIRS:
            for side in ("h", "v"):
                qa.shell(f"{side}{i}", "pkill -x xmessage || :")
        for i in PAIRS:
            qa.shell(f"v{i}", qa.BUS + f'exec /app/rustdeskrev --connect {peer(i)} --password "$(cat .pass)" >view.log 2>&1', bg=True)
        qa.until(lambda: all(has(i, "v", FIRST) for i in PAIRS), "four simultaneous desktop streams", 45)
        expected = "sending video on QUIC relay" if udp_relay else ACTIVE
        qa.until(lambda: all(has(i, "h", expected) and has(i, "v", ARMED) for i in LIVE),
                 "three QUIC relay pairs" if udp_relay else "three IPv6 paths and backup", 55)
        for i in PAIRS:
            if has(i, "h", "Failed to create encoder:"):
                raise RuntimeError(f"Encoder failed on pair {i}")
            if ":21117" not in qa.shell(f"v{i}", "ss -tn"):
                raise RuntimeError("Missing primary relay")
        exchange(PAIRS, "first")
        for i in PAIRS:
            check_tile(i, PAIRS)
        if any(has(4, role, "media:") for role in ("h", "v")):
            raise RuntimeError("Unexpected adaptive session with a disabled peer")
        print("PASS fourth pair remains on original relay", flush=True)
        if udp_relay:
            qa.shell("s", "ip6tables -I INPUT -p udp --dport 21117 -j DROP", root=True)
            qa.until(lambda: all(has(i, "v", "video returned to primary") for i in LIVE),
                     "three independent primary fallbacks", 10)
            exchange(PAIRS, "second")
            for i in PAIRS:
                check_tile(i, PAIRS)
            if any(qa.log_count(f"v{i}", FIRST) != 1 for i in PAIRS):
                raise RuntimeError("Unexpected replacement session")
            print("PASS separate video and input for four pairs after UDP relay loss", flush=True)
            return
        qa.shell("s", "pkill -x hbbr")
        qa.until(lambda: all(has(i, "v", SURVIVED) for i in LIVE), "three surviving sessions")
        exchange(LIVE, "second")
        for i in LIVE:
            check_tile(i, LIVE)
        if any(has(4, role, SURVIVED) for role in ("h", "v")):
            raise RuntimeError("Disabled fourth pair unexpectedly used backup")
        print("PASS same sessions, distinct input and video before and after primary loss", flush=True)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("client", type=Path)
    cli.add_argument("server", type=Path)
    cli.add_argument("--udp-relay", action="store_true", help="Exercise isolated QUIC relay pairs and TCP fallback")
    args = cli.parse_args()
    client = args.client.resolve(strict=True)
    server = args.server.resolve(strict=True)
    for executable in (client / "rustdeskrev", server / "bin/hbbs", server / "bin/hbbr"):
        if not executable.is_file() or executable.is_symlink():
            cli.error(f"Expected a release binary at {executable}")
    qa.docker("image", "inspect", qa.IMAGE)
    exercise(client, server, args.udp_relay)
