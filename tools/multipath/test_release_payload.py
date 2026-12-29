"""Check desktop packaging with a synthetic staging directory.
Example: python3 -B tools/multipath/test_release_payload.py
"""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from release_payload import AMYUNI, PRINTER, validate, validate_product_version, windows_build_date


class PayloadTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.assets = self.root / 'data/flutter_assets'
        self.assets.mkdir(parents=True)
        (self.assets / 'NOTICES.Z').touch()
        (self.assets / 'AssetManifest.bin').write_bytes(b'x')
        (self.root / 'data/icudtl.dat').write_bytes(b'x')

    def test_native_version_matches_signed_version_syntax(self):
        validate_product_version(b'1.0.10')
        for raw in (b'1.0.10\n', b'1.0.10\r\n', b'1.0.10 ', b'01.0.10', b'v1.0.10', b'1.0.10-rc'):
            with self.subTest(raw=raw), self.assertRaises(ValueError):
                validate_product_version(raw)

    def test_linux(self):
        (self.root / 'lib').mkdir()
        for name in ['lib/libapp.so', 'lib/librustdesk.so', 'rustdeskrev', 'lib/libflutter_linux_gtk.so',
                     'lib/libdesktop_multi_window_plugin.so', 'lib/libtexture_rgba_renderer_plugin.so',
                     'lib/libwindow_manager_plugin.so', 'lib/libdesktop_drop_plugin.so',
                     'lib/libfile_selector_linux_plugin.so', 'lib/libflutter_custom_cursor_plugin.so',
                     'lib/libscreen_retriever_plugin.so', 'lib/liburl_launcher_linux_plugin.so',
                     'lib/libwindow_size_plugin.so']:
            (self.root / name).write_bytes(b'x')
        self.check_payload('linux')
        for plugin in (self.root / 'lib').glob('*plugin.so'):
            with self.subTest(plugin=plugin.name):
                plugin.unlink()
                with self.assertRaisesRegex(ValueError, 'missing components'):
                    validate(self.root, 'linux')
                plugin.write_bytes(b'x')

    def test_windows(self):
        for name in ['data/app.so', 'librustdesk.dll', 'RustDeskRev.exe', 'LICENCE',
                     'dylib_virtual_display.dll', 'flutter_windows.dll', 'flutter_gpu_texture_renderer_plugin.dll',
                     'desktop_multi_window_plugin.dll', 'texture_rgba_renderer_plugin.dll', 'window_manager_plugin.dll']:
            (self.root / name).write_bytes(b'x')
        with self.assertRaises(ValueError):
            validate(self.root, 'windows')
        for name in [*AMYUNI, *PRINTER]:
            path = self.root / name
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(b'x')
        with self.assertRaises(ValueError):
            validate(self.root, 'windows')
        import hashlib
        digest = hashlib.sha256(b'x').hexdigest()
        with patch.dict(AMYUNI, dict.fromkeys(AMYUNI, digest)), patch.dict(PRINTER, dict.fromkeys(PRINTER, digest)):
            with self.assertRaisesRegex(ValueError, 'WindowInjection'):
                validate(self.root, 'windows')
            (self.root / 'WindowInjection.dll').write_bytes(b'x')
            with self.assertRaisesRegex(ValueError, 'Outdated WindowInjection'):
                validate(self.root, 'windows')
            (self.root / 'WindowInjection.dll').write_bytes('按 Ctrl + P 退出'.encode('utf-16le'))
            self.check_payload('windows')
            for extra in ['deviceinstaller64.exe', 'usbmmidd.bat', 'usbmmIdd.sys']:
                path = self.root / 'usbmmidd_v2' / extra
                path.touch()
                with self.assertRaises(ValueError):
                    validate(self.root, 'windows')
                path.unlink()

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
        try:
            with self.assertRaisesRegex(ValueError, 'Links or reparse points'):
                validate(self.root, system)
        finally:
            link.unlink()


if __name__ == '__main__':
    unittest.main()
