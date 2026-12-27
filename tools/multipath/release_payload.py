"""Check RustDeskRev desktop staging directories before bundling.
Example: python3 release_payload.py windows ./release/RustDeskRev
"""
from pathlib import Path
from datetime import datetime, timezone
import argparse
import os
import stat


def windows_build_date(root):
    epoch = os.environ.get('SOURCE_DATE_EPOCH')
    if not epoch or not epoch.isascii() or not epoch.isdecimal():
        raise ValueError('Set SOURCE_DATE_EPOCH once before building and packaging Windows')
    stamp = datetime.fromtimestamp(int(epoch), timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    if stamp.encode('ascii') not in (Path(root) / 'librustdesk.dll').read_bytes():
        raise ValueError('SOURCE_DATE_EPOCH differs from the native Windows build')
    return stamp


def validate(root, system):
    root = Path(root)
    if system not in ('linux', 'windows') or not root.is_dir():
        raise ValueError('Invalid release directory or platform')
    windows = system == 'windows'
    required = {'RustDeskRev.exe', 'librustdesk.dll', 'data/app.so', 'LICENCE'} if windows else {
        'rustdeskrev', 'lib/librustdesk.so', 'lib/libapp.so'}
    expected = required | {'data/icudtl.dat'}
    if not windows:
        expected.add('LICENSE')
    manifests = {'AssetManifest.bin', 'AssetManifest.json', 'FontManifest.json',
                 'NOTICES.Z', 'version.json'}
    names = set()

    def check_link(path):
        info = path.lstat()
        if stat.S_ISLNK(info.st_mode) or getattr(info, 'st_file_attributes', 0) & 0x400:
            raise ValueError('Links or reparse points in release directory')

    def fail(error):
        raise error

    check_link(root)
    for folder, dirs, files in os.walk(root, onerror=fail):
        for name in dirs + files:
            path = Path(folder) / name
            check_link(path)
            if name.startswith('.') or '\\' in name or ':' in name or name.rstrip('. ') != name:
                raise ValueError('Invalid release path')
        for name in files:
            path = Path(folder) / name
            rel = path.relative_to(root)
            key = rel.as_posix()
            if key.casefold() in names or not path.is_file():
                raise ValueError('Duplicate or non-regular file')
            names.add(key.casefold())
            if key in expected:
                continue
            if windows and len(rel.parts) == 1 and rel.suffix == '.dll':
                continue
            if not windows and rel.parent == Path('lib') and rel.suffix == '.so':
                continue
            if rel.parts[:2] == ('data', 'flutter_assets'):
                if len(rel.parts) == 3 and name in manifests:
                    continue
                if rel.suffix in {'.png', '.svg', '.frag', '.otf', '.ttf'}:
                    continue
                if key == 'data/flutter_assets/packages/wakelock_plus/assets/no_sleep.js':
                    continue
            raise ValueError(f'Unexpected file in release directory: {key}')
    if not all((root / f).is_file() for f in required):
        raise ValueError('Release missing required files')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('system', choices=['linux', 'windows'])
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    validate(args.directory, args.system)
