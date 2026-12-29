#!/usr/bin/env python3
"""Build the three RustDeskRev x86_64 Linux packages from a fresh Flutter bundle.
Example: python3 package_linux.py ./bundle ./runtime-x86_64 ./release \
    --drmtap third_party/libdrmtap/build-pkg/libdrmtap.so.0.6.5 \
    --base rustdesk-1.5.5-x86_64.AppImage
Build inside a disposable Debian 12 container with dpkg, rpm, desktop-file-utils
and squashfs-tools. Supply the verified AppImage type-2 runtime, never a URL.
"""
import argparse
import hashlib
import importlib.util
import os
import re
from pathlib import Path
import shutil
import subprocess
import tempfile
from release_payload import validate

ROOT = Path(__file__).resolve().parents[2]
spec = importlib.util.spec_from_file_location('rustdesk_build', ROOT / 'build.py')
build = importlib.util.module_from_spec(spec)
spec.loader.exec_module(build)
VERSION = (ROOT / "PRODUCT_VERSION").read_text().strip()
if not re.fullmatch(r"\d+\.\d+\.\d+", VERSION):
    raise ValueError("Invalid RustDeskRev version")
STEM = f'rustdeskrev-{VERSION}-x86_64'
RELEASE = 4
BASE_SHA256 = '9ba9e4f84956ddbe72199876d2b14380eadef4c604a0e6d203367c0a91a46df3'
BASE_OFFSET = 944632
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
StartupNotify=true
Categories=Network;RemoteAccess;GTK;
Keywords=internet;remote-control;p2p;rdp;remote-desktop;vnc;
Actions=new-window;
StartupWMClass=rustdeskrev

[Desktop Action new-window]
Name=Open a New Window
Name[zh_CN]=打开新窗口
Exec=rustdeskrev %u
"""
LINK = """[Desktop Entry]
Name=RustDeskRev
TryExec=rustdeskrev
Exec=rustdeskrev %u
Icon=rustdeskrev
Type=Application
Terminal=false
NoDisplay=true
StartupNotify=false
StartupWMClass=rustdeskrev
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


def check_abi(path):
    output = subprocess.check_output(['readelf', '-W', '--dyn-syms', path], text=True)
    if re.search(r'\bwl_proxy_marshal_flags\b', output):
        raise ValueError(f'{path.name} needs newer Wayland bindings, use the baseline scanner and headers')
    for kind, version in re.findall(r'@(GLIBC|GLIBCXX)_([\d.]+)', output):
        limit = (2, 27) if kind == 'GLIBC' else (3, 4, 25)
        if tuple(map(int, version.split('.'))) > limit:
            raise ValueError(f'{path.name} needs {kind}_{version}, rebuild on the Linux baseline')


def stage_drm(root, native, so):
    for marker in (build.DRMTAP_DLOPEN_MARKER, build.DRMTAP_WAKE_MARKER):
        if not build._carries_drmtap_marker(native, marker):
            raise ValueError(f'Missing DRM or wake support in {native.name}: {marker!r}')
    if so.is_symlink() or not re.fullmatch(r'libdrmtap\.so\.0\.\d+\.\d+', so.name):
        raise ValueError('Expected a versioned libdrmtap shared object')
    build.assert_so_satisfies_the_runtime_abi_gate(str(so))
    build._assert_so_has_no_helper(str(so))
    build._assert_so_has_egl(str(so))
    check_abi(so)
    dynamic = subprocess.check_output(['readelf', '-d', so], text=True)
    if '[libdrmtap.so.0]' not in dynamic or 'RPATH' in dynamic or 'RUNPATH' in dynamic:
        raise ValueError('Unexpected libdrmtap SONAME or library search path')
    link = root / build.DRMTAP_DLOPEN_MARKER.decode().lstrip('/')
    link.parent.mkdir(parents=True)
    shutil.copyfile(so, link.parent / so.name)
    link.symlink_to(so.name)
    license_file = so.parent.parent / 'LICENSE'
    license_bytes = license_file.read_bytes().replace(b'\r\n', b'\n')
    if hashlib.sha256(license_bytes).hexdigest() != 'a6db0e06dbfbfcd2f0875c5790cccbf7cd20b7b4fef7947086926f127cde0052':
        raise ValueError('Unexpected libdrmtap license')
    write(root / 'usr/share/doc/rustdeskrev/libdrmtap.LICENSE', license_bytes.decode())


def layout(root, src, so):
    validate(src, 'linux')
    if not (src / 'rustdeskrev').is_file() or not (src / 'lib/librustdesk.so').is_file():
        raise ValueError('Expected a RustDeskRev release bundle')
    for p in src.rglob('*'):
        if p.is_symlink() or not (p.is_dir() or p.is_file()):
            raise ValueError(f'Unexpected bundle entry {p}')
        if p.is_file() and p.relative_to(src).parts[0] not in ('data', 'lib', 'LICENSE', 'rustdeskrev'):
            raise ValueError(f'Unexpected file {p.name}')
    for elf in [src / 'rustdeskrev', *(src / 'lib').glob('*.so')]:
        check_abi(elf)
    stage_drm(root, src / 'lib/librustdesk.so', so)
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
    link = desktop.with_name('rustdeskrev-link.desktop')
    write(link, LINK)
    run('desktop-file-validate', link)
    for size in ('32x32', '64x64', '128x128', '256x256', 'scalable'):
        filename = {'256x256': '128x128@2x.png', 'scalable': 'scalable.svg'}.get(size, size + '.png')
        icon = root / f'usr/share/icons/hicolor/{size}/apps' / ('rustdeskrev' + Path(filename).suffix)
        icon.parent.mkdir(parents=True)
        shutil.copyfile(ROOT / 'res' / filename, icon)
    return desktop, root / 'usr/share/icons/hicolor/scalable/apps/rustdeskrev.svg'


def set_appimage_interpreter(root):
    # AppRun selects runtime/default or runtime/compat as the working directory.
    # An absolute interpreter mixes the host loader with the bundled libc on old hosts.
    exe = root / 'usr/share/rustdeskrev/rustdeskrev'
    interp = root.parent / 'interp'
    run('objcopy', '--dump-section', f'.interp={interp}', exe)
    if interp.read_bytes() != b'/lib64/ld-linux-x86-64.so.2\0':
        raise ValueError('Unexpected Linux program interpreter')
    interp.write_bytes(b'lib64/ld-linux-x86-64.so.2\0')
    run('objcopy', '--update-section', f'.interp={interp}', exe)


def app_image(payload, dest, runtime, icon, desktop, base):
    data = runtime.read_bytes()
    if hashlib.sha256(data).hexdigest() != RUNTIME_SHA256:
        raise ValueError('Unverified AppImage runtime')
    # Take only the pinned Ubuntu runtime, launcher and its relocatable caches.
    # Never execute the input image, ship the stock client or inherit its DRM library.
    with base.open('rb') as f:
        if hashlib.file_digest(f, 'sha256').hexdigest() != BASE_SHA256:
            raise ValueError('Unverified AppImage dependency base')
    root = payload.parent / 'RustDeskRev.AppDir'
    run('unsquashfs', '-processors', '2', '-no-progress', '-offset', str(BASE_OFFSET),
        '-d', root, '-excludes', base, '.DirIcon', '.bundle.yml', 'rustdesk.desktop',
        'rustdesk.svg', 'usr/share/rustdesk', 'usr/lib/rustdesk',
        'usr/share/icons/hicolor/*/apps/rustdesk.*')
    env = root / 'AppRun.env'
    lines = env.read_text().splitlines()
    for i, line in enumerate(lines):
        if line.startswith('APPIMAGE_UUID='):
            lines[i] = 'APPIMAGE_UUID=RustDeskRev'
        elif line.startswith(('PATH=', 'APPDIR_EXEC_PATH=', 'APPDIR_LIBRARY_PATH=')):
            lines[i] = line.replace('/rustdesk', '/rustdeskrev')
            if line.startswith('APPDIR_LIBRARY_PATH='):
                lines[i] += ':$APPDIR/usr/lib/rustdeskrev'
    if 'APPDIR_EXEC_PATH=$APPDIR/usr/share/rustdeskrev/rustdeskrev' not in lines:
        raise ValueError('Invalid AppRun entry point')
    write(env, '\n'.join(lines) + '\n')
    shutil.copytree(payload, root, symlinks=True, dirs_exist_ok=True)
    set_appimage_interpreter(root)
    shutil.copyfile(desktop, root / desktop.name)
    shutil.copyfile(icon, root / icon.name)
    (root / '.DirIcon').symlink_to(icon.name)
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
Depends: libc6 (>= 2.27), libgtk-3-0t64 | libgtk-3-0, libxcb-randr0, libxdo3 | libxdo4, libxfixes3, libxtst6, libxcb-shape0, libxcb-shm0, libxcb-xfixes0, libasound2t64 | libasound2, libsystemd0, curl, libva2, libva-drm2, libva-x11-2, libpulse0, libgstreamer-plugins-base1.0-0, gstreamer1.0-pipewire, libdrm2 (>= 2.4.101), libxkbcommon0, libstdc++6
Recommends: xdg-utils, libayatana-appindicator3-1, libegl1, libgles2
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
%global __provides_exclude_from ^/usr/(share/rustdeskrev/lib|lib/rustdeskrev)/.*$
%global __requires_exclude_from ^/usr/lib/rustdeskrev/.*$
%global __requires_exclude {match}
Summary: RustDeskRev remote desktop with authenticated adaptive routes
License: AGPL-3.0-only
BuildArch: x86_64
Requires: gtk3 libxcb libXfixes alsa-lib libva gstreamer1-plugins-base
Recommends: libayatana-appindicator-gtk3 libxdo libdrm.so.2()(64bit) libEGL.so.1()(64bit) libGLESv2.so.2()(64bit)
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
/usr/share/applications/rustdeskrev-link.desktop
/usr/share/icons/hicolor/*/apps/rustdeskrev.*
/usr/share/doc/rustdeskrev
/usr/lib/rustdeskrev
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
    parser.add_argument('--drmtap', type=Path, required=True)
    parser.add_argument('--base', type=Path, required=True)
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    products = [args.out / f'{STEM}.{ext}' for ext in ('AppImage', 'deb', 'rpm')]
    if any(p.exists() for p in products):
        parser.error('Choose a clean output directory')
    os.umask(0o022)
    with tempfile.TemporaryDirectory() as tmp:
        base = Path(tmp)
        root = base / 'root'
        desktop, icon = layout(root, args.bundle, args.drmtap)
        app_image(root, products[0], args.runtime, icon, desktop, args.base)
        write(root / 'usr/lib/systemd/system/rustdeskrev.service', UNIT)
        rpm(root, products[2])
        deb(root, products[1])


if __name__ == '__main__':
    main()
