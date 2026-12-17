#!/usr/bin/env python3
"""Build both HoH executables against one already-built ui/dist."""

import argparse
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import zipfile


ROOT = Path(__file__).resolve().parent.parent


def build(target, output, args, env):
    subprocess.run(
        [
            "cargo", "build", "--locked", "--offline", "--release",
            "--target", target, "--target-dir", str(output), *args,
        ],
        cwd=ROOT,
        env=env,
        check=True,
    )
    return output / target / "release"


def stage_linux(output, desktop, engine, release_version=None):
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        staged = Path(temporary) / output.name
        staged.mkdir()
        bundle = staged
        if release_version is not None:
            bundle = staged / "app"
            bundle.mkdir()
            (bundle / ".hoh-release").write_text(release_version + "\n", encoding="utf-8")
            for program in ("hoh-desktop", "hoh"):
                (staged / program).symlink_to(Path("app") / program)
        shutil.copy2(desktop, bundle / "hoh-desktop")
        shutil.copy2(engine, bundle / "hoh")
        for name in ("NOTICE", "LICENSE"):
            source = ROOT / name
            if source.is_file():
                shutil.copy2(source, bundle / name)
        staged.rename(output)


def package_linux(output, bundle_name, desktop, engine):
    config = json.loads((ROOT / "apps/hoh-desktop/tauri.conf.json").read_text(encoding="utf-8"))
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        staging = Path(temporary)
        stage_linux(staging / bundle_name, desktop, engine, config["version"])
        archive = staging / output.name
        subprocess.run(
            ["tar", "--zstd", "-cf", str(archive), "-C", temporary, bundle_name], check=True,
        )
        output.hardlink_to(archive)


def package_electron(output, bundle_name, server, engine, runtime, release):
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        staged = Path(temporary) / bundle_name
        subprocess.run([
            "bash", ROOT / "scripts/stage-electron.sh", staged, engine, server, runtime, ROOT / "ui/dist",
        ], check=True)
        if release:
            archive = Path(temporary) / output.name
            subprocess.run(
                ["tar", "--zstd", "-cf", archive, "-C", temporary, bundle_name], check=True,
            )
            output.hardlink_to(archive)
        else:
            staged.rename(output)


def windows_webview_loader(desktop):
    # webview2-com-sys links the bundled loader dynamically on MinGW.
    loaders = sorted(desktop.parent.glob("build/webview2-com-sys-*/out/x64/WebView2Loader.dll"))
    if not loaders:
        raise FileNotFoundError("WebView2Loader.dll is missing from the Windows GNU build")
    if len({loader.read_bytes() for loader in loaders}) != 1:
        raise ValueError("multiple WebView2 loaders in the build cache; use a clean desktop build directory")
    return loaders[0]


def package_windows(output, bundle_name, desktop, engine, webview_loader=None):
    with tempfile.TemporaryDirectory(dir=output.parent) as temporary:
        archive = Path(temporary) / output.name
        with zipfile.ZipFile(archive, "w", compression=zipfile.ZIP_DEFLATED) as bundle:
            bundle.write(desktop, f"{bundle_name}/hoh-desktop.exe")
            bundle.write(engine, f"{bundle_name}/hoh.exe")
            if webview_loader is not None:
                bundle.write(webview_loader, f"{bundle_name}/WebView2Loader.dll")
            for name in ("NOTICE", "LICENSE"):
                source = ROOT / name
                if source.is_file():
                    bundle.write(source, f"{bundle_name}/{name}")
        output.hardlink_to(archive)


def release_version(root):
    config = json.loads((root / "apps/hoh-desktop/tauri.conf.json").read_text(encoding="utf-8"))
    manifest = tomllib.loads((root / "apps/hoh-desktop/Cargo.toml").read_text(encoding="utf-8"))
    lock = tomllib.loads((root / "apps/hoh-desktop/Cargo.lock").read_text(encoding="utf-8"))
    electron = json.loads((root / "apps/atelier-electron/package.json").read_text(encoding="utf-8"))
    versions = {
        "Electron package.json": electron.get("version"),
        "Tauri configuration": config.get("version"),
        "desktop Cargo.toml": manifest.get("package", {}).get("version"),
    }
    locked = [package["version"] for package in lock.get("package", []) if package.get("name") == "hoh-desktop"]
    if len(locked) != 1:
        raise ValueError("Cargo.lock must contain exactly one hoh-desktop package")
    versions["desktop Cargo.lock"] = locked[0]
    if not all(isinstance(value, str) and value for value in versions.values()):
        raise ValueError("release versions must be present in both shells and desktop Cargo metadata")
    if len(set(versions.values())) != 1:
        details = ", ".join(f"{name}={value}" for name, value in versions.items())
        raise ValueError(f"release versions disagree: {details}")
    return next(iter(versions.values()))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--build-dir", type=Path, required=True)
    parser.add_argument("--target", help="Rust target triple, defaulting to the host")
    parser.add_argument("--rcodesign", help="rcodesign binary for optional cross-packaging")
    parser.add_argument("--release", action="store_true", help="produce a GitHub Release archive")
    parser.add_argument("--tauri", action="store_true", help="build the legacy Linux Tauri package")
    parser.add_argument("--preview-tag", help="GitHub release tag for a macOS Preview")
    args = parser.parse_args()
    try:
        release_version(ROOT)
    except (OSError, ValueError, KeyError) as error:
        parser.error(str(error))
    if not (ROOT / "ui/dist/index.html").is_file():
        parser.error("build ui/dist first or copy it from the same source revision")
    target = args.target or subprocess.check_output(
        ["rustc", "--print", "host-tuple"], cwd=ROOT, text=True
    ).strip()
    if target not in (
        "x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin",
        "x86_64-pc-windows-gnu", "x86_64-pc-windows-msvc",
    ):
        parser.error("supported targets are Linux x64/arm64, macOS arm64 and Windows x64")
    macos = target == "aarch64-apple-darwin"
    windows = "-windows-" in target
    if args.tauri and (macos or windows):
        parser.error("--tauri is a Linux option")
    electron = not (macos or windows or args.tauri)
    if args.preview_tag and not macos:
        parser.error("--preview-tag is only supported for macOS")
    root = args.build_dir.resolve()
    root.mkdir(parents=True, exist_ok=True)
    arch = target.split("-", 1)[0]
    bundle_name = f"HoH-{'windows' if windows else 'linux'}-{arch}"
    if macos:
        artifact = root / "HoH-macos-arm64.zip"
    elif electron:
        bundle_name = f"Atelier-Electron-linux-{arch}"
        artifact = root / (f"{bundle_name}.tar.zst" if args.release else "Atelier")
    elif windows:
        artifact = root / f"{bundle_name}.zip"
    else:
        artifact = root / (f"{bundle_name}.tar.zst" if args.release else f"HoH-{target}")
    if artifact.exists():
        parser.error(f"output already exists: {artifact}")

    env = dict(os.environ)
    env.pop("HOH_ENGINE_PATH", None)
    env.setdefault("CARGO_BUILD_JOBS", "2")
    if electron:
        subprocess.run(
            ["bash", ROOT / "scripts/prepare-electron.sh"], check=True,
            env={**env, "HOH_BUILD_DIR": str(root), "HOH_ELECTRON_ARCH": arch},
        )
    executable_suffix = ".exe" if windows else ""
    engine = build(target, root / "engine", ["-p", "hoh"], env) / f"hoh{executable_suffix}"
    if electron:
        server = build(
            target, root / "desktop", ["--manifest-path", "apps/hoh-desktop/Cargo.toml",
            "--no-default-features", "--features", "electron", "--bin", "atelier-server"], env,
        ) / "atelier-server"
        package_electron(artifact, bundle_name, server, engine, root / "runtime", args.release)
        print(artifact)
        return
    desktop = build(
        target, root / "desktop", ["--manifest-path", "apps/hoh-desktop/Cargo.toml"], env
    ) / f"hoh-desktop{executable_suffix}"
    if macos:
        signer = ["--rcodesign", args.rcodesign] if args.rcodesign else []
        preview = ["--preview-tag", args.preview_tag] if args.preview_tag else []
        subprocess.run(
            [sys.executable, str(ROOT / "scripts/package-macos.py"),
             str(desktop), str(engine), str(artifact), *signer, *preview],
            check=True,
        )
    elif windows:
        loader = windows_webview_loader(desktop) if target == "x86_64-pc-windows-gnu" else None
        package_windows(artifact, bundle_name, desktop, engine, loader)
    elif args.release:
        package_linux(artifact, bundle_name, desktop, engine)
    else:
        stage_linux(artifact, desktop, engine)
    print(artifact)


if __name__ == "__main__":
    main()
