#!/bin/bash
# Run the compiled RustDeskRev test executable with a disposable hbbs.
# Example in a Linux container with --network none and read-only build mounts:
#   bash test-local.sh /server/bin/hbbs /tests/librustdesk-0123456789abcdef
set -euo pipefail
[[ $# == 2 ]] || { echo "Provide hbbs and the native client test executable" >&2; exit 2; }
server=$(realpath "$1")
tests=$(realpath "$2")
[[ -x $server && -x $tests ]] || exit 2
# The server binds all interfaces. Require a loopback-only test namespace.
for i in /sys/class/net/*; do
    [[ "$i" = /sys/class/net/lo ]] || { echo "Run with --network none" >&2; exit 2; }
done
umask 077
work=$(mktemp -d /tmp/rdmp-test.XXXXXXXX)
cleanup() {
    if [[ -n ${pid:-} ]]; then
        kill "$pid" 2>/dev/null || true
        wait "$pid" 2>/dev/null || true
    fi
    rm -f -- "$work"/{id_ed25519,id_ed25519.pub,db_v2.sqlite3,db_v2.sqlite3-wal,db_v2.sqlite3-shm,hbbs.log}
    rmdir "$work" 2>/dev/null || true
}
trap cleanup EXIT
cd "$work"
export MP_RESEEK=Y MP_FRAME_STREAMS=Y MP_CONGESTION=bbr MP_PREDICTABLE_NAT=Y MP_SECONDARY_PROBE=Y RDMP_SECONDARY_TEST=1
export RDMP_TEST_PORT=26326 MP_RELAY_CANDIDATES=Y MP_BACKUP_CONTROL=Y
export DISABLE_UPDATE_CHECK=Y TEST_HBBS=no ALWAYS_USE_RELAY=N DISABLE_MULTIPATH=N
"$server" -p "$RDMP_TEST_PORT" -k _ -r 127.0.0.1:26327,127.0.0.1:26337 >hbbs.log 2>&1 &
pid=$!
# Key creation precedes database setup and listener binding. The directory
# is queried once per negotiation, so a premature connection silently falls
# back to the original single stream even if a later UDP probe succeeds.
ready=no
for _ in {1..60}; do
    kill -0 "$pid"
    if [[ -s id_ed25519.pub ]] &&
        [[ -n $(ss -Hnlt "sport = :$RDMP_TEST_PORT") ]] &&
        [[ -n $(ss -Hnlu "sport = :$RDMP_TEST_PORT") ]] &&
        [[ -n $(ss -Hnlu "sport = :$((RDMP_TEST_PORT - 1))") ]]; then
        ready=yes
        break
    fi
    sleep .1
done
[[ $ready = yes ]] || { echo "Local ID server listeners not ready" >&2; exit 1; }
RDMP_TEST_KEY=$(cat id_ed25519.pub)
export RDMP_TEST_KEY
if [[ ${RDMP_NAT_LAB:-0} == 1 ]]; then
    "$tests" multipath::lab::mapping_lab --exact --ignored --test-threads=1 --nocapture
elif [[ ${RDMP_NAT_LAB:-0} == 2 ]]; then
    "$tests" multipath::lab::predictable_lab --exact --ignored --test-threads=1 --nocapture
else
    "$tests" multipath --include-ignored --skip multipath::lab:: --test-threads=1 --nocapture
fi
