"""Check Linux release gates. Run python3 -B tools/multipath/test_package_linux.py."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import package_linux as package


class LinuxPackageTest(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.native = self.root / 'librustdesk.so'
        self.so = self.root / 'libdrmtap.so.0.6.5'

    def test_drm_and_wake_are_both_required(self):
        for marker in (b'/usr/lib/rustdeskrev/libdrmtap.so.0', b'enable-drm-display-wake'):
            with self.subTest(marker=marker):
                self.native.write_bytes(marker)
                with self.assertRaisesRegex(ValueError, 'Missing DRM'):
                    package.stage_drm(self.root, self.native, self.so)

    def test_reject_helper_or_cpu_only_capture(self):
        self.native.write_bytes(b'/usr/lib/rustdeskrev/libdrmtap.so.0\0enable-drm-display-wake')
        for contents, message in [(b'socketpair', 'helper'), (b'cpu-only', 'CPU-only')]:
            with self.subTest(contents=contents):
                self.so.write_bytes(contents)
                with self.assertRaisesRegex(Exception, message):
                    package.stage_drm(self.root, self.native, self.so)

    def test_legacy_desktop_symbols(self):
        with patch.object(package.subprocess, 'check_output') as symbols:
            symbols.return_value = 'f@GLIBC_2.27 g@GLIBCXX_3.4.25'
            package.check_abi(self.native)
            for bad in ('f@GLIBC_2.28', 'g@GLIBCXX_3.4.26', 'wl_proxy_marshal_flags'):
                with self.subTest(symbol=bad):
                    symbols.return_value = bad
                    with self.assertRaises(ValueError):
                        package.check_abi(self.native)

    def test_only_hidden_handler_registers_rev_links(self):
        self.assertIn('[Desktop Action new-window]', package.DESKTOP)
        self.assertNotIn('MimeType=', package.DESKTOP)
        self.assertIn('NoDisplay=true', package.LINK)
        self.assertIn('x-scheme-handler/rustdeskrev;', package.LINK)
        self.assertIn('Exec=rustdeskrev %u', package.LINK)

    def test_unverified_base_is_never_extracted(self):
        runtime, base = self.root / 'runtime', self.root / 'base'
        runtime.write_bytes(b'runtime')
        base.write_bytes(b'untrusted')
        with patch.object(package, 'RUNTIME_SHA256', package.hashlib.sha256(b'runtime').hexdigest()), \
                patch.object(package, 'run') as run:
            with self.assertRaisesRegex(ValueError, 'dependency base'):
                package.app_image(self.root, None, runtime, None, None, base)
            run.assert_not_called()


if __name__ == '__main__':
    unittest.main()
