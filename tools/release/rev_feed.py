"""Sign a complete RustDeskRev release locally. Example:
python tools/release/rev_feed.py build dist/1.0.1 feed/1.0.1 --notes changes.txt
Use 'init' once on the Windows release machine. Keep the DPAPI key offline.
"""
import argparse
import base64
from datetime import datetime, timezone
import hashlib
import json
import os
from pathlib import Path
import re
import shutil

from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey

ROOT = Path(__file__).resolve().parents[2]
ORIGIN = "https://remote.neko-arc.top/api/rev/updates/"
CONTEXT = b"RustDesk update metadata v1\n"
KEY_ID = "rev-ed25519-1"


def key_path():
    return Path(os.environ["LOCALAPPDATA"]) / "RustDeskRev-Release" / "update-v1.dpapi"


def public(key):
    return base64.b64encode(key.public_key().public_bytes_raw()).decode()


def initialize():
    import win32crypt
    key = Ed25519PrivateKey.generate()
    path = key_path()
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("xb") as f:
        f.write(win32crypt.CryptProtectData(key.private_bytes_raw(), KEY_ID, None, None, None, 1))
    print(public(key))


def packages(v):
    return [
        ("windows", "x86_64", "exe", "RustDeskRev-Setup.exe"),
        ("windows", "x86_64", "msi", f"rustdeskrev-{v}-x86_64.msi"),
        ("windows", "x86_64", "zip", f"rustdeskrev-{v}-x86_64.zip"),
        ("android", "aarch64", "apk", f"rustdeskrev-{v}-aarch64-signed.apk"),
        *(("linux", "x86_64", ext.lower(), f"rustdeskrev-{v}-x86_64.{ext}")
          for ext in ("deb", "rpm", "AppImage")),
    ]


def build(src, out, notes):
    import win32api
    import win32crypt
    key = Ed25519PrivateKey.from_private_bytes(
        win32crypt.CryptUnprotectData(key_path().read_bytes(), None, None, None, 1)[1])
    if public(key) != (ROOT / "src/update_metadata/rev.pub").read_text().strip():
        raise ValueError("release key does not match the client")
    v = (ROOT / "PRODUCT_VERSION").read_text()
    if not re.fullmatch(r"(?:0|[1-9][0-9]{0,2})(?:\.(?:0|[1-9][0-9]{0,2})){2}", v):
        raise ValueError("expected a stable version")
    sums = {}
    for line in (src / "SHA256SUMS").read_text(encoding="utf8").splitlines():
        digest, name = line.split(maxsplit=1)
        name = name.removeprefix("*").removeprefix("./")
        if name in sums:
            raise ValueError("duplicate checksum")
        sums[name] = digest
    if "latest.json" in sums or (src / "latest.json").exists():
        raise ValueError("start with an unsealed release directory")
    changes = notes.read_text(encoding="utf8").strip()
    if not changes or len(changes.encode()) > 8192:
        raise ValueError("provide release notes of 1-8192 bytes")
    major, minor, patch = map(int, v.split("."))
    out.mkdir(parents=True, exist_ok=False)
    artifacts = []
    for platform, arch, fmt, name in packages(v):
        source = src / name
        if source.is_symlink() or not source.is_file():
            raise ValueError("missing or unsafe artifact: " + name)
        dest = out / name
        shutil.copyfile(source, dest)
        # The Setup filename is the same for every release.
        if fmt == "exe":
            info = win32api.GetFileVersionInfo(str(dest.resolve()), "\\")
            if (info["ProductVersionMS"], info["ProductVersionLS"]) != (
                major << 16 | minor, patch << 16
            ):
                raise ValueError("Setup version does not match PRODUCT_VERSION")
        with dest.open("rb") as f:
            digest = hashlib.file_digest(f, "sha256").hexdigest()
        size = dest.stat().st_size
        if not 0 < size <= 1024**3 or digest != sums.get(name):
            raise ValueError("invalid package or checksum: " + name)
        artifacts.append(dict(platform=platform, arch=arch, format=fmt, file_name=name,
                              size=size, sha256=digest, url=f"{ORIGIN}{v}/{name}"))
    manifest = dict(schema_version=1, app="rustdeskrev", package_id="rustdeskrev",
                    release_id=v, version=v, published_at=datetime.now(timezone.utc).isoformat(),
                    signature_key_id=KEY_ID, notes=changes, artifacts=artifacts)
    raw = json.dumps(manifest, separators=(",", ":"), ensure_ascii=False)
    signature = key.sign(CONTEXT + raw.encode())
    key.public_key().verify(signature, CONTEXT + raw.encode())
    envelope = dict(metadata=raw, signature=base64.b64encode(signature).decode())
    data = json.dumps(envelope, ensure_ascii=False).encode()
    if len(data) > 65536:
        raise ValueError("metadata too large")
    (out / "latest.json").write_bytes(data)
    # Publish the exact signed envelope with the same seven release assets.
    with (src / "latest.json").open("xb") as target:
        target.write(data)
    sums["latest.json"] = hashlib.sha256(data).hexdigest()
    (src / "SHA256SUMS").write_bytes("".join(
        f"{sums[name]}  {name}\n" for name in sorted(sums)).encode())
    print("Verified and signed", v, len(artifacts), "packages")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    commands = parser.add_subparsers(required=True, dest="command")
    commands.add_parser("init")
    cmd = commands.add_parser("build")
    cmd.add_argument("src", type=Path)
    cmd.add_argument("out", type=Path)
    cmd.add_argument("--notes", required=True, type=Path)
    args = parser.parse_args()
    if args.command == "init":
        initialize()
    else:
        build(args.src, args.out, args.notes)
