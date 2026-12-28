"""Stage the approved Windows x64 display driver without installing it.
Usage: python -B tools/multipath/stage_amyuni.py usbmmidd_v2.zip WIN_STAGE
"""
import argparse
import hashlib
import io
from pathlib import Path
from tempfile import TemporaryDirectory
from zipfile import ZipFile

from release_payload import AMYUNI

ARCHIVE_SHA256 = '629b51e9944762bae73948171c65d09a79595cf4c771a82ebc003fbba5b24f51'


def stage(archive, root):
    payload = archive.read_bytes()
    if hashlib.sha256(payload).hexdigest() != ARCHIVE_SHA256:
        raise ValueError('Unexpected Amyuni distribution')
    if not root.is_dir() or root.is_symlink() or (root / 'usbmmidd_v2').exists():
        raise ValueError('Expected a fresh Windows staging directory')
    with TemporaryDirectory(dir=root) as scratch, ZipFile(io.BytesIO(payload)) as z:
        for name, digest in AMYUNI.items():
            data = z.read(name)
            if hashlib.sha256(data).hexdigest() != digest:
                raise ValueError(f'Invalid driver file: {name}')
            dest = Path(scratch) / name
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
        (Path(scratch) / 'usbmmidd_v2').rename(root / 'usbmmidd_v2')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('archive', type=Path)
    parser.add_argument('directory', type=Path)
    args = parser.parse_args()
    stage(args.archive, args.directory)
