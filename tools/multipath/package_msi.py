"""Build the upstream x64 Windows Installer project.
Example: python -B tools/multipath/package_msi.py payload dist --wix-dir C:/tools/wix --actions build/CustomActions.dll
"""
import argparse
import os
import re
import shutil
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path
from release_payload import validate, windows_build_date

ROOT = Path(__file__).resolve().parents[2]
APP = "RustDeskRev"
VERSION = (Path(__file__).resolve().parents[2] / "PRODUCT_VERSION").read_text().strip()


def servicing_version(version):
    # MSI compares only three fields. Reserve the 1.x range for MP previews.
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise ValueError("Invalid RustDeskRev version")
    major, minor, patch = map(int, version.split("."))
    if not (1 <= major <= 254 and minor <= 255 and patch <= 65535):
        raise ValueError("Version cannot be represented by Windows Installer")
    return f"{major+1}.{minor}.{patch}"

UPGRADE = uuid.uuid5(uuid.NAMESPACE_DNS, "windows.x64.rev.rustdesk.nekoarc.top")


def build(payload, output, wix, actions):
    validate(payload, "windows")
    stamp = windows_build_date(payload)
    output.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory() as temp:
        work = Path(temp)
        project = work / "msi"
        shutil.copytree(ROOT / "res/msi", project,
                        ignore=shutil.ignore_patterns("bin", "obj", ".vs", "packages"))
        shutil.copyfile(ROOT / "res/icon.ico", work / "icon.ico")
        # Keep the existing product family and monotonically increasing MSI version.
        subprocess.run([sys.executable, "-B", "preprocess.py", "-d", str(payload),
                        "--app-name", APP, "--manufacturer", APP,
                        "--version", servicing_version(VERSION), "--revision-version", "0",
                        "--build-date", stamp, "--upgrade-code", str(UPGRADE)],
                       cwd=project, check=True, env=dict(os.environ, PYTHONUTF8="1"))
        package = project / "Package"
        cmd = ["dotnet", str(wix / "wix/tools/net6.0/any/wix.dll"), "build",
               "-arch", "x64", "-culture", "en-US", "-d",
               "CustomActions.TargetDir=" + actions.parent.as_posix() + "/",
               "-d", "CustomActions.TargetName=" + actions.stem]
        for name in ("Firewall", "UI", "Util", "Netfx"):
            ext = "WixToolset." + name + ".wixext"
            cmd.extend(["-ext", str(wix / ext.lower() / "wixext4" / (ext + ".dll"))])
        for lang in sorted(package.glob("Language/*.wxl")):
            cmd.extend(["-loc", str(lang)])
        cmd += [str(p) for p in sorted(package.rglob("*.wxs"))]
        target = f"rustdeskrev-{VERSION}-x86_64.msi"
        subprocess.run(cmd + ["-o", target], cwd=package, check=True)
        shutil.copyfile(package / target, output / target)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("payload", type=Path)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--wix-dir", type=Path, required=True)
    parser.add_argument("--actions", type=Path, required=True)
    args = parser.parse_args()
    build(args.payload.resolve(), args.dist.resolve(), args.wix_dir.resolve(), args.actions.resolve())
