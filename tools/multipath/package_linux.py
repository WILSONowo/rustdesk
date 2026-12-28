#!/usr/bin/env python3
"""Build the three RustDeskRev x86_64 Linux packages from a fresh Flutter bundle.
Example: python3 package_linux.py ./bundle ./runtime-x86_64 ./release
Build inside a disposable Debian 12 container with dpkg, rpm, desktop-file-utils
and squashfs-tools. Supply the verified AppImage type-2 runtime, never a URL.
"""
import argparse
import hashlib
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
from release_payload import validate

ROOT = Path(__file__).resolve().parents[2]
VERSION = (ROOT / "PRODUCT_VERSION").read_text().strip()
if not re.fullmatch(r"\d+\.\d+\.\d+", VERSION):
    raise ValueError("Invalid RustDeskRev version")
STEM = f'rustdeskrev-{VERSION}-x86_64'
RELEASE = 3
# Epoch 1 supersedes the 1.5.x previews while retaining the product version.
RUNTIME_SHA256 = '617aa77314d57c8b8e4fae9c3f0b35af7b30d5529cb69e98f64f92510ed98a46'
DESKTOP = """[Desktop Entry]
Name=RustDeskRev
GenericName=Remote Desktop
GenericName[zh_CN]=远程桌面
Exec=rustdeskrev %u
Icon=rustdeskrev
Type=Application
Terminal=false
Categories=Network;RemoteAccess;
StartupWMClass=Rustdeskrev
MimeType=x-scheme-handler/rustdeskrev;
"""
UNIT = (ROOT / 'res/rustdesk.service').read_text(encoding='utf-8').replace(
    'RustDesk', 'RustDeskRev').replace('rustdesk', 'rustdeskrev')


def run(*cmd):
    subprocess.run(cmd, check=True)


def write(path, data, mode=0o644):
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(data, encoding='utf-8')
    path.chmod(mode)


def layout(root, src):
    validate(src, 'linux')
    if not (src / 'rustdeskrev').is_file() or not (src / 'lib/librustdesk.so').is_file():
        raise ValueError('Expected a RustDeskRev release bundle')
    for p in src.rglob('*'):
        if p.is_symlink() or not (p.is_dir() or p.is_file()):
            raise ValueError(f'Unexpected bundle entry {p}')
        if p.is_file() and p.relative_to(src).parts[0] not in ('data', 'lib', 'LICENSE', 'rustdeskrev'):
            raise ValueError(f'Unexpected file {p.name}')
    app = root / 'usr/share/rustdeskrev'
    shutil.copytree(src, app)
    shutil.copyfile(ROOT / 'LICENCE', app / 'LICENSE')
    for p in [app, *app.rglob('*')]:
        p.chmod(0o755 if p.is_dir() or p == app / 'rustdeskrev' else 0o644)
    bindir = root / 'usr/bin'
    bindir.mkdir(parents=True)
    (bindir / 'rustdeskrev').symlink_to('../share/rustdeskrev/rustdeskrev')
    desktop = root / 'usr/share/applications/rustdeskrev.desktop'
    write(desktop, DESKTOP)
    run('desktop-file-validate', desktop)
    icon = root / 'usr/share/icons/hicolor/128x128/apps/rustdeskrev.png'
    icon.parent.mkdir(parents=True)
    shutil.copyfile(ROOT / 'res/128x128.png', icon)
    return desktop, icon


def app_image(root, dest, runtime, icon, desktop):
    data = runtime.read_bytes()
    if hashlib.sha256(data).hexdigest() != RUNTIME_SHA256:
        raise ValueError('Unverified AppImage runtime')
    shutil.copyfile(desktop, root / desktop.name)
    shutil.copyfile(icon, root / icon.name)
    (root / '.DirIcon').symlink_to(icon.name)
    write(root / 'AppRun', """#!/bin/sh
set -eu
APPDIR=$(CDPATH='' cd -- "$(dirname -- "$0")" && pwd -P)
export APPDIR
export PATH="$APPDIR/usr/bin:$PATH"
export XDG_DATA_DIRS="$APPDIR/usr/share:${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"
exec "$APPDIR/usr/share/rustdeskrev/rustdeskrev" "$@"
""", 0o755)
    sq = root.parent / 'image.squashfs'
    run('mksquashfs', root, sq, '-all-root', '-noappend', '-no-progress',
        '-processors', '3', '-comp', 'zstd', '-Xcompression-level', '13')
    with dest.open('xb') as f, sq.open('rb') as fs:
        f.write(data)
        shutil.copyfileobj(fs, f)
    dest.chmod(0o755)


def deb(root, dest):
    write(root / 'DEBIAN/control', f"""Package: rustdeskrev
Version: 1:{VERSION}-{RELEASE}
Section: net
Priority: optional
Architecture: amd64
Maintainer: RustDeskRev maintainers <rustdeskrev@localhost>
Depends: libc6 (>= 2.36), libgtk-3-0t64 | libgtk-3-0, libxcb-randr0, libxdo3 | libxdo4, libxfixes3, libxtst6, libxcb-shape0, libxcb-shm0, libxcb-xfixes0, libasound2t64 | libasound2, libsystemd0, libva2, libva-drm2, libva-x11-2, libpulse0, libgstreamer-plugins-base1.0-0, libdrm2, libxkbcommon0, libstdc++6
Recommends: xdg-utils, gstreamer1.0-pipewire
Description: RustDeskRev remote desktop with authenticated adaptive routes
 A separately installed desktop client for self-hosted servers.
""")
    # Follow res/DEBIAN with a package-owned unit and launcher. Do not touch
    # the stock application's legacy Sciter files or user/system overrides.
    write(root / 'DEBIAN/preinst', """#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
    case "$1" in
        install|upgrade) systemctl stop rustdeskrev.service || true ;;
    esac
fi
""", 0o755)
    write(root / 'DEBIAN/postinst', """#!/bin/sh
set -e
if [ "$1" = configure ] && [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    systemctl enable rustdeskrev.service
    systemctl start rustdeskrev.service
fi
""", 0o755)
    write(root / 'DEBIAN/prerm', """#!/bin/sh
set -e
if [ -d /run/systemd/system ]; then
    case "$1" in
        remove|upgrade)
            systemctl stop rustdeskrev.service || true
            systemctl disable rustdeskrev.service || true
            ;;
    esac
fi
""", 0o755)
    write(root / 'DEBIAN/postrm', """#!/bin/sh
if [ -d /run/systemd/system ]; then systemctl daemon-reload || true; fi
""", 0o755)
    run('dpkg-deb', '-Zxz', '-z4', '--threads-max=3', '--root-owner-group', '--build', root, dest)


def rpm(root, dest):
    work = root.parent / 'rpmbuild'
    work.mkdir()
    spec = work / 'rustdeskrev.spec'
    # Only this launcher can load the libraries in our private RUNPATH.
    # Do not let RPM solve another application's dependencies with them.
    private = sorted(p.name for p in (root / 'usr/share/rustdeskrev/lib').glob('*.so'))
    if not private or any(not re.fullmatch(r'[A-Za-z0-9_]+[.]so', name) for name in private):
        raise ValueError('Unexpected plugin names')
    match = '^(' + '|'.join(name.replace('.', '[.]') for name in private) + ')[(]'
    write(spec, f"""Name: rustdeskrev
Epoch: 1
Version: {VERSION}
Release: {RELEASE}
%global __provides_exclude_from ^/usr/share/rustdeskrev/lib/.*$
%global __requires_exclude {match}
Summary: RustDeskRev remote desktop with authenticated adaptive routes
License: AGPL-3.0-only
BuildArch: x86_64
Requires: libxdo.so.3()(64bit)
%description
A separately installed RustDeskRev client for self-hosted servers.
%install
mkdir -p "%{{buildroot}}"
cp -a "{root}/usr" "%{{buildroot}}/"
%pre
if [ "$1" = 2 ] && [ -d /run/systemd/system ]; then systemctl stop rustdeskrev.service || :; fi
%post
if [ -d /run/systemd/system ]; then
    systemctl daemon-reload
    systemctl enable rustdeskrev.service
    systemctl start rustdeskrev.service
fi
%preun
if [ "$1" = 0 ] && [ -d /run/systemd/system ]; then
    systemctl stop rustdeskrev.service || :
    systemctl disable rustdeskrev.service || :
fi
%postun
if [ -d /run/systemd/system ]; then systemctl daemon-reload || :; fi
%files
/usr/share/rustdeskrev
/usr/bin/rustdeskrev
/usr/share/applications/rustdeskrev.desktop
/usr/share/icons/hicolor/128x128/apps/rustdeskrev.png
/usr/lib/systemd/system/rustdeskrev.service
""")
    run('rpmbuild', '-bb', '--define', f'_topdir {work}', '--define', '_build_id_links none',
        '--define', '__os_install_post %{nil}', '--define', '_binary_payload w5.xzdio', spec)
    package, = list((work / 'RPMS/x86_64').glob('rustdeskrev-*.rpm'))
    for query in ['--provides', '--requires']:
        tags = subprocess.check_output(['rpm', '-qp', query, package], text=True).splitlines()
        if any(re.match(match, t) for t in tags):
            raise RuntimeError(f'Private plugin in public RPM metadata ({query})')
        if query == '--requires' and not any(t.startswith('libgtk-3.so.') for t in tags):
            raise RuntimeError('Missing dynamic dependencies')
    shutil.copyfile(package, dest)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('bundle', type=Path)
    parser.add_argument('runtime', type=Path)
    parser.add_argument('out', type=Path)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    products = [args.out / f'{STEM}.{ext}' for ext in ('AppImage', 'deb', 'rpm')]
    if any(p.exists() for p in products):
        parser.error('Choose a clean output directory')
    os.umask(0o022)
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        root = base / 'root'
        desktop, icon = layout(root, args.bundle)
        image = base / 'RustDeskRev.AppDir'
        shutil.copytree(root, image, symlinks=True)
        app_image(image, products[0], args.runtime, icon, desktop)
        write(root / 'usr/lib/systemd/system/rustdeskrev.service', UNIT)
        rpm(root, products[2])
        deb(root, products[1])


if __name__ == '__main__':
    main()
