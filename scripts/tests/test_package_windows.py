import runpy
import tempfile
import unittest
import zipfile
from pathlib import Path


ROOT = Path(__file__).resolve().parents[2]
package_windows = runpy.run_path(str(ROOT / "scripts/build-desktop.py"))["package_windows"]
BUNDLE = "HoH-windows-x86_64"


class WindowsPackageTest(unittest.TestCase):
    def test_packages_the_window_and_engine_as_siblings(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            desktop = directory / "hoh-desktop.exe"
            engine = directory / "hoh.exe"
            desktop.write_bytes(b"desktop")
            engine.write_bytes(b"engine")
            output = directory / f"{BUNDLE}.zip"

            package_windows(output, BUNDLE, desktop, engine)

            with zipfile.ZipFile(output) as archive:
                self.assertIsNone(archive.testzip())
                self.assertCountEqual(
                    archive.namelist(),
                    [f"{BUNDLE}/{name}" for name in ("hoh-desktop.exe", "hoh.exe", "LICENSE", "NOTICE")],
                )
                self.assertEqual(archive.read(f"{BUNDLE}/hoh-desktop.exe"), desktop.read_bytes())
                self.assertEqual(archive.read(f"{BUNDLE}/hoh.exe"), engine.read_bytes())

    def test_includes_the_gnu_webview_loader_alongside_the_executables(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            desktop = directory / "hoh-desktop.exe"
            engine = directory / "hoh.exe"
            loader = directory / "WebView2Loader.dll"
            output = directory / f"{BUNDLE}.zip"
            for file in (desktop, engine, loader):
                file.write_bytes(file.name.encode())

            package_windows(output, BUNDLE, desktop, engine, loader)

            with zipfile.ZipFile(output) as archive:
                self.assertEqual(archive.read(f"{BUNDLE}/WebView2Loader.dll"), loader.read_bytes())

    def test_missing_engine_does_not_leave_an_archive(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            desktop = directory / "hoh-desktop.exe"
            desktop.write_bytes(b"desktop")
            output = directory / f"{BUNDLE}.zip"

            with self.assertRaises(FileNotFoundError):
                package_windows(output, BUNDLE, desktop, directory / "hoh.exe")

            self.assertFalse(output.exists())


if __name__ == "__main__":
    unittest.main()
