"""Check desktop packaging with a synthetic staging directory.
Example: python3 -B tools/multipath/test_release_payload.py
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from release_payload import validate, windows_build_date


class PayloadTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.assets = self.root / 'data/flutter_assets'
        self.assets.mkdir(parents=True)
        (self.assets / 'NOTICES.Z').touch()

    def test_linux(self):
        (self.root / 'lib').mkdir()
        for name in ['lib/libapp.so', 'lib/librustdesk.so', 'rustdeskrev']:
            (self.root / name).touch()
        self.check_payload('linux')

    def test_windows(self):
        for name in ['data/app.so', 'librustdesk.dll', 'RustDeskRev.exe', 'LICENCE']:
            (self.root / name).touch()
        self.check_payload('windows')

    @patch.dict('os.environ', SOURCE_DATE_EPOCH='1735689600')
    def test_windows_build_date_matches_native_payload(self):
        dll = self.root / 'librustdesk.dll'
        dll.write_bytes(b'2025-01-01T00:00:00Z')
        self.assertEqual(windows_build_date(self.root), '2025-01-01T00:00:00Z')
        dll.write_bytes(b'2025-01-01 08:00')
        with self.assertRaises(ValueError):
            windows_build_date(self.root)

    def check_payload(self, system):
        validate(self.root, system)
        for name in ['.env', 'key.properties', 'signing.P12', 'id_ed25519',
                     'server.sqlite3', 'other.exe', 'profile.json', 'trace.log']:
            with self.subTest(name=name):
                path = self.assets / name
                path.touch()
                with self.assertRaises(ValueError):
                    validate(self.root, system)
                path.unlink()
        link = self.assets / 'extra.png'
        try:
            link.symlink_to(self.assets / 'NOTICES.Z')
        except OSError:
            return  # Windows can restrict symlink creation.
        with self.assertRaises(ValueError):
            validate(self.root, system)


if __name__ == '__main__':
    unittest.main()
