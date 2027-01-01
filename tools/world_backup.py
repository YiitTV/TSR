"""Back up and restore a stopped TSR world. Run with --help for usage."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import stat
import sys
import tempfile
import zipfile

MANIFEST = "TSR-BACKUP-MANIFEST.json"


def digest(path):
    h = hashlib.sha256()
    with path.open("rb") as stream:
        for chunk in iter(lambda: stream.read(1024 * 1024), b""):
            h.update(chunk)
    return h.hexdigest()


def backup(world, archive):
    world = Path(world).resolve(strict=True)
    archive = Path(archive).resolve()
    if not world.is_dir():
        raise ValueError("World must be a directory")
    if archive == world or world in archive.parents:
        raise ValueError("Archive must be outside the world directory")
    if archive.exists():
        raise ValueError("Archive already exists")
    def fail_on_unreadable_directory(error):
        raise error

    files = []
    for root, dirs, names in os.walk(world, followlinks=False, onerror=fail_on_unreadable_directory):
        for name in dirs + names:
            path = Path(root) / name
            if path.is_symlink() or getattr(path.lstat(), 'st_file_attributes', 0) & 0x400:
                raise ValueError(f"Links and reparse points are not supported: {path}")
        for name in names:
            path = Path(root) / name
            if not path.is_file():
                raise ValueError(f"Unsupported file: {path}")
            relative = path.relative_to(world).as_posix()
            if relative == MANIFEST:
                raise ValueError("World contains reserved manifest filename")
            files.append((path, relative))
    archive.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=".tsr-backup-", suffix=".tmp", dir=archive.parent)
    os.close(fd)
    tmp = Path(tmp_name)
    try:
        entries = {}
        with zipfile.ZipFile(tmp, "w", compression=zipfile.ZIP_DEFLATED, allowZip64=True) as z:
            for path, relative in sorted(files):
                before = digest(path)
                z.write(path, "world/" + relative)
                if digest(path) != before:
                    raise ValueError(f"File changed during backup: {path}")
                entries[relative] = before
            z.writestr(MANIFEST, json.dumps({"version": 1, "files": entries}, sort_keys=True))
        verify(tmp)
        # Exclusive creation prevents overwriting an existing archive.
        with archive.open("xb") as out:
            try:
                with tmp.open("rb") as src:
                    shutil.copyfileobj(src, out)
            except BaseException:
                out.close()
                archive.unlink(missing_ok=True)
                raise
    finally:
        tmp.unlink(missing_ok=True)


def verify(archive, destination=None):
    with zipfile.ZipFile(archive) as z:
        names = z.namelist()
        if len(names) != len(set(names)) or names.count(MANIFEST) != 1:
            raise ValueError("Duplicate entries or missing manifest")
        manifest = json.loads(z.read(MANIFEST))
        if manifest.get("version") != 1 or not isinstance(manifest.get("files"), dict):
            raise ValueError("Invalid manifest")
        entries = manifest["files"]
        if set(names) != {MANIFEST} | {"world/" + name for name in entries}:
            raise ValueError("Archive entries do not match manifest")
        for name, expected in entries.items():
            parts = PurePosixPath(name).parts
            if not parts or name != "/".join(parts) or any(p in (".", "..") or "\\" in p or ":" in p for p in parts) or name.startswith("/"):
                raise ValueError(f"Unsafe archive path: {name}")
            info = z.getinfo("world/" + name)
            if stat.S_ISLNK(info.external_attr >> 16) or info.is_dir():
                raise ValueError(f"Unsupported archive entry: {name}")
            h = hashlib.sha256()
            target = None
            if destination is not None:
                target = destination.joinpath(*parts)
                target.parent.mkdir(parents=True, exist_ok=True)
            with z.open(info) as src:
                if target is None:
                    for chunk in iter(lambda: src.read(1024 * 1024), b""):
                        h.update(chunk)
                else:
                    with target.open("xb") as out:
                        for chunk in iter(lambda: src.read(1024 * 1024), b""):
                            h.update(chunk)
                            out.write(chunk)
            if h.hexdigest() != expected:
                raise ValueError(f"Checksum mismatch: {name}")


def restore(archive, destination):
    archive = Path(archive).resolve(strict=True)
    destination = Path(destination).resolve()
    if destination.exists():
        raise ValueError("Destination already exists; choose a new directory")
    destination.parent.mkdir(parents=True, exist_ok=True)
    staging = Path(tempfile.mkdtemp(prefix=".tsr-restore-", dir=destination.parent))
    try:
        verify(archive, staging)
        # rename on Windows fails if destination exists. On POSIX reserve the name
        # with mkdir first, then move the staged files into the empty directory.
        destination.mkdir()
        try:
            for child in staging.iterdir():
                child.rename(destination / child.name)
        except BaseException:
            shutil.rmtree(destination)
            raise
    finally:
        shutil.rmtree(staging)


def main():
    parser = argparse.ArgumentParser(description="Back up or restore a STOPPED TSR world. Stop the server cleanly before either operation. Backups include the world directory only, not server configuration or admin lists.")
    sub = parser.add_subparsers(dest="action", required=True)
    for action, args in (("backup", ("world", "archive")), ("restore", ("archive", "destination"))):
        p = sub.add_parser(action)
        p.add_argument(args[0])
        p.add_argument(args[1])
        p.add_argument("--server-stopped", action="store_true", required=True, help="Confirm that the server is stopped")
    p = sub.add_parser("verify")
    p.add_argument("archive")
    args = parser.parse_args()
    try:
        if args.action == "backup":
            backup(args.world, args.archive)
        elif args.action == "restore":
            restore(args.archive, args.destination)
        else:
            verify(args.archive)
    except (OSError, ValueError, KeyError, zipfile.BadZipFile, json.JSONDecodeError) as error:
        print(f"Error: {error}", file=sys.stderr)
        return 1
    print(f"{args.action.capitalize()} completed successfully")
    return 0


if __name__ == "__main__":
    sys.exit(main())
