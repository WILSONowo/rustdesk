#!/usr/bin/env python3
"""Exercise two disposable RustDeskRev desktops on Docker internal bridges.

Example (Linux, Docker Engine 28 or later):
  python3 tools/multipath/qa.py ./RustDeskRev-Linux-x86_64 ./RustDeskRev-Server-linux-x86_64
Use --mode v6-load --condition lossy --input-timing to time the primary without hbbr.
Use --mode v6-parallel --condition lossy --sample defaults to record the first
route with the actual product defaults, leaving all fallback paths available.
Use --mode v6-live to check moving video and input after relay shutdown.
Use --mode v6-quic or v6-kcp for first-stream transport isolation.
Use --mode v6-recover for a signed first attempt, relay and in-session recovery.
Use --mode queue for a loaded minute or --mode stress for both outages under loss.
Use --input-timing with queue or a relay load mode to measure 600 synthetic keys.
Use --first-frame-only with tcp-load or quic-load to check the initial TCP path.
Only use the signed-off binaries from the matching build. No host desktop, IP
target, credential, external network, published ports or third-party STUN needed.
"""
import argparse
import contextlib
import json
from pathlib import Path
import secrets
import statistics
import subprocess
import time

IMAGE = "rustdeskrev/qa:local"
PREFIX = "mpqa-" + secrets.token_hex(6)
NET = PREFIX + "-lan"
WAN = PREFIX + "-nat"
V4 = "172.29.231."
V6 = "3ffe:ffff:73a0:a2::"
BUS = "export DBUS_SESSION_BUS_ADDRESS=$(cat .bus); "
LOGS = ".local/share/logs/RustDeskRev"
CLEAN = contextlib.ExitStack()
# Arguments affect only isolated peers. Defaults keep the MP2.1 workload intact.
FRAME_MODE = "Y"
INPUT_TIMING = False
MOTION_60 = False
PROFILES = {
    "standard": "32ms 5ms loss 0.5%",
    "clean": "4ms 1ms rate 100mbit limit 96",
    "lossy": "45ms 7ms loss 2% rate 8mbit limit 96",
    "narrow": "42ms 6ms loss 1% rate 4mbit limit 48",
}


def docker(*args, data=None, check=True):
    result = subprocess.run(["docker", *args], input=data or "", text=True,
                            capture_output=True, timeout=40)
    if check and result.returncode:
        # No command dumps. The inputs and temporary container logs are private.
        raise RuntimeError(f"docker {args[0]} failed ({result.returncode}): {result.stderr[:180]}")
    return result.stdout.strip()


def until(check, what, seconds=22):
    end = time.monotonic() + seconds
    while not check():
        if time.monotonic() > end:
            raise RuntimeError(f"Timeout: {what}")
        time.sleep(0.4)
    print("PASS", what, flush=True)


def shell(role, script, *, root=False, bg=False, data=None):
    opts = ["-d"] if bg else ["-i"]
    if root:
        opts += ["-u", "0"]
    return docker("exec", *opts, PREFIX + role, "bash", "-ec", script, data=data)


def create(kind, name, *command):
    # Docker can finish a create after the CLI times out. Recover only the
    # object bearing this run's random label and remove it by its immutable ID.
    remove = ("rm", "-f") if kind == "container" else ("network", "rm")
    try:
        ident = docker(*command)
    except (subprocess.TimeoutExpired, RuntimeError):
        raw = docker(kind, "inspect", name, check=False)
        for obj in json.loads(raw or "[]"):
            labels = obj.get("Config", obj).get("Labels") or {}
            if labels.get("test") == PREFIX and obj["Name"].lstrip("/") == name:
                CLEAN.callback(docker, *remove, obj["Id"], check=False)
        raise
    CLEAN.callback(docker, *remove, ident, check=False)
    return ident


def bridge(name, subnet, ipv6=None):
    opts = ["--internal", "--subnet", subnet, "-o",
            "com.docker.network.bridge.gateway_mode_ipv4=isolated"]
    if ipv6:
        opts += ["--ipv6", "--subnet", ipv6, "-o",
                 "com.docker.network.bridge.gateway_mode_ipv6=isolated"]
    ident = create("network", name, "network", "create", "--label", "test=" + PREFIX, *opts, name)
    if docker("network", "inspect", "-f", "{{.Internal}}", ident) != "true":
        raise RuntimeError("A non-isolated bridge is not allowed")


def node(role, suffix, *opts, router=False):
    if router:
        network = [f"name={WAN},ip=192.88.99.2{suffix},"
                   "driver-opt=com.docker.network.endpoint.sysctls="
                   "net.ipv4.conf.IFNAME.send_redirects=0"]
    else:
        network = [NET, "--ip", V4 + suffix, "--ip6", V6 + suffix]
    create("container", PREFIX + role, "run", "-d", "--pull=never", "--label", "test=" + PREFIX,
           "--name", PREFIX + role, "--network", *network,
           "--cap-add", "NET_ADMIN", "--security-opt=no-new-privileges",
           *opts, IMAGE, "sleep", "infinity")


def log_count(role, phrase):
    return int(shell(role, f"grep -rhF -- '{phrase}' {LOGS} 2>/dev/null | wc -l"))


SPLIT_CASES = {"relay-only", "no-backup", "no-quic", "udp-disabled"}
QUIC_MODES = SPLIT_CASES | {"quic-relay", "quic-cross", "quic-busy", "upgrade"}
QUIC_SERVERS = QUIC_MODES | {"sequence-relay", "quic-load"}
RELAY_LOAD = {"tcp-load", "quic-load"}
CLOCK_MODES = {"queue", "stress", "v6-load"} | RELAY_LOAD


def server(folder, mode, congestion=None):
    relay = mode == "relay"
    args = ["-v", f"{folder}/bin:/app:ro"]
    if mode in QUIC_SERVERS:
        args += ["-e", "MP_QUIC_RELAY=Y", "--add-host", "relay.rdmp.invalid:" + V6 + "10"]
    if FRAME_MODE:
        args += ["-e", "MP_FRAME_STREAMS=" + FRAME_MODE]
    if congestion:
        args += ["-e", "MP_CONGESTION=" + congestion]
    node("s", "10", *args, "-e", f"MP_RELAY_CANDIDATES={'Y' if relay else 'N'}",
         "-e", f"MP_INITIAL_PROBE={'Y' if mode in (FIRST_CASES | V6_ROUTES) - {'first-off', 'v6-off'} else 'N'}",
         "-e", "MP_SECONDARY_PROBE=Y", "-e", f"MP_PREDICTABLE_NAT={'N' if mode == 'sequence-off' else 'Y'}", "-e", "MP_RESEEK=Y",
         "-e", f"MP_BACKUP_CONTROL={'N' if mode == 'video' else 'Y'}",
         "-e", f"DISABLE_MULTIPATH={'Y' if mode == 'disabled' else 'N'}",
         "-e", "DISABLE_UPDATE_CHECK=Y",
         "-e", "TEST_HBBS=no", "-e", f"ALWAYS_USE_RELAY={'Y' if mode == 'force' else 'N'}")
    relays = "relay.rdmp.invalid:21117" if mode in QUIC_SERVERS else V4 + "10:21117"
    if relay:
        relays += f",[{V6}13]:21117"
    shell("s", f"umask 077; exec /app/hbbs -k _ -r '{relays}' >hbbs.log 2>&1", bg=True)
    until(lambda: shell("s", "test -s id_ed25519.pub && echo yes || :"), "local ID key")
    pub = shell("s", "cat id_ed25519.pub")
    if mode == "quic-busy":
        shell("s", "python3 -c 'import socket,time; s=socket.socket(socket.AF_INET6,socket.SOCK_DGRAM);"
              's.setsockopt(socket.IPPROTO_IPV6,socket.IPV6_V6ONLY,0);s.bind(("::",21117));time.sleep(120)\'',
              bg=True)
        until(lambda: "21117" in shell("s", "ss -lnu"), "busy UDP port")
    for role in (["s", "r"] if relay else ["s"]):
        if role == "r":
            node(role, "13", *args)
        shell(role, "umask 077; cat >public", data=pub)
        shell(role, 'exec /app/hbbr -k "$(cat public)" >hbbr.log 2>&1', bg=True)
        until(lambda: "21117" in shell(role, "ss -lnt"), "relay listener " + role)
    if mode in QUIC_SERVERS:
        expected = "QUIC relay unavailable" if mode == "quic-busy" else "Listening on udp :21117"
        until(lambda: expected in shell("s", "cat hbbr.log"), expected)
    delay = 65 if mode in CLOCK_MODES else 25
    shell("s", f"tc qdisc replace dev eth0 root netem delay {delay}ms", root=True)
    return pub


V6_DIRECT = {"v6-live", "v6-load", "v6-quic", "v6-kcp", "v6-mtu", "v6-mixed", "v6-parallel", "v6-tun", "v6-delay", "v6-native"}
V6_FIRST = V6_DIRECT | {"v6-off", "v6-refused", "v6-block", "v6-fake", "v6-local-off"}
V6_ROUTES = V6_FIRST | {"v6-recover"}
DIRECT_CASES = {"first-direct", "first-parallel"}
FIRST_CASES = DIRECT_CASES | {"first-off", "first-refused", "first-no-secondary"}
SEQUENCE_CASES = {"sequential", "sequence-off", "sequence-relay"} | FIRST_CASES
NAT_CASES = {"nat4", "mapping", "no-secondary", "multi-exit"} | SEQUENCE_CASES


def gateways(blocked, mode):
    for router, host, gw, outside, peer in (("a", 11, 14, 243, 244), ("b", 12, 15, 244, 243)):
        if blocked:
            node(router, str(gw), "--sysctl", "net.ipv4.ip_forward=1",
                 "--sysctl", "net.ipv4.conf.all.send_redirects=0", router=True)
            shell(router, f"""
ip addr add 192.88.99.{outside}/28 dev eth0
iptables -t nat -A POSTROUTING -s 192.88.99.2{host} -d 192.88.99.240/28 -j SNAT --to-source 192.88.99.{outside}
iptables -I INPUT -s 192.88.99.240/28 -p udp -m conntrack --ctstate NEW -j DROP
iptables -P FORWARD DROP
iptables -A FORWARD -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
iptables -A FORWARD -s 192.88.99.2{host} -d 192.88.99.240/28 -j ACCEPT
""", root=True)
            # Model a port-dependent mapping towards the secondary observer, or
            # an upstream firewall dropping only that listener. Everything stays
            # in the isolated namespace. Never send probes to external networks.
            if mode in SEQUENCE_CASES:
                # POSTROUTING runs on the first packet of each new UDP flow.
                # Consume one fresh source port per mapping, including to the
                # two hbbs observers. The other gateway uses a different step.
                # Check the final counter below so exhaustion cannot yield
                # a false success via the default rule.
                if mode == "first-parallel":
                    # Make the TCP NAT test observe two different ports too.
                    # Keep TCP punching on and require the signed UDP attempt
                    # to beat the simultaneous symmetric-NAT relay response.
                    shell(router, f"iptables -t nat -I POSTROUTING 1 -s 192.88.99.2{host} "
                          f"-d 192.88.99.242 -p tcp --dport 21115 -j SNAT "
                          f"--to-source 192.88.99.{outside}:42010-42030", root=True)
                step = 1 if router == "a" else 2
                shell(router, f"""
iptables -t nat -N SEQUENTIAL
iptables -t nat -I POSTROUTING 1 -s 192.88.99.2{host} -d 192.88.99.240/28 -p udp -j SEQUENTIAL
for i in {{0..127}}; do
  iptables -t nat -A SEQUENTIAL -p udp -m limit --limit 1/hour --limit-burst 1 \
    -j SNAT --to-source 192.88.99.{outside}:$((43000+i*{step}))
done
iptables -t nat -A SEQUENTIAL -j RETURN
""", root=True)
            elif mode == "mapping":
                shell(router, "iptables -t nat -I POSTROUTING 1 "
                      f"-s 192.88.99.2{host} -d 192.88.99.242 -p udp --dport 21115 "
                      f"-j SNAT --to-source 192.88.99.{outside}:10000-19999", root=True)
            elif mode == "multi-exit":
                # The ID port sees the first egress. The auxiliary observation
                # and peer traffic take the second. Only return traffic gets in.
                shell(router, f"ip addr add 192.88.99.{outside+2}/28 dev eth0; "
                      f"iptables -t nat -I POSTROUTING 1 -s 192.88.99.2{host} "
                      f"-d 192.88.99.240/28 -p udp ! --dport 21116 "
                      f"-j SNAT --to-source 192.88.99.{outside+2}", root=True)
            elif mode == "no-secondary":
                shell(router, "iptables -I FORWARD -d 192.88.99.242 -p udp --dport 21115 -j DROP",
                      root=True)
        if blocked and mode == "first-no-secondary":
            shell(router, "iptables -I FORWARD -d 192.88.99.242 -p udp --dport 21115 -j DROP", root=True)
        action = "-I" if blocked else "-D"
        for address in ([peer, peer + 2] if mode == "multi-exit" else [peer]):
            shell(router, f"iptables {action} FORWARD -s 192.88.99.2{host} -d 192.88.99.{address} -j DROP",
                  root=True)


def desktop(folder, role, pub, password, mode, pair=0, sample=None):
    ix = str((11 if role == "h" else 12) + 2 * pair)
    side = role
    if pair:
        role += str(pair)
    nat = mode in NAT_CASES
    options = ["--add-host", "rdmp.invalid:" + ("192.88.99.242" if nat else V4 + "10")]
    if not nat:
        addr = "fdfe:dcba:9876::2" if mode == "v6-fake" else V6 + "10"
        options += ["--add-host", "rdmp.invalid:" + addr]
    if mode in V6_ROUTES:
        for name in ("stun.cloudflare.com", "stun.l.google.com", "stun.antisip.com", "stun.nextcloud.com"):
            options += ["--add-host", name + ":198.18.0.2"]
    v4_only = nat or (mode == "quic-cross" and side == "h")
    if mode in QUIC_SERVERS or pair:
        options += ["--add-host", "relay.rdmp.invalid:" + ("192.88.99.242" if v4_only else V6 + "10")]
    node(role, ix, *options, "-v", f"{folder}:/app:ro", "-e", "DISPLAY=:90",
         "-e", "XDG_RUNTIME_DIR=/home/qa/run", "-e", "XDG_SESSION_TYPE=x11",
         "-e", "USER=qa", "-e", "HOME=/home/qa", "-e", "LIBGL_ALWAYS_SOFTWARE=1",
         "-e", "GDK_BACKEND=x11")
    if mode in V6_ROUTES:
        # Only the route selection test sees a virtual source. The observer
        # and peer remain on the private, isolated dual-stack Docker bridge.
        native = mode == "v6-native" or (mode == "v6-mixed" and side == "h")
        source = V6 + ix if native else "fdfe:dcba:9876::" + ix
        if not native:
            shell(role, f"ip -6 addr add {source}/128 dev eth0 nodad", root=True)
        dst = "2001:4860:4860::8888"
        shell(role, f"ip -6 route add {dst}/128 dev eth0 src {source}", root=True)
        if source not in shell(role, f"ip -6 route get {dst}"):
            raise RuntimeError("Wrong IPv6 source selection")
        if mode == "v6-delay":
            shell(role, "tc qdisc replace dev eth0 root netem delay 46ms", root=True)
    if v4_only:
        docker("network", "connect", "--ip", "192.88.99.2" + ix, WAN, PREFIX + role)
    if nat:
        shell(role, f"ip route replace 192.88.99.240/28 via 192.88.99.2{int(ix)+3}", root=True)
    shell(role, "mkdir -p -m700 run .config/rustdeskrev; dbus-daemon --session --fork --print-address=1 >.bus")
    shell(role, "exec Xvfb :90 -ac -nolisten tcp -screen 0 1280x800x24 >x.log 2>&1", bg=True)
    shell(role, BUS + "sleep .35; exec fluxbox >wm.log 2>&1", bg=True)
    shell(role, BUS + "exec pulseaudio --daemonize=no --exit-idle-time=-1 >audio.log 2>&1", bg=True)
    opted_in = mode == "v6-live" or mode not in {"webrtc", "tcp-load", side + "-off", "relay-only"} | FIRST_CASES | V6_FIRST
    if sample == "recommended":
        opted_in = True
    files = {
        "": f"id = '9105210{ix}'\npassword = '{password}'\n",
        "2": f"""[options]
enable-rev-diagnostics = 'N'
custom-rendezvous-server = 'rdmp.invalid:21116'
key = '{pub}'
allow-adaptive-video = '{"Y" if opted_in else "N"}'
enable-quic-relay = '{"N" if (not opted_in and mode != "relay-only") or (mode == "no-quic" and side == "h") else "Y"}'
enable-backup-connection = '{"N" if mode == "no-backup" and side == "v" else "Y"}'
disable-udp = '{"Y" if mode == "udp-disabled" else "N"}'
verification-method = 'use-permanent-password'
approve-mode = 'password'
enable-lan-discovery = 'N'
""",
        "_local": f"""[options]
enable-udp-punch = '{"Y" if (v4_only or mode == "v6-parallel") and not (mode == "first-refused" and side == "h") else "N"}'
enable-tcp-punch = '{"Y" if mode in {"first-parallel", "v6-parallel"} else "N"}'
enable-ipv6-punch = '{"N" if v4_only or (mode == "v6-refused" and side == "h") or (mode == "v6-local-off" and side == "v") else "Y"}'
enable-webrtc = '{"Y" if mode == "webrtc" else "N"}'
enable-check-update = 'N'
lang = 'en'
""",
    }
    if sample == "defaults":
        keys = {"allow-adaptive-video", "enable-quic-relay", "enable-backup-connection",
                "enable-tcp-punch", "enable-udp-punch", "enable-ipv6-punch", "enable-webrtc"}
        for suffix in ("2", "_local"):
            files[suffix] = "".join(line for line in files[suffix].splitlines(keepends=True)
                                    if line.partition("=")[0].strip() not in keys)
    for suffix, value in files.items():
        shell(role, f"umask 077; cat >.config/rustdeskrev/RustDeskRev{suffix}.toml", data=value)
    if side == "h":
        receiver = "cat >.keys"
        if INPUT_TIMING:
            # Read only this disposable terminal's own synthetic test input.
            shell(role, "umask 077; cat >.receiver.py", data="""
import sys, time
with open(".keys", "wb", buffering=0) as data, open(".arrived", "w", buffering=1) as times:
    while byte := sys.stdin.buffer.read(1):
        print(time.monotonic_ns(), file=times)
        data.write(byte)
""")
            receiver = "exec python3 .receiver.py"
        shell(role, BUS + 'exec xterm -T MP-INPUT -geometry 70x8+70+60 -e sh -c "stty raw -echo; '
              + receiver + '"', bg=True)
        shell(role, BUS + "exec /app/rustdeskrev --server >server.log 2>&1", bg=True)
    else:
        if mode in CLOCK_MODES:
            # Automatic codec choice can vary with the host load. Keep it
            # identical for comparisons and verify the actual encoder too.
            shell(role, "umask 077; cat >.config/rustdeskrev/RustDeskRev_default.toml",
                  data="[options]\ncodec-preference = 'vp9'\n")
        shell(role, "umask 077; cat >.pass", data=password)
        shell(role, BUS + "exec /app/rustdeskrev >main.log 2>&1", bg=True)


def wait_registered(pairs=(0,)):
    # Heavy local builds may take longer than a fixed delay to launch X11 and
    # register the temporary identities. Do not lose a one-shot connect request.
    waiting = {side + (str(i) if i else "") for i in pairs for side in ("h", "v")}
    def ready():
        for role in sorted(waiting):
            cmd = "grep -q '^key_confirmed = true' .config/rustdeskrev/RustDeskRev.toml"
            if role.startswith("v"):
                cmd += " && xdotool search --onlyvisible --name RustDeskRev >/dev/null"
            if shell(role, cmd + " && echo registered || :") == "registered":
                waiting.remove(role)
        return not waiting
    try:
        until(ready, "test IDs registered and viewer ready", 32)
    except RuntimeError:
        print("Unready test roles", sorted(waiting), flush=True)
        raise


def picture():
    # Count the colored area on the remote viewer, never the host desktop.
    def pixels():
        return int(shell("v", """import -window root -resize '256x160!' -depth 8 RGB:- |python3 -c 'import sys;d=sys.stdin.buffer.read();print(sum(r>180 and g<85 and 80<b<185 for r,g,b in zip(d[::3],d[1::3],d[2::3])))'"""))
    until(lambda: pixels() < 80, "frame baseline")
    shell("h", BUS + """xterm -T MP-FRAME -geometry 66x14+250+160 -bg '#db2085' -e sleep 30 & echo $! >.tilepid; wait""", bg=True)
    until(lambda: pixels() > 500, "new pixels reached the viewer", 12)
    shell("h", 'kill "$(cat .tilepid)"')
    until(lambda: pixels() < 80, "new pixels cleared from the viewer", 12)


def input_test(label):
    picture()
    shell("h", 'xdotool search --onlyvisible --name "MP-INPUT" windowactivate --sync')
    before = int(shell("h", "wc -c <.keys"))
    shell("v", 'w=$(xdotool search --onlyvisible --name "910521011 - Remote Desktop" |head -n1); '
          'xdotool windowactivate --sync "$w"; xdotool key --clearmodifiers --delay 85 ' + " ".join(label))
    until(lambda: int(shell("h", "wc -c <.keys")) >= before + len(label), "remote input")
    time.sleep(.3)
    if shell("h", f"tail -c +{before+1} .keys | base64") != shell("h", f"printf %s {label} | base64"):
        raise RuntimeError("Missing, reordered or duplicate keystrokes")
    print("PASS exact input", label, flush=True)


def write_motion(clock=False):
    shell("h", "cat >.motion.py", data=f"clock = {clock!r}\nhz = {60 if MOTION_60 else 24}\n" + r"""
import sys, time, random
random.seed(42)
colors = [16 + 36*r + 6*g + b for r in range(6) for g in range(6) for b in range(6)]
sys.stdout.write('\033[?25l')
start = time.monotonic()
for i in range(int(sys.argv[1]) * hz):
    cells = [f'\033[48;5;{random.choice(colors)}m     ' for _ in range(20 * 30)]
    if clock:
        tick = time.monotonic_ns() // 10_000_000
        bar = [51, 51] + [231 if (tick >> j) & 1 else 16 for j in range(16)] + [201, 201]
        cells[:40] = [f'\033[48;5;{c}m     ' for c in bar * 2]
    sys.stdout.write('\033[H' + '\r\n'.join(''.join(cells[j:j+20]) for j in range(0, 600, 20)))
    sys.stdout.flush()
    time.sleep(max(0, start + (i+1)/hz - time.monotonic()))
""")


def sample_motion():
    value = shell("v", """import -window root -resize '256x160!' -depth 8 RGB:- |python3 -c 'import sys,zlib;d=sys.stdin.buffer.read();print(zlib.crc32(d),sum(max(t)-min(t)>120 for t in zip(d[::3],d[1::3],d[2::3])))'""")
    return [int(k) for k in value.split()]


def measure_traffic():
    # Render the same deterministic 12-second workload on the disposable host.
    # Count all L2 traffic, including signaling and control. Do not infer WAN FPS.
    write_motion()
    def total(role):
        return int(shell(role, "cat /sys/class/net/eth0/statistics/tx_bytes"))
    time.sleep(1)
    base = sample_motion()[1]
    start = [total(x) for x in ("h", "s")]
    shell("h", BUS + 'xterm -T MP-MOTION -geometry 105x31+60+160 -e python3 .motion.py 12; touch .done', bg=True)
    time.sleep(3)
    first = sample_motion()
    time.sleep(5)
    second = sample_motion()
    until(lambda: shell("h", "test -f .done && echo yes || :"), "workload complete")
    time.sleep(1)
    if first[0] == second[0] or min(first[1], second[1]) < base + 1200:
        raise RuntimeError("Insufficient motion on the viewer")
    delta = [total(x) - b for x, b in zip(("h", "s"), start)]
    if MOTION_60:
        for role in ("h", "v"):
            result = shell(role, "tail -1 .result")
            if not result.startswith("unique_timecodes_s "):
                raise RuntimeError("Missing continuous clock for " + role)
            print(role, result, flush=True)
    print("TX bytes host, relay", *delta, flush=True)


def block_direct(block):
    for role, peer in (("h", "12"), ("v", "11")):
        cmd = "replace" if block else "del"
        shell(role, f"ip -6 route {cmd} unreachable {V6}{peer}/128", root=True)


def active_backup():
    # A noisy run can re-promote before the controlled outage. Use the latest
    # transition on each side, not the first matching line in the session log.
    for role in ("v", "h"):
        state = shell(role, "grep -rhE 'media: (encrypted control backup armed|video returned "
                      f"to primary|no active path remaining)' {LOGS} 2>/dev/null | sort | tail -n1")
        if "encrypted control backup armed" not in state:
            return False
    return True


def active_test(mode="active", congestion=None):
    """Check one continuously changing stream and input across two failures."""
    import base64
    import random

    def promoted(count):
        return (log_count("h", "sending video on QUIC/IPv6") >= count and
                log_count("v", "encrypted control backup armed") >= count)

    if mode == "quic-load":
        until(lambda: log_count("h", "sending video on QUIC relay") and active_backup(),
              "QUIC relay under load", 45)
    elif mode not in {"tcp-load", "v6-load"}:
        until(lambda: promoted(1), "IPv6 direct with backup", 55)
    if congestion and mode not in {"tcp-load", "v6-load"}:
        for role in ("h", "v"):
            if not log_count(role, "media: QUIC congestion=" + congestion):
                raise RuntimeError("Congestion profile not applied on " + role)
            if bool(log_count(role, "media: negotiated independent video streams")) != (FRAME_MODE == "Y"):
                raise RuntimeError("Unexpected video framing on " + role)
    input_test("start")
    short = mode in {"queue", "v6-load"} or mode in RELAY_LOAD
    clock = mode in CLOCK_MODES
    ages = []
    if clock:
        reader = Path(__file__).with_name("qa_clock.py").read_text(encoding="utf-8")
        shell("v", "cat >.read.py", data=reader)
    write_motion(clock)
    shell("h", BUS + 'xterm -T MP-MOTION -geometry 105x31+80+195 -e python3 .motion.py 290 & echo $! >.pid; wait', bg=True)
    time.sleep(2)
    shell("h", 'xdotool search --onlyvisible --name "MP-INPUT" windowactivate --sync')
    shell("v", 'w=$(xdotool search --onlyvisible --name "910521011 - Remote Desktop" |head -n1); '
          'xdotool windowactivate --sync "$w"')
    def tx():
        return [int(shell(r, "cat /sys/class/net/eth0/statistics/tx_bytes")) for r in ("h", "s")]
    baseline = tx()
    before = int(shell("h", "wc -c <.keys"))
    rng = random.Random(927)
    label = "".join(rng.choice("abcdefghkmnopqrstuvwxyz") for _ in range(600 if short else 2400))
    shell("v", "umask 077; cat >.label", data=label)
    if INPUT_TIMING:
        # The two X11 containers share a monotonic clock. Time from immediately
        # before each xdotool invocation, including its process startup cost.
        shell("v", "umask 077; cat >.sender.py", data="""
from pathlib import Path
import subprocess, time
with open(".sent", "w") as sent:
    for key in Path(".label").read_text():
        now = time.monotonic_ns()
        subprocess.run(["xdotool", "key", "--clearmodifiers", "--delay", "10", key], check=True)
        print(now, file=sent)
        time.sleep(max(0, .1 - (time.monotonic_ns()-now)/1e9))
""")
        shell("v", "python3 .sender.py && touch .keyend", bg=True)
    else:
        shell("v", 'xdotool key --clearmodifiers --delay 100 $(sed "s/./& /g" .label) && touch .keyend', bg=True)
    start = time.monotonic()

    def check_keys():
        data = base64.b64decode(shell("h", f"tail -c +{before+1} .keys | base64 -w0"))
        if data != label.encode()[:len(data)]:
            raise RuntimeError("Lost, reordered, or duplicated input")
        return len(data)

    def mark(event):
        print(f"t={time.monotonic()-start:.2f}", event, flush=True)

    if MOTION_60:
        meter = Path(__file__).with_name("qa_motion.py").read_text(encoding="utf8")
        for role in ("h", "v"):
            shell(role, "umask 077; cat >.meter.py", data=meter)
            shell(role, "RDREV_TEST_CLOCK=1 python3 .meter.py >.result 2>&1", bg=True)
    last, previous, next_sample = 0, None, 0
    dropped, stopped = False, False
    while time.monotonic() - start < 275:
        now = time.monotonic() - start
        if not short and now >= 55 and not dropped:
            until(active_backup, "direct and backup before outage", 40)
            prior = log_count("v", "video returned to primary")
            mark(f"prior fallbacks={prior}")
            block_direct(True)
            mark("blocked direct path")
            until(lambda: log_count("v", "video returned to primary") > prior, "fallback", 8)
            mark("on primary path")
            time.sleep(4)
            next_arm = log_count("v", "encrypted control backup armed") + 1
            block_direct(False)
            mark("restored direct reachability")
            until(lambda: promoted(next_arm) and active_backup(), "IPv6 and backup restored", 55)
            dropped = True
            mark("on direct path again")
        if not short and now >= 141 and not stopped:
            if not active_backup():
                raise RuntimeError("No active backup immediately before relay loss")
            shell("s", "pkill -x hbbr")
            mark("stopped primary relay")
            until(lambda: log_count("v", "continuing on authenticated backup"), "control backup")
            stopped = True
            mark("using backup")
        if now >= next_sample:
            count = check_keys()
            checksum, pixels = sample_motion()
            if clock:
                elapsed, overhead = map(int, shell("v", "RDREV_TEST_CLOCK=1 python3 .read.py").split())
                ages.append(elapsed)
                mark(f"screen_ms={elapsed} grab_ms={overhead}")
            if (last == count and 0 < count < len(label)) or pixels < 930 or checksum == previous:
                raise RuntimeError("Stalled video or keyboard")
            if log_count("v", "Received first video frame") != 1:
                raise RuntimeError("Session replaced during test")
            memory = [int(shell(role, "cat /sys/fs/cgroup/memory.current")) // 1048576 for role in ("h", "v", "s")]
            mark(f"keys={count} colors={pixels} cgroup_MiB_host_viewer_server={memory}")
            last, previous, next_sample = count, checksum, now + (0.5 if MOTION_60 else 2 if short else 10)
        if shell("v", "test -f .keyend && echo yes || :"):
            break
        time.sleep(.5)
    else:
        raise RuntimeError("Input generation timed out")
    time.sleep(1)
    if not (short or (dropped and stopped)) or check_keys() != len(label):
        raise RuntimeError("Incomplete switching or input")
    if INPUT_TIMING:
        sent = list(map(int, shell("v", "cat .sent").split()))
        arrived = list(map(int, shell("h", "cat .arrived").split()))[before:]
        if len(sent) != len(label) or len(arrived) != len(label):
            raise RuntimeError("Incomplete input timings")
        samples = sorted((b - a) / 1e6 for a, b in zip(sent, arrived))
        if samples[0] < 0:
            raise RuntimeError("The two clients must share a monotonic clock")
        mark(f"input_samples={len(samples)} median_ms={statistics.median(samples):.2f} "
             f"p95_ms={samples[(len(samples)*95-1)//100]:.2f} max_ms={samples[-1]:.2f}")
    if MOTION_60:
        for role in ("h", "v"):
            result = shell(role, "tail -1 .result")
            if not result.startswith("unique_timecodes_s "):
                raise RuntimeError("Missing continuous clock for " + role)
            print(role, result, flush=True)
    print("TX bytes host, relay", *(end - begin for begin, end in zip(baseline, tx())), flush=True)
    if clock:
        valid = sorted(ms for ms in ages if ms >= 0)
        if len(valid) < max(15, len(ages) * .8):
            raise RuntimeError("Insufficient clock samples")
        count = log_count("v", "video returned to primary")
        mark(f"clock_samples={len(valid)}/{len(ages)} median_ms={statistics.median(valid)} "
             f"p95_ms={valid[(len(valid) * 95 - 1) // 100]} fallbacks={count}")
    if clock:
        codecs = shell("h", f"grep -rhF 'new encoder:' {LOGS} || :").splitlines()
        if not codecs or any("codec: VP9," not in s for s in codecs):
            raise RuntimeError("Unexpected encoder in VP9 comparison")
        print("PASS VP9 encoder", flush=True)
    if mode in RELAY_LOAD:
        if log_count("h", "sending video on QUIC/IPv6"):
            raise RuntimeError("Unexpected direct connection during relay test")
        if mode == "tcp-load" and log_count("h", "sending video on"):
            raise RuntimeError("Unexpected adaptive path during TCP baseline")
    mark("PASS 600 ordered characters under load" if short else
         "PASS 2400 ordered characters during both failures")
    shell("h", 'kill "$(cat .pid)"')
    time.sleep(1)
    input_test("end")


def scenario(client, service, mode, congestion=None, condition="standard", viewer=None, first_only=False, sample=None):
    print("TEST", mode, flush=True)
    with CLEAN:
        bridge(NET, V4 + "0/24", V6 + "/64")
        if mode in NAT_CASES or mode == "quic-cross":
            bridge(WAN, "192.88.99.192/26")
        pub = server(service, mode, congestion)
        if mode in NAT_CASES or mode == "quic-cross":
            docker("network", "connect", "--ip", "192.88.99.242", WAN, PREFIX + "s")
        if mode in NAT_CASES:
            gateways(True, mode)
            if mode in FIRST_CASES:
                gateways(False, mode)
        password = secrets.token_hex(15)
        for role in ("h", "v"):
            if sample:
                desktop(client, role, pub, password, mode, sample=sample)
            else:
                desktop(viewer if role == "v" and viewer else client, role, pub, password, mode)
            if mode == "active" or mode in CLOCK_MODES or sample:
                profile = "11ms 2ms loss 0.2%" if mode == "active" else PROFILES[condition]
                shell(role, f"tc qdisc replace dev eth0 root netem delay {profile}", root=True)
        # With every punch toggle off the upstream client retains a TCP
        # fallback. Restrict peer TCP too when requiring a relay in this test.
        if mode in {"v6-live", "v6-load", "v6-quic", "v6-kcp", "v6-mtu"}:
            # Only on the two disposable peers. Drop KCP's 12-byte probe
            # or the 40-byte QUIC nomination, leaving video packets intact.
            # v6-mtu also drops every full-sized datagram in both directions.
            length = {"v6-live": "60", "v6-load": "60", "v6-quic": "60", "v6-kcp": "88", "v6-mtu": "1248:65535"}[mode]
            for role, peer in (("h", "12"), ("v", "11")):
                shell(role, f"ip6tables -I OUTPUT -d {V6}{peer} -p udp "
                            f"-m length --length {length} -j DROP", root=True)
        if not sample and mode in {"v6-parallel", "v6-local-off"}:
            for role, peer in (("h", "12"), ("v", "11")):
                shell(role, f"ip6tables -I OUTPUT -d {V6}{peer} -p tcp -j DROP; "
                            f"iptables -I OUTPUT -d {V4}{peer} -j DROP", root=True)
        if mode in {"relay", "late", "v6-block", "v6-recover"} or mode in QUIC_MODES or mode in RELAY_LOAD:
            block_direct(True)
        time.sleep(6)
        if mode == "udp-disabled":
            # The OSS rendezvous server rejects TCP RegisterPk. Never silently
            # re-enable UDP to make a deliberately restricted client ready.
            until(lambda: all(log_count(r, "unknown RegisterPkResponse") for r in ("h", "v")),
                  "OSS rejects TCP-only registration", 35)
            for role in ("h", "v"):
                if log_count(role, "media:") or ":21116" in shell(role, "ss -uan"):
                    raise RuntimeError("Unexpected UDP registration or media")
            print("PASS udp-disabled remains offline on OSS", flush=True)
            return
        wait_registered()
        for role in ("h", "v"):
            shell(role, "pkill -x xmessage || :")
        connect_started = time.monotonic()
        shell("v", BUS + 'exec /app/rustdeskrev --connect 910521011 --password "$(cat .pass)" >view.log 2>&1', bg=True)
        first = "Received first video frame"
        until(lambda: log_count("v", first), "received desktop video")
        if sample:
            elapsed = int((time.monotonic() - connect_started) * 1000)
            # Prefer the final successful signal over the existence of a
            # standby TCP socket. Only fixed labels are emitted.
            final = shell("v", f"grep -hrE 'used to establish .* connection' {LOGS} |tail -1 || :")
            known = ("QUIC/IPv6", "IPv6", "Relay", "UDP", "TCP", "WebRTC")
            route = next((name for name in known if f"establish {name} connection" in final), "other")
            signed = log_count("v", "MP4.1: offering signed IPv6") > 0
            print(f"SAMPLE settings={sample} initial={route} signed={signed} first_frame_ms={elapsed}", flush=True)
            input_test("sample")
            print("PASS usable first route", flush=True)
            return
        if first_only:
            elapsed = int((time.monotonic() - connect_started) * 1000)
            if ":21117" not in shell("v", "ss -tn") or log_count("v", first) != 1:
                raise RuntimeError("Expected one desktop session via primary relay")
            print(f"PASS initial TCP relay first_frame_ms={elapsed}", flush=True)
            return
        if mode in V6_FIRST:
            elapsed = int((time.monotonic() - connect_started) * 1000)
            offered = log_count("v", "MP4.1: offering signed IPv6") > 0
            quic = log_count("v", "used to establish QUIC/IPv6 connection") > 0
            direct = quic or log_count("v", "used to establish IPv6 connection") > 0
            # With dual-stack registration the ordinary UDP attempt itself
            # can use IPv6 and finish first. Check the connected peer socket.
            if mode == "v6-parallel":
                if not log_count("v", "UDP+TCP+IPv6 punch attempt"):
                    raise RuntimeError("Missing concurrent signed attempt")
                direct = direct or (log_count("v", "used to establish UDP connection") > 0
                                    and V6 + "11" in shell("v", "ss -6 -un"))
            relay = ":21117" in shell("v", "ss -tn state established")
            print(f"first signed={offered} QUIC={quic} IPv6={direct} relay={relay} first_frame_ms={elapsed}", flush=True)
            if ((mode in {"v6-live", "v6-load", "v6-quic", "v6-tun"} and not quic) or (mode in {"v6-kcp", "v6-mtu"} and quic)
                    or offered != (mode in {"v6-live", "v6-load", "v6-quic", "v6-kcp", "v6-mtu", "v6-mixed", "v6-parallel", "v6-tun", "v6-delay", "v6-refused", "v6-block"})
                    or direct != (mode in V6_DIRECT) or relay == direct
                    or log_count("v", "media: authenticated")):
                for side in ("v", "h"):
                    print(side, shell(side, f"grep -hrE 'MP4|punch|IPv6|used to establish|relay requested' {LOGS} | tail -16 || :"))
                raise RuntimeError("Unexpected initial transport")
            if quic:
                until(lambda: all(log_count(side, "primary QUIC frame streams active") == 1
                                  for side in ("v", "h")), "authenticated primary frame split")
            elif any(log_count(side, "primary QUIC frame streams active") for side in ("v", "h")):
                raise RuntimeError("Unexpected frame split on legacy path")
            if direct:
                shell("s", "pkill -x hbbr")
            input_test("firstsix")
            if mode == "v6-load":
                active_test(mode)
            elif mode == "v6-live":
                for role in ("h", "v"):
                    shell(role, "tc qdisc replace dev eth0 root netem delay 20ms 4ms loss 0.5%", root=True)
                measure_traffic()
                input_test("afterloss")
            if quic and any(log_count(side, "video returned to primary") for side in ("v", "h")):
                raise RuntimeError("Unexpected frame split fallback")
        elif mode in FIRST_CASES:
            elapsed = int((time.monotonic() - connect_started) * 1000)
            direct = mode in DIRECT_CASES
            if mode == "first-parallel" and not log_count("v", "Tested nat type: SYMMETRIC"):
                raise RuntimeError("Missing symmetric NAT classification")
            relay = ":21117" in shell("v", "ss -tn state established")
            udp = log_count("v", "used to establish UDP connection") > 0
            if direct != udp or direct == relay or log_count("v", "media: authenticated"):
                for side in ("v", "h"):
                    print(side, shell(side, f"grep -hrE 'MP4|punch|UDP NAT test|used to establish|relay requested' {LOGS} | tail -18 || :"))
                raise RuntimeError(f"Wrong first path, UDP={udp}, relay={relay}")
            if direct:
                shell("s", "pkill -x hbbr")
            input_test("firstpath")
            print(f"PASS first UDP={udp} relay={relay} first_frame_ms={elapsed}", flush=True)
        elif mode == "webrtc":
            until(lambda: log_count("v", "WebRTC punch secure_connection ok"), "WebRTC")
            input_test("webrtc")
        else:
            if ":21117" not in shell("v", "ss -tn"):
                raise RuntimeError("Primary relay missing")
            if mode == "slow":
                # Each application round trip traverses the relay twice.
                shell("s", "tc qdisc replace dev eth0 root netem delay 260ms", root=True)
            if mode in NAT_CASES:
                # First the primary relay must deliver frames. Allow UDP only after login.
                time.sleep(2)
                gateways(False, mode)
            if mode in {"force", "h-off", "v-off", "disabled"}:
                input_test("standard")
                if mode == "h-off":
                    measure_traffic()
                time.sleep(4)
                marker = "media: authenticated" if mode == "disabled" else "media:"
                if log_count("h", marker) or log_count("v", marker):
                    raise RuntimeError("Unexpected adaptive session")
            elif mode == "sequence-off":
                until(lambda: log_count("v", "unavailable on attempt 2"), "two failures without prediction", 42)
                if log_count("h", "sending video on"):
                    raise RuntimeError("Unexpected promotion on endpoint-dependent NAT")
                input_test("noestimate")
            elif mode == "v6-recover":
                # Exercise both mechanisms together. Keep hbbs reachable, block
                # peer IPv6 only and require a working session before unblocking.
                if not log_count("v", "MP4.1: offering signed IPv6"):
                    raise RuntimeError("Missing first signed candidate")
                if (log_count("v", "used to establish IPv6 connection") or
                        log_count("v", "used to establish QUIC/IPv6 connection")):
                    raise RuntimeError("Direct path established while blocked")
                input_test("onrelay")
                block_direct(False)
                until(lambda: log_count("h", "sending video on QUIC/IPv6") and active_backup(),
                      "signed initial attempt recovered from TCP relay to IPv6", 90)
                input_test("onipv")
                shell("s", "pkill -x hbbr")
                until(lambda: log_count("v", "continuing on authenticated backup"), "relay loss")
                input_test("survived")
            elif mode == "late":
                until(lambda: any(log_count(r, "unavailable on attempt 3") for r in ("h", "v")),
                      "three initial attempts exhausted", 85)
                input_test("stillprimary")
                block_direct(False)
                until(lambda: log_count("h", "sending video on QUIC/IPv6") and active_backup(),
                      "recovered after three failed attempts", 90)
                input_test("retry")
            elif mode == "upgrade":
                until(lambda: log_count("h", "sending video on QUIC relay") and active_backup(),
                      "working UDP relay before background search", 45)
                prior = log_count("v", "video returned to primary")
                until(lambda: log_count("v", "checking direct path alongside relay"), "background probe", 50)
                input_test("duringsearch")
                until(lambda: any(log_count(r, "unavailable on attempt 2") for r in ("h", "v")),
                      "one failed background check", 25)
                if not active_backup():
                    raise RuntimeError("Failed check interrupted active relay")
                block_direct(False)
                until(lambda: all(log_count(r, "upgraded active relay") for r in ("h", "v")),
                      "direct path replaces working UDP relay", 95)
                until(lambda: log_count("v", "encrypted control backup armed") >= 2, "new control copy")
                if log_count("v", "video returned to primary") != prior:
                    raise RuntimeError("Interrupted old path before new route was ready")
                input_test("directupgrade")
                shell("s", "pkill -x hbbr")
                until(lambda: log_count("v", "continuing on authenticated backup"), "loss after upgrade")
                input_test("afterupgrade")
            elif mode in SPLIT_CASES:
                if mode == "no-quic":
                    time.sleep(7)
                    if log_count("h", "sending video on") or active_backup():
                        raise RuntimeError("UDP relay used without mutual consent")
                else:
                    until(lambda: log_count("h", "sending video on QUIC relay"), "QUIC relay only", 45)
                    if mode == "no-backup":
                        time.sleep(2)
                        if any(log_count(r, "encrypted control backup armed") for r in ("h", "v")):
                            raise RuntimeError("Backup used without mutual consent")
                    else:
                        until(active_backup, "backup without adaptive routing", 15)
                        if log_count("v", "checking direct path") or log_count("v", "mapping:"):
                            raise RuntimeError("Unexpected adaptive probes")
                input_test("separate")
            elif mode in QUIC_MODES:
                if mode == "quic-busy":
                    time.sleep(9)
                    if log_count("h", "sending video on"):
                        raise RuntimeError("Selected a blocked secondary path")
                    input_test("primaryonly")
                else:
                    until(lambda: log_count("h", "sending video on QUIC relay") and active_backup(),
                          "authenticated QUIC relay and control copy", 50)
                    input_test("viaudp")
                    prior = log_count("v", "video returned to primary")
                    shell("s", "ip6tables -I INPUT -p udp --dport 21117 -j DROP", root=True)
                    until(lambda: log_count("v", "video returned to primary") > prior,
                          "QUIC relay failure to TCP", 10)
                    input_test("viatcp")
            elif mode == "active" or mode in CLOCK_MODES:
                active_test(mode, congestion)
            elif mode in {"video", "traffic"}:
                until(lambda: log_count("h", "sending video on QUIC/IPv6"), "video promotion")
                input_test("video")
                if mode == "traffic":
                    measure_traffic()
                    if not log_count("v", "encrypted control backup armed"):
                        raise RuntimeError("Backup missing")
                elif any(log_count(x, "encrypted control backup armed") for x in ("h", "v")):
                    raise RuntimeError("Unexpected control backup")
                if any(log_count(x, "video returned to primary") for x in ("h", "v")):
                    raise RuntimeError("Unexpected fallback")
                input_test("stillactive")
            else:
                if mode in NAT_CASES:
                    label = "QUIC/IPv4"
                    mapping = {"nat4": "Same v4=1", "mapping": "PortChanged v4=4",
                               "sequential": "PortChanged v4=4", "sequence-relay": "PortChanged v4=4",
                               "no-secondary": "Unknown v4=2", "multi-exit": "ExitChanged v4=4"}[mode]
                    for role in ("v", "h"):
                        until(lambda: log_count(role, "MP2 attempt=1 mapping=" + mapping),
                              "first signed sample " + role + " " + mapping)
                else:
                    label = {"ipv6": "QUIC/IPv6", "slow": "QUIC/IPv6",
                             "relay": "alternative TLS relay"}[mode]
                def promoted(count):
                    return (log_count("h", "sending video on " + label) >= count and
                            log_count("v", "encrypted control backup armed") >= count)
                if mode == "sequence-relay":
                    until(lambda: log_count("h", "sending video on QUIC relay") and active_backup(),
                          "encrypted UDP relay before prediction")
                    input_test("beforepredict")
                until(lambda: promoted(1), label, 14 if mode == "slow" else 65)
                if mode == "sequence-relay":
                    until(lambda: log_count("v", "encrypted control backup armed") >= 2,
                          "new control copy after port prediction")
                if mode == "sequence-relay" and log_count("v", "video returned to primary"):
                    raise RuntimeError("Unexpected fallback during predictive upgrade")
                if mode in SEQUENCE_CASES:
                    for role in ("h", "v"):
                        if not log_count(role, "authenticated QUIC/IPv4 attempt=2 "):
                            raise RuntimeError("Expected predictive second attempt")
                    print("PASS both port-dependent gateways, increments 1 and 2", flush=True)
                input_test("firstpath")
                if mode == "ipv6":
                    until(active_backup, "direct and backup before outage", 40)
                    prior = log_count("v", "video returned to primary")
                    block_direct(True)
                    until(lambda: log_count("v", "video returned to primary") > prior, "fallback")
                    input_test("fallback")
                    next_arm = log_count("v", "encrypted control backup armed") + 1
                    block_direct(False)
                    until(lambda: promoted(next_arm) and active_backup(), "re-promotion", 55)
                shell("s", "pkill -x hbbr")
                until(lambda: log_count("v", "continuing on authenticated backup"), "relay loss")
                input_test("survived")
        if mode in SEQUENCE_CASES:
            for router in ("a", "b"):
                rules = shell(router, "iptables -t nat -L SEQUENTIAL -nxv", root=True).splitlines()
                hits = [int(line.split()[0]) for line in rules[2:]]
                if len(hits) != 129 or hits[-1] or not (1 if mode in FIRST_CASES else 3) <= sum(hits) <= 128 or max(hits) > 1:
                    raise RuntimeError("Invalid NAT mapping budget")
                print(f"PASS gateway {router} distinct mappings={sum(hits)}", flush=True)
        if log_count("h", "Failed to create encoder:"):
            raise RuntimeError("Encoder initialization failed during the run")
        if log_count("v", first) != 1:
            raise RuntimeError("Session was replaced")
        for role in ("v", "h"):
            if log_count(role, "http://rdmp.invalid"):
                raise RuntimeError("Unexpected implicit HTTP endpoint")
        print("PASS", mode, "same session", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("client", type=Path)
    parser.add_argument("server", type=Path)
    modes = ["ipv6", "nat4", "mapping", "no-secondary", "multi-exit", "relay", "force", "webrtc", "slow", "h-off", "v-off", "disabled", "video", "traffic"]
    modes += sorted(QUIC_MODES) + sorted(SEQUENCE_CASES | V6_ROUTES) + ["late"]
    parser.add_argument("--mode", choices=modes + sorted(RELAY_LOAD) + ["active", "queue", "stress", "all"], default="all")
    parser.add_argument("--frames", choices=["Y", "N"], default="Y")
    parser.add_argument("--congestion", choices=["bbr", "cubic"])
    parser.add_argument("--condition", choices=PROFILES, default="standard")
    parser.add_argument("--viewer", type=Path, help="Use another viewer bundle for interop runs")
    parser.add_argument("--motion-60", action="store_true",
                        help="Drive the isolated queue workload at 60 Hz and meter both X11 displays")
    parser.add_argument("--input-timing", action="store_true", help="Time synthetic input on the two test X11 displays")
    parser.add_argument("--first-frame-only", action="store_true", help="Stop at the initial desktop frame")
    parser.add_argument("--sample", choices=["defaults", "recommended", "isolated"],
                        help="Check a usable first route without requiring a specific winner")
    args = parser.parse_args()
    if args.sample:
        mode = "v6-load" if args.sample == "isolated" else "v6-parallel"
        if args.mode != mode or args.input_timing or args.viewer or args.first_frame_only:
            parser.error(f"Sample {args.sample} requires --mode {mode}, matching peers and no other timing mode")
    if args.first_frame_only and (args.mode not in RELAY_LOAD or args.input_timing or args.viewer):
        parser.error("First-frame check requires tcp-load or quic-load and matching clients only")
    MOTION_60 = args.motion_60
    if MOTION_60 and (args.mode != "queue" or args.first_frame_only or args.sample):
        parser.error("Use --motion-60 with --mode queue")
    INPUT_TIMING = args.input_timing
    if INPUT_TIMING and args.mode not in CLOCK_MODES:
        parser.error("Use input timing with queue, stress, v6-load, quic-load or tcp-load")
    FRAME_MODE = args.frames
    if not args.sample and args.condition != "standard" and args.mode not in CLOCK_MODES:
        parser.error("Use queue, stress, v6-load, quic-load or tcp-load for impaired network comparisons")
    print(f"PROFILE cc={args.congestion or 'default'} condition={args.condition} frames={FRAME_MODE}", flush=True)
    viewer = args.viewer.resolve(strict=True) if args.viewer else None
    client = args.client.resolve(strict=True)
    service = args.server.resolve(strict=True)
    for name in [client / "rustdeskrev", (viewer or client) / "rustdeskrev",
                 service / "bin/hbbs", service / "bin/hbbr"]:
        if not name.is_file() or name.is_symlink():
            parser.error(f"Expected a release binary at {name}")
    docker("image", "inspect", IMAGE)
    for mode in (modes if args.mode == "all" else [args.mode]):
        scenario(client, service, mode, args.congestion, args.condition, viewer, args.first_frame_only, args.sample)
