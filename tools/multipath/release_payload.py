"""Check RustDeskRev desktop staging directories before bundling.
Example: python3 release_payload.py windows ./release/RustDeskRev
"""
from pathlib import Path
from datetime import datetime, timezone
import argparse
import hashlib
import os
import stat
import re


# Unmodified Amyuni USB Mobile Monitor IDD files for the x64 release.
AMYUNI = {
    'usbmmidd_v2/License.txt': '44c73fc4110979899dbb5054662de581f7d4350939f19bb2d50574f613314ba2',
    'usbmmidd_v2/idd_instructions.txt': '4928ad8aca39eec287d5ceaaf13f0e44a29f519821b495898692a62ece97c4c3',
    'usbmmidd_v2/usbmmIdd.inf': 'a8750ca15a86742f3012886c9932bb974158cd2d9779cf891c730d976a47726a',
    'usbmmidd_v2/usbmmidd.cat': '470149c4cf9970ba59070aa7c9409c9f63a15727de99bab53e7e51f55310779f',
    'usbmmidd_v2/x64/usbmmIdd.dll': 'dc135d675127113915a7e5aa9fe57c84edad6be41d0890b265ef124ab26ea9e3',
}


def windows_build_date(root):
    epoch = os.environ.get('SOURCE_DATE_EPOCH')
    if not epoch or not epoch.isascii() or not epoch.isdecimal():
        raise ValueError('Set SOURCE_DATE_EPOCH once before building and packaging Windows')
    stamp = datetime.fromtimestamp(int(epoch), timezone.utc).strftime('%Y-%m-%dT%H:%M:%SZ')
    if stamp.encode('ascii') not in (Path(root) / 'librustdesk.dll').read_bytes():
        raise ValueError('SOURCE_DATE_EPOCH differs from the native Windows build')
    return stamp


def validate_product_version(raw):
    # Rust embeds the complete file with include_str!, including any line ending.
    if not re.fullmatch(rb'(?:0|[1-9][0-9]{0,2})(?:\.(?:0|[1-9][0-9]{0,2})){2}', raw):
        raise ValueError('PRODUCT_VERSION must contain only the three numeric version fields')


def validate(root, system):
    validate_product_version((Path(__file__).resolve().parents[2] / 'PRODUCT_VERSION').read_bytes())
    root = Path(root)
    if system not in ('linux', 'windows') or not root.is_dir():
        raise ValueError('Invalid release directory or platform')
    windows = system == 'windows'
    required = {'RustDeskRev.exe', 'librustdesk.dll', 'data/app.so', 'LICENCE'} if windows else {
        'rustdeskrev', 'lib/librustdesk.so', 'lib/libapp.so'}
    if windows:
        required.update(AMYUNI)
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
            if windows and key in AMYUNI:
                if path.stat().st_size > 1024 * 1024 or hashlib.sha256(path.read_bytes()).hexdigest() != AMYUNI[key]:
                    raise ValueError(f'Invalid Amyuni package file: {key}')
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
