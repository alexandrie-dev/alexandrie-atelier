#!/usr/bin/env python3
"""Prepare marketplace.json in one official plugin repository, without network access."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import subprocess
import tempfile


def git(root, *args):
    return subprocess.check_output(["git", "-C", str(root), *args], stderr=subprocess.PIPE)


def digest(data):
    return "sha256:" + hashlib.sha256(data).hexdigest()


def version_valid(value):
    if not isinstance(value, str):
        return False
    match = re.fullmatch(
        r"(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)\.(?:0|[1-9][0-9]*)"
        r"(?:-(?P<pre>[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*))?"
        r"(?:\+[0-9A-Za-z-]+(?:\.[0-9A-Za-z-]+)*)?", value)
    return bool(match) and not any(
        part.isdigit() and len(part) > 1 and part.startswith("0")
        for part in (match.group("pre") or "").split("."))


def publication(root, name=None, description=None):
    root = root.resolve()
    if Path(git(root, "rev-parse", "--show-toplevel").decode().strip()).resolve() != root:
        raise ValueError("Run against the root of the standalone plugin repository.")
    if git(root, "rev-parse", "--is-shallow-repository").strip() != b"false":
        raise ValueError("Fetch the full history before preparing a publication.")
    origin = git(root, "remote", "get-url", "origin").decode().strip()
    repository = origin.removeprefix("https://github.com/").removesuffix(".git")
    if not origin.startswith("https://github.com/") or not re.fullmatch(
        r"alexandrie-dev/[A-Za-z0-9._-]{1,100}", repository
    ) or repository.split("/")[1] in (".", ".."):
        raise ValueError("origin must be an HTTPS plugin repository in alexandrie-dev.")
    commit = git(root, "rev-parse", "HEAD").decode().strip()

    def blob(path, limit, revision=commit):
        mode = git(root, "ls-tree", revision, "--", path).split(b" ", 1)[0]
        if mode not in (b"100644", b"100755"):
            raise ValueError(f"Expected a committed regular file: {path}")
        if int(git(root, "cat-file", "-s", f"{revision}:{path}")) > limit:
            raise ValueError(f"Plugin file is too large: {path}")
        return git(root, "show", f"{revision}:{path}")

    manifest = blob("hoh-package.json", 256 * 1024)
    package = json.loads(manifest)
    ident = package["id"]
    if not isinstance(ident, str) or not re.fullmatch(r"[a-z](?:[a-z0-9-]{0,62}[a-z0-9])?", ident):
        raise ValueError("Invalid plugin ID.")
    version = package["version"]
    if package.get("formatVersion") != 2 or not version_valid(version):
        raise ValueError("Expected a formatVersion 2 package with a valid semantic version.")
    permissions = package["requestedPermissions"]["ui"]
    if not isinstance(permissions, list) or any(not isinstance(item, str) for item in permissions):
        raise ValueError("Invalid UI permissions.")
    if entry := package.get("ui", {}).get("entry"):
        if not isinstance(entry, str) or any(
            part in ("", ".", "..") or not re.fullmatch(r"[a-zA-Z0-9_.-]+", part)
            for part in entry.split("/")
        ) or not entry.endswith(".js"):
            raise ValueError("Invalid UI entry path.")
        if digest(blob(entry, 1024 * 1024)) != package.get("digest"):
            raise ValueError("Committed UI entry does not match the manifest digest.")

    previous = {}
    if git(root, "ls-tree", commit, "--", "marketplace.json"):
        previous = json.loads(blob("marketplace.json", 256 * 1024))
        if not isinstance(previous, dict) or previous.get("id") != ident:
            raise ValueError("The committed publication must describe this plugin ID.")
    current_digest = digest(manifest)
    if previous.get("version") == version and previous.get("digest") != current_digest:
        raise ValueError("A published version must retain its manifest digest. Bump the version.")
    # A pointer can roll back to unchanged bytes, but cannot rebind an older version.
    for revision in git(root, "log", "--format=%H", "--full-history", "HEAD", "--", "marketplace.json").decode().splitlines():
        try:
            historical = json.loads(blob("marketplace.json", 256 * 1024, revision))
        except (ValueError, subprocess.CalledProcessError):
            continue  # An invalid/deleted file was not an installable publication.
        if isinstance(historical, dict) and historical.get("id") == ident and historical.get("version") == version:
            old_digest = historical.get("digest")
            if isinstance(old_digest, str) and re.fullmatch(r"sha256:[0-9a-f]{64}", old_digest) and old_digest != current_digest:
                raise ValueError("This previously published version is bound to different manifest bytes. Bump the version.")
    history = previous.get("previousDigests", [])
    if not isinstance(history, list) or any(
        not isinstance(value, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", value) for value in history
    ):
        raise ValueError("Invalid previous manifest digests.")
    history = list(dict.fromkeys(value for value in history if value != current_digest))
    if old := previous.get("digest"):
        if not isinstance(old, str) or not re.fullmatch(r"sha256:[0-9a-f]{64}", old):
            raise ValueError("Invalid previous manifest digest.")
        if old != current_digest and old not in history:
            history.insert(0, old)
    record = dict(id=ident, repository=repository, name=name or previous.get("name"),
                  description=description if description is not None else previous.get("description", ""),
                  version=version, commit=commit, digest=current_digest, permissions=permissions)
    if not isinstance(record["name"], str) or not record["name"].strip():
        raise ValueError("Pass --name for the first publication.")
    if not isinstance(record["description"], str):
        raise ValueError("Invalid publication description.")
    if history:
        record["previousDigests"] = history
    return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("plugin", type=Path)
    parser.add_argument("--name")
    parser.add_argument("--description")
    parser.add_argument("--dry-run", action="store_true")
    args = parser.parse_args()
    try:
        record = publication(args.plugin, args.name, args.description)
        output = json.dumps(record, ensure_ascii=False, indent=2) + "\n"
        destination = args.plugin.resolve() / "marketplace.json"
        if args.dry_run:
            print(output, end="")
        else:
            with tempfile.NamedTemporaryFile(mode="w", encoding="utf-8", dir=destination.parent, delete=False) as stream:
                temporary = Path(stream.name)
                stream.write(output)
            try:
                temporary.replace(destination)
            finally:
                temporary.unlink(missing_ok=True)
            print(f"Prepared {destination}. Commit and push it, then set the atelier-plugin repository topic.")
    except (OSError, ValueError, KeyError, TypeError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"Publication was not updated: {error}\n")


if __name__ == "__main__":
    main()
