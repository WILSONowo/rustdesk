"""Build a local Setup or a one-time migration EXE using the Go toolchain and MSVC SDK.
Example: python -B tools/release/package.py build/payload dist --migration
"""
import argparse
import hashlib
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from zipfile import ZipFile, ZIP_DEFLATED

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE.parent / "multipath"))
from release_payload import validate, windows_build_date

VERSION = (ROOT / "PRODUCT_VERSION").read_text()
if not re.fullmatch(r"\d+\.\d+\.\d+", VERSION):
    raise ValueError("Expected plain product version")
if f"version: {VERSION}+" not in (ROOT / "flutter/pubspec.yaml").read_text(encoding="utf-8"):
    raise ValueError("Flutter and native product versions differ")

def build(release, dest, migration):
    validate(release, "windows")
    build_date = windows_build_date(release)
    label = "Migration" if migration else "Setup"
    dest.mkdir(exist_ok=True, parents=True)
    exe = dest / f"RustDeskRev-{label}.exe"
    if exe.exists():
        raise FileExistsError(exe)
    env = {**os.environ, "GOARCH": "amd64", "GOOS": "windows", "CGO_ENABLED": "0", "GOWORK": "off"}
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        for pattern in ("*.go", "go.mod", "go.sum", "setup.manifest"):
            for src in HERE.glob(pattern):
                shutil.copyfile(src, work / src.name)
        shutil.copyfile(ROOT / "res/icon.ico", work / "icon.ico")
        (work / "embedded").mkdir()
        package = work / "embedded/payload.zip"
        with ZipFile(package, 'x', ZIP_DEFLATED, compresslevel=9) as z:
            for src in sorted(release.rglob("*")):
                if src.is_file():
                    z.write(src, "app/" + src.relative_to(release).as_posix())
        sha = hashlib.sha256(package.read_bytes()).hexdigest()
        num = VERSION.replace(".", ",") + ",0"
        (work / "app.rc").write_text(f'''
1 ICON "icon.ico"
1 24 "setup.manifest"
1 VERSIONINFO
 FILEVERSION {num}
 PRODUCTVERSION {num}
 FILEOS 0x40004L
 FILETYPE 1
BEGIN
 BLOCK "StringFileInfo"
 BEGIN
  BLOCK "040904b0"
  BEGIN
   VALUE "CompanyName", "RustDeskRev\\0"
   VALUE "FileDescription", "RustDeskRev {label}\\0"
   VALUE "FileVersion", "{VERSION}\\0"
   VALUE "ProductName", "RustDeskRev\\0"
   VALUE "ProductVersion", "{VERSION}\\0"
   VALUE "OriginalFilename", "{exe.name}\\0"
  END
 END
 BLOCK "VarFileInfo"
 BEGIN
  VALUE "Translation", 0x0409, 1200
 END
END
''', encoding="ascii")
        def run(*args):
            subprocess.run(args, env=env, cwd=work, check=True)
        run("rc.exe", "/nologo", "/foapp.res", "app.rc")
        run("cvtres.exe", "/nologo", "/machine:x64", "/out:app.obj", "app.res")
        # CVTRES emits absolute compiler symbols which the Go internal linker rejects.
        objcopy = ["objcopy"] if shutil.which("objcopy") else ["wsl.exe", "-d", "Ubuntu", "--exec", "objcopy"]
        run(*objcopy, "--strip-symbol=@comp.id", "--strip-symbol=@feat.00", "-R", ".debug$S", "app.obj", "app.syso")
        tags = ["-tags", "migration"] if migration else []
        run("go", "build", "-mod=readonly", "-trimpath", "-buildvcs=false", *tags,
            "-ldflags", f"-s -w -H=windowsgui -X main.version={VERSION} -X main.buildDate={build_date} -X main.expectedSHA={sha}",
            "-o", "app.exe", ".")
        run(str(work / "app.exe"), "--verify")
        shutil.copyfile(work / "app.exe", exe)
        print(f"{exe.name} verified archive SHA-256 {sha}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("payload", type=Path)
    parser.add_argument("dist", type=Path)
    parser.add_argument("--migration", action="store_true")
    args = parser.parse_args()
    build(args.payload.resolve(), args.dist.resolve(), args.migration)
