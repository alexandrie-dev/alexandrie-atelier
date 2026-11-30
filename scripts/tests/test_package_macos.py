import runpy
import struct
import tempfile
import unittest
from pathlib import Path


PACKAGE_SCRIPT = Path(__file__).resolve().parents[1] / "package-macos.py"
package = runpy.run_path(str(PACKAGE_SCRIPT))
deployment_target = package["deployment_target"]
preview_version = package["preview_version"]


def dylib_load(command, path):
    name = path.encode() + b"\0"
    name += b"\0" * (-len(name) % 8)
    return struct.pack("<6I", command, 24 + len(name), 24, 0, 0, 0) + name


class DeploymentTargetTest(unittest.TestCase):
    def inspect(self, *libraries):
        build_version = struct.pack("<6I", 0x32, 24, 1, 15 << 16, 27 << 16, 0)
        commands = build_version + b"".join(libraries)
        header = struct.pack(
            "<8I", 0xFEEDFACF, 0x0100000C, 0, 2, len(libraries) + 1, len(commands), 0, 0
        )
        with tempfile.TemporaryDirectory() as temporary:
            binary = Path(temporary) / "hoh"
            binary.write_bytes(header + commands)
            return deployment_target(binary)

    def test_reads_deployment_target_with_unique_dylibs(self):
        self.assertEqual(
            self.inspect(
                dylib_load(0xC, "/usr/lib/libSystem.B.dylib"),
                dylib_load(0xC, "/usr/lib/libobjc.A.dylib"),
            ),
            (15, 0, 0),
        )

    def test_rejects_duplicate_dylibs_after_build_version(self):
        path = "/usr/lib/libSystem.B.dylib"
        for command in (0xC, 0x80000018, 0x8000001F, 0x80000023):
            with self.subTest(command=command):
                with self.assertRaisesRegex(ValueError, "duplicate linked dylib"):
                    self.inspect(dylib_load(0xC, path), dylib_load(command, path))


class PreviewVersionTest(unittest.TestCase):
    def test_requires_the_packaged_base_version_and_a_numeric_revision(self):
        for suffix in ["", ".0", ".2", ".10"]:
            with self.subTest(suffix=suffix):
                self.assertEqual(
                    preview_version(f"v0.1.1-macos-preview{suffix}", "0.1.1"),
                    f"0.1.1-macos-preview{suffix}",
                )
        for tag in ["v0.1.0-macos-preview.2", "v0.1.1", "v0.1.1-macos-preview.02",
                    "v0.1.1-macos-preview.extra", "v0.1.1-macos-preview.2+rebuild"]:
            with self.subTest(tag=tag), self.assertRaises(ValueError):
                preview_version(tag, "0.1.1")


if __name__ == "__main__":
    unittest.main()
