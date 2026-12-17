import os
from pathlib import Path
import subprocess
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[2]


class LinuxDesktopTest(unittest.TestCase):
    def test_primary_launcher_uses_bundled_engine_and_existing_profile(self):
        with tempfile.TemporaryDirectory(prefix="Atelier test ") as folder:
            home = Path(folder)
            build = home / "build"
            commands = home / ".local/bin"
            apps = home / ".local/share/applications"
            pilot = home / ".local/share/hoh/codex-pilot"
            (pilot / "data/local.hoh.desktop").mkdir(parents=True)
            commands.mkdir(parents=True)
            apps.mkdir(parents=True)
            (commands / "hoh-desktop").write_text("previous")
            alias = apps / "local.hoh.atelier-electron.desktop"
            alias.write_text("previous")
            runtime = build / "runtime"
            dist = build / "dist"
            (runtime / "resources").mkdir(parents=True)
            (dist / "t3-assets").mkdir(parents=True)
            for name in ("index.html", "boot-theme.js", "hoh-defaults.js"):
                (dist / name).write_text(name)
            executable = runtime / "atelier-electron"
            executable.write_text(
                '#!/bin/sh\nset -eu\ntest -x "$HOH_ENGINE_PATH" && test -x "$HOH_SERVER_PATH" || exit 1\n'
                'printf "%s\\n" "$HOH_BUILD_DIR" "$XDG_DATA_HOME" "$XDG_CONFIG_HOME" "$1"\n'
            )
            executable.chmod(0o755)
            env = {"HOME": folder, "PATH": os.environ["PATH"], "HOH_BUILD_DIR": str(build)}
            subprocess.run(
                ["bash", "scripts/stage-electron.sh", build / "Atelier", "/bin/true", "/bin/true", runtime, dist],
                env=env, cwd=ROOT, check=True,
            )
            subprocess.run(["bash", "scripts/install-electron.sh"], env=env, cwd=ROOT, check=True)
            current = home / ".local/opt/atelier-electron/current"
            launcher = commands / "hoh-desktop"
            self.assertEqual((current.resolve().parent / "previous/hoh-desktop").read_text(), "previous")
            self.assertIn(f'Exec="{launcher}"', (apps / "local.hoh.desktop.atelier.desktop").read_text())
            self.assertIn("NoDisplay=true", alias.read_text())
            self.assertTrue((current / "runtime/resources/app/main.cjs").resolve().is_relative_to(current.resolve()))
            executable.unlink()
            isolated = home / "other-xdg"
            output = subprocess.check_output(
                [launcher, "check"], env={**env, "XDG_DATA_HOME": str(isolated)}, text=True,
            )
            self.assertEqual(output.splitlines()[1], str(isolated))
            for profile in (pilot, home / "test-profile"):
                if profile != pilot:
                    env["ATELIER_ELECTRON_PROFILE"] = str(profile)
                output = subprocess.check_output([launcher, "a b"], env=env, text=True)
                self.assertEqual(output.splitlines(), [
                    str(current.resolve()), str(profile / "data"), str(profile / "config"), "a b",
                ])


if __name__ == "__main__":
    unittest.main()
