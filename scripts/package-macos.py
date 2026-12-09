#!/usr/bin/env python3
"""Package the built arm64 desktop and its companion engine into Atelier.app."""

import argparse
import json
import plistlib
import re
import shutil
import struct
import subprocess
import sys
import tempfile
from pathlib import Path


DYLIB_LOAD_COMMANDS = {
    0xC,  # LC_LOAD_DYLIB
    0x80000018,  # LC_LOAD_WEAK_DYLIB
    0x8000001F,  # LC_REEXPORT_DYLIB
    0x80000023,  # LC_LOAD_UPWARD_DYLIB
}


def deployment_target(binary):
    version = None
    dylibs = set()
    with binary.open("rb") as stream:
        magic, cpu, _, kind, commands, size, *_ = struct.unpack("<8I", stream.read(32))
        if (magic, cpu, kind) != (0xFEEDFACF, 0x0100000C, 2):
            raise ValueError(f"{binary} is not a macOS arm64 executable")
        commands_end = stream.tell() + size
        for _ in range(commands):
            command, length = struct.unpack("<2I", stream.read(8))
            if length < 8 or stream.tell() + length - 8 > commands_end:
                raise ValueError(f"{binary} has an invalid Mach-O load command size")
            data = stream.read(length - 8)
            if command == 0x32:  # LC_BUILD_VERSION
                platform, version = struct.unpack_from("<2I", data)
                if platform != 1:
                    raise ValueError(f"{binary} is not built for macOS")
            elif command in DYLIB_LOAD_COMMANDS:
                (offset,) = struct.unpack_from("<I", data)
                name, separator, _ = data[offset - 8:].partition(b"\0")
                if not (24 <= offset < length and name and separator):
                    raise ValueError(f"{binary} has an invalid Mach-O dylib load command")
                # Recent dyld rejects repeated install names, including mixed strong/weak loads.
                if name in dylibs:
                    raise ValueError(
                        f"{binary} has a duplicate linked dylib {name.decode(errors='replace')}"
                    )
                dylibs.add(name)
        if stream.tell() != commands_end:
            raise ValueError(f"{binary} has an invalid Mach-O load command table")
    if version is None:
        raise ValueError(f"No macOS deployment target recorded in {binary}")
    return version >> 16, (version >> 8) & 255, version & 255


def preview_version(tag, base):
    prefix = f"v{base}-macos-preview"
    if tag == prefix or re.fullmatch(re.escape(prefix) + r"\.(0|[1-9][0-9]*)", tag):
        return tag[1:]
    raise ValueError(f"preview tag must be {prefix} with an optional numeric revision")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("desktop", type=Path)
    parser.add_argument("engine", type=Path)
    parser.add_argument("archive", type=Path, help="output .zip")
    parser.add_argument("--rcodesign", help="path to rcodesign for signing on Linux")
    parser.add_argument("--preview-tag", help="GitHub release tag for a macOS Preview")
    args = parser.parse_args()
    if args.archive.suffix != ".zip" or args.archive.exists():
        parser.error("archive must be a new .zip file")
    signer = args.rcodesign or shutil.which("rcodesign")
    if sys.platform != "darwin" and not signer:
        parser.error("install rcodesign or pass --rcodesign to sign the app bundle")
    try:
        deployment = max(deployment_target(args.desktop), deployment_target(args.engine))
    except (ValueError, struct.error) as error:
        parser.error(str(error))
    repo = Path(__file__).resolve().parent.parent
    desktop = repo / "apps/hoh-desktop"
    config = json.loads((desktop / "tauri.conf.json").read_text())
    try:
        preview = preview_version(args.preview_tag, config["version"]) if args.preview_tag else None
    except ValueError as error:
        parser.error(str(error))
    product = config["productName"]
    with tempfile.TemporaryDirectory() as temporary:
        root = Path(temporary)
        app = root / f"{product}.app"
        contents = app / "Contents"
        (contents / "MacOS").mkdir(parents=True)
        for input_file, name in [(args.desktop, "hoh-desktop"), (args.engine, "hoh")]:
            installed = contents / "MacOS" / name
            shutil.copyfile(input_file, installed)
            installed.chmod(0o755)
        resources = contents / "Resources"
        resources.mkdir()
        (resources / ".hoh-release").write_text(config["version"] + "\n", encoding="utf-8")
        if preview is not None:
            (resources / ".hoh-preview").write_text(preview + "\n", encoding="utf-8")
        icons = []
        for code, dimension in [(b"ic08", 256), (b"ic09", 512)]:
            png = (desktop / f"icons/{dimension}x{dimension}.png").read_bytes()
            icons.append(struct.pack(">4sI", code, len(png) + 8) + png)
        icon = b"".join(icons)
        icon_name = f"{product}.icns"
        (resources / icon_name).write_bytes(struct.pack(">4sI", b"icns", len(icon) + 8) + icon)
        tracked = subprocess.check_output(
            ["git", "ls-files", "-z", "--", "NOTICE", "LICENSE", "ui", "crates", "plugins"],
            cwd=repo,
        )
        for entry in tracked.decode().split("\0"):
            source = Path(entry)
            if not source.name.startswith(("LICENSE", "NOTICE", "COPYING")):
                continue
            notice = resources / "Licenses" / source
            notice.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(repo / source, notice)
        with (contents / "Info.plist").open("wb") as plist:
            plistlib.dump({
                "CFBundleExecutable": "hoh-desktop",
                "CFBundleIconFile": icon_name,
                "CFBundleIdentifier": config["identifier"],
                "CFBundleName": product,
                "CFBundleDisplayName": product,
                "CFBundlePackageType": "APPL",
                "CFBundleShortVersionString": config["version"],
                "CFBundleVersion": config["version"],
                "LSMinimumSystemVersion": ".".join(map(str, deployment)),
                "NSHighResolutionCapable": True,
                "NSMicrophoneUsageDescription": f"{product} uses the microphone when you start dictation.",
                "NSLocalNetworkUsageDescription": f"{product} connects to the Atelier host you choose on your local network.",
            }, plist)
        if signer:
            subprocess.run([signer, "sign", "--config-file", "/dev/null", str(app)], check=True)
        else:
            for target in [contents / "MacOS" / "hoh", app]:
                subprocess.run(["codesign", "--force", "--sign", "-", str(target)], check=True)
            subprocess.run(["codesign", "--verify", "--deep", "--strict", str(app)], check=True)
        args.archive.parent.mkdir(parents=True, exist_ok=True)
        subprocess.run(["zip", "-q", "-r", str(args.archive.resolve()), app.name], cwd=root, check=True)


if __name__ == "__main__":
    main()
