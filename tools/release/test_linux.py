"""Exercise Linux migration in an isolated container without systemd.
Example: python3 tools/release/test_linux.py /tmp/rustdeskrev-migrate
"""
import hashlib
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import tomllib


def snapshot(folder):
    return {f.relative_to(folder): hashlib.sha256(f.read_bytes()).digest()
            for f in folder.rglob("*") if f.is_file()}


if __name__ == "__main__":
    if Path("/run/systemd/system").exists():
        sys.exit("Run only inside the isolated test container")
    binary = Path(sys.argv[1]).resolve(strict=True)
    with tempfile.TemporaryDirectory() as work:
        base = Path(work)
        env = {"XDG_CONFIG_HOME": work, "HOME": work, "PATH": "/usr/bin:/bin"}
        old, new = base / "rustdesk", base / "rustdeskrev"
        old.mkdir()
        new.mkdir()
        (new / "RustDeskRev2.toml").write_text("[options]\nkey='lab-only'\n")
        (old / "RustDesk.toml").write_text("enc_id='opaque'\npassword='opaque-pin'\nkey_pair=[[" +
              "1,"*64 + "],[" + "2,"*32 + "]]\n")
        (old / "RustDesk2.toml").write_text("[options]\ncustom-rendezvous-server='primary.invalid'\n"
                  "key='opaque-key'\nrelay-server=''\ndisable-udp='Y'\n")
        (old / "RustDesk_local.toml").write_text("fav=['synthetic']\n")
        before, trial = snapshot(old), snapshot(new)
        for arg, ok in [("--dry-run", True), ("--apply", True), ("--apply", False),
                        ("--rollback", True), ("--rollback", False)]:
            r = subprocess.run([binary, arg], env=env, cwd=base, capture_output=True)
            assert (r.returncode == 0) == ok, (arg, r.stderr)
            assert b"opaque" not in r.stdout + r.stderr
            assert snapshot(old) == before
            if arg == "--apply":
                options = tomllib.loads((new / "RustDeskRev2.toml").read_text())["options"]
                assert options["custom-rendezvous-server"] == "primary.invalid"
                assert options["relay-server"] == "" and options["disable-udp"] == "Y"
                assert options["allow-adaptive-video"] == "Y"
                assert (old / "RustDesk.toml").read_bytes() == (new / "RustDeskRev.toml").read_bytes()
            else:
                assert snapshot(new) == trial
        print("Linux CLI dry run, migration, replay block, rollback and duplicate rollback passed")
