"""Prepare the pinned decoder in an isolated build tree. Run python tools/release/prepare_hwcodec.py /path/to/hwcodec."""
import shutil
import subprocess
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[2]
dest = root / ".cache" / "hwcodec-output"
config = root / ".cargo" / "config.toml"
source = Path(sys.argv[1]).resolve()
if "rustdesk-org/hwcodec#ec38ebaf2454269d4c5668a57e3813c6e5541be7" not in (root / "Cargo.lock").read_text():
    raise SystemExit("Check the decoder patch against the new lockfile")
if dest.exists():
    raise SystemExit("Use a fresh build directory")
shutil.copytree(source, dest, ignore=shutil.ignore_patterns(".git", "target", ".cargo-checksum.json"))
# Cargo vendor excludes the standalone Windows example crates.
manifest = dest / "Cargo.toml"
text = manifest.read_text(encoding="utf-8")
if not (dest / "dev/capture/Cargo.toml").exists():
    manifest.write_text(text.partition('''[target.'cfg(target_os="windows")'.dev-dependencies.capture]''')[0], encoding="utf-8")
patch = Path(__file__).with_name("hwcodec-output.patch").read_text(encoding="utf-8")
subprocess.run(["git", "apply", "--no-index", "--ignore-space-change", "-"],
               input=patch.replace("\n\n", "\n \n").encode(), cwd=dest, check=True)
config.write_text('paths = [".cache/hwcodec-output"]\n' + config.read_text(encoding="utf-8"), encoding="utf-8")
