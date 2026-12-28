"""Build the upstream portable EXE. Run python -B tools/release/package.py build/payload dist."""
import argparse
import os
from pathlib import Path
import runpy
import shutil
import subprocess

ROOT = Path(__file__).resolve().parents[2]
PORTABLE = ROOT / "libs/portable"


def build(payload, dest):
    checks = runpy.run_path(str(ROOT / "tools/multipath/release_payload.py"))
    checks["validate"](payload, "windows")
    checks["windows_build_date"](payload)
    packer = runpy.run_path(str(PORTABLE / "generate.py"))
    files = packer["generate_md5_table"](str(payload), 6)
    packer["write_package_metadata"](files, str(PORTABLE), "RustDeskRev.exe")
    packer["write_app_metadata"](str(PORTABLE))
    for verb in ("test", "build"):
        subprocess.run(["cargo", verb, "--release", "--locked", "-p",
                        "rustdesk-portable-packer"], cwd=ROOT, check=True)
    target = ROOT / os.environ.get("CARGO_TARGET_DIR", "target")
    dest.mkdir(exist_ok=True, parents=True)
    shutil.copyfile(target / "release/rustdesk-portable-packer.exe",
                    dest / "RustDeskRev-Setup.exe")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("payload", type=Path)
    parser.add_argument("dist", type=Path)
    args = parser.parse_args()
    build(args.payload.resolve(), args.dist.resolve())
