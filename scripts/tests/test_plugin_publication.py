import hashlib
import importlib.util
import json
from pathlib import Path
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("catalog", Path(__file__).resolve().parents[1] / "publish-plugin.py")
catalog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)


class PublicationTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.git("init", "-b", "main")
        self.git("config", "user.name", "nvrxq")
        self.git("config", "user.email", "92274250+nvrxq@users.noreply.github.com")
        self.git("remote", "add", "origin", "https://github.com/alexandrie-dev/atelier-plugin-example.git")
        self.manifest = {"formatVersion": 2, "id": "example", "version": "1.0.0", "requestedPermissions": {"ui": ["page"]},
                         "ui": {"entry": "dist/ui.js"}}
        self.save()

    def git(self, *args):
        return catalog.git(self.root, *args)

    def save(self, script=b"export function mount(root) {}"):
        (self.root / "dist").mkdir(exist_ok=True)
        (self.root / "dist/ui.js").write_bytes(script)
        self.manifest["digest"] = "sha256:" + hashlib.sha256(script).hexdigest()
        (self.root / "hoh-package.json").write_text(json.dumps(self.manifest))
        self.git("add", ".")
        self.git("commit", "-m", "Save package")

    def commit_publication(self, record):
        (self.root / "marketplace.json").write_text(json.dumps(record))
        self.git("add", ".")
        self.git("commit", "-m", "Publish package")

    def test_pins_committed_bytes_and_preserves_updates_without_a_central_catalog(self):
        first = catalog.publication(self.root, "Example")
        self.assertEqual(first["commit"], self.git("rev-parse", "HEAD").decode().strip())
        self.assertEqual(first["repository"], "alexandrie-dev/atelier-plugin-example")
        (self.root / "dist/ui.js").write_bytes(b"uncommitted change")
        self.assertEqual(catalog.publication(self.root, "Example"), first)
        self.git("restore", "dist/ui.js")
        self.commit_publication(first)
        self.manifest["version"] = "1.1.0"
        self.save(b"export function mount(root) { root.textContent = 'New'; }")
        updated = catalog.publication(self.root)
        self.assertEqual(updated["previousDigests"], [first["digest"]])
        self.assertEqual(updated["name"], first["name"])
        self.assertEqual(catalog.publication(self.root), updated)
        self.commit_publication(updated)
        self.manifest["version"] = "1.0.0"
        self.save()
        self.assertEqual(catalog.publication(self.root)["digest"], first["digest"],
                         "rolling back to the original immutable bytes remains valid")
        self.save(b"export function mount(root) { root.textContent = 'Reused old version'; }")
        with self.assertRaisesRegex(ValueError, "previously published version"):
            catalog.publication(self.root)

    def test_rejects_modified_published_versions_and_mismatched_ui(self):
        first = catalog.publication(self.root, "Example")
        self.commit_publication(first)
        self.save(b"export function mount(root) { root.textContent = 'Changed'; }")
        with self.assertRaisesRegex(ValueError, "Bump the version"):
            catalog.publication(self.root)
        (self.root / "dist/ui.js").write_bytes(b"tampered")
        self.git("add", ".")
        self.git("commit", "-m", "Break the digest")
        with self.assertRaisesRegex(ValueError, "does not match"):
            catalog.publication(self.root)

    def test_rejects_foreign_origins_and_invalid_semantic_versions(self):
        for origin in ["https://github.com/other/example.git", "https://github.com/alexandrie-dev/example?ref=main",
                       "git@github.com:alexandrie-dev/example.git"]:
            self.git("remote", "set-url", "origin", origin)
            with self.assertRaisesRegex(ValueError, "HTTPS plugin repository"):
                catalog.publication(self.root, "Example")
        for version in ["01.0.0", "1.0.0-01", "1.0.0-alpha..1", "1.0", "main"]:
            self.assertFalse(catalog.version_valid(version))
        for version in ["1.0.0", "0.1.0-alpha.1+build.2"]:
            self.assertTrue(catalog.version_valid(version))
        self.git("remote", "set-url", "origin", "https://github.com/alexandrie-dev/example.git")
        (self.root / ".git/shallow").write_bytes(self.git("rev-parse", "HEAD"))
        with self.assertRaisesRegex(ValueError, "full history"):
            catalog.publication(self.root, "Example")


if __name__ == "__main__":
    unittest.main()
