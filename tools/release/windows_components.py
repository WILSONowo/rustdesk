"""Build x64 bundled features in a VS developer shell. Run python tools/release/windows_components.py inputs payload."""
from pathlib import Path
import hashlib
import subprocess as sp
import sys
from zipfile import ZipFile

root = Path(sys.argv[1]).resolve()
payload = Path(sys.argv[2]).resolve()
payload.mkdir(exist_ok=True, parents=True)
source = root / "upstream-topmost"
rev = "ecd8d6a139eee76845ea66423fb739af450fda90"
if (sp.check_output(["git", "rev-parse", "HEAD"], cwd=source).decode().strip() != rev or
        sp.check_output(["git", "status", "--porcelain"], cwd=source)):
    raise SystemExit("Use a clean RustDeskTempTopMostWindow checkout at " + rev)
src = source / "WindowInjection"
objects = [src / (name + ".cpp") for name in ("dllmain", "img", "bitmap_loader", "pch")]
flags = "/nologo /MT /O2 /EHsc /LD /DUNICODE /D_UNICODE /DNDEBUG /DWINDOWINJECTION_EXPORTS /D_WINDOWS /D_USRDLL"
sp.run(["cl.exe", *flags.split(), *objects, "/link", "/OUT:" + str(payload / "WindowInjection.dll"),
        "/Brepro", "user32.lib", "gdi32.lib", "shell32.lib", "ole32.lib", "advapi32.lib"], check=True, cwd=root)

for name, expected in [
    ("printer_driver_adapter", "e90e5d52c8807b4c6293c78a52479338715e0bf396b1b34802777b8c452e6781"),
    ("rustdesk_printer_driver_v4-1.4", "c4cf4d3b48c4d9079b243edc43bb1db03b076282bc259c9f49883e9db20fa8b5"),
]:
    archive = root / (name + ".zip")
    if hashlib.sha256(archive.read_bytes()).hexdigest() != expected:
        raise SystemExit("Invalid archive " + name)
    with ZipFile(archive) as z:
        for key in z.namelist():
            if key.endswith("/"):
                continue
            path = payload / key.replace("rustdesk_printer_driver_v4-1.4/", "drivers/RustDeskPrinterDriver/")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(z.read(key))
