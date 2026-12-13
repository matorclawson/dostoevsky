#!/usr/bin/env python3
"""Check an explicitly enumerated wheel set against a release-owner manifest.

This checks artifact bytes and metadata; it does not authenticate the manifest
or authorize a release. Those checks belong to the release handoff.
"""
import argparse
import base64
import csv
import io
import hashlib
import json
import os
import stat
import re
import zipfile
from email.parser import BytesParser
from pathlib import Path


MAX_MEMBERS = 4096
MAX_MEMBER_BYTES = 1024 * 1024 * 1024
MAX_TOTAL_BYTES = 2 * 1024 * 1024 * 1024


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate manifest key: {key}")
        result[key] = value
    return result


def open_regular(path):
    # O_NOFOLLOW closes the final-component symlink race; callers must still
    # arrange a trusted parent directory and prevent concurrent modification.
    if not hasattr(os, "O_NOFOLLOW"):
        raise ValueError("O_NOFOLLOW is required")
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        if not stat.S_ISREG(os.fstat(fd).st_mode):
            raise ValueError(f"not a regular file: {path}")
        return os.fdopen(fd, "rb")
    except BaseException:
        os.close(fd)
        raise


def verify(directory, manifest_path):
    if directory.is_symlink() or manifest_path.is_symlink():
        raise ValueError("symlinked directory or manifest")
    with open_regular(manifest_path) as manifest_file:
        manifest = json.load(manifest_file, object_pairs_hook=unique_object)
    if not isinstance(manifest, dict) or set(manifest) != {"version", "wheels", "targets"} or not isinstance(manifest["wheels"], dict) or not manifest["wheels"]:
        raise ValueError("expected version, targets and a nonempty wheels mapping")
    version = manifest["version"]
    if not isinstance(version, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid release version")
    expected = manifest["wheels"]
    targets = manifest["targets"]
    if not isinstance(targets, list) or not targets or any(not isinstance(t, str) or not re.fullmatch(r"[A-Za-z0-9_.]+-[A-Za-z0-9_.]+-[A-Za-z0-9_.]+", t) for t in targets) or len(targets) != len(set(targets)):
        raise ValueError("expected distinct target tags")
    observed_targets = []
    entries = list(directory.iterdir())
    if any(not p.is_file() or p.is_symlink() for p in entries) or {p.name for p in entries} != set(expected):
        raise ValueError("artifact directory does not match the manifest")
    for name, digest in expected.items():
        if not re.fullmatch(r"pydostoevsky-[A-Za-z0-9_.]+-[A-Za-z0-9_.]+-[A-Za-z0-9_.]+-[A-Za-z0-9_.]+\.whl", name):
            raise ValueError(f"invalid wheel filename: {name}")
        if not name.startswith(f"pydostoevsky-{version}-"):
            raise ValueError(f"wheel filename version mismatch: {name}")
        if not isinstance(digest, str) or not re.fullmatch(r"[0-9a-f]{64}", digest):
            raise ValueError(f"invalid SHA-256 for {name}")
        path = directory / name
        with open_regular(path) as artifact:
            actual_digest = hashlib.file_digest(artifact, "sha256").hexdigest()
            if actual_digest != digest:
                raise ValueError(f"digest mismatch: {name}")
            artifact.seek(0)
            with zipfile.ZipFile(artifact) as wheel:
                names = wheel.namelist()
                if len(names) > MAX_MEMBERS:
                    raise ValueError(f"too many wheel members: {name}")
                if any(info.file_size > MAX_MEMBER_BYTES for info in wheel.infolist()) or sum(info.file_size for info in wheel.infolist()) > MAX_TOTAL_BYTES:
                    raise ValueError(f"wheel expanded size limit exceeded: {name}")
                if len(names) != len(set(names)):
                    raise ValueError(f"duplicate wheel members: {name}")
                if any("\\" in n or n.startswith("/") or any(part in (".", "..") for part in n.split("/")) for n in names):
                    raise ValueError(f"unsafe wheel member path: {name}")
                for info in wheel.infolist():
                    mode = info.external_attr >> 16 if info.create_system == 3 else 0
                    kind = stat.S_IFMT(mode)
                    if info.is_dir() or kind not in (0, stat.S_IFREG):
                        raise ValueError(f"non-regular wheel member: {info.filename}")
                dist_infos = {n.split("/", 1)[0] for n in names if n.split("/", 1)[0].endswith(".dist-info")}
                expected_info = f"pydostoevsky-{version}.dist-info"
                if dist_infos != {expected_info}:
                    raise ValueError(f"expected one distribution metadata directory: {name}")
                metadata = f"{expected_info}/METADATA"
                if metadata not in names or wheel.getinfo(metadata).file_size > 1024 * 1024:
                    raise ValueError(f"missing or oversized distribution metadata: {name}")
                wheel_info = f"{expected_info}/WHEEL"
                record = f"{expected_info}/RECORD"
                if any(item not in names or wheel.getinfo(item).file_size > 1024 * 1024 for item in (wheel_info, record)):
                    raise ValueError(f"missing or oversized WHEEL/RECORD: {name}")
                wheel_msg = BytesParser().parsebytes(wheel.read(wheel_info))
                filename_tag = "-".join(name[:-4].split("-")[-3:])
                observed_targets.append(filename_tag)
                if wheel_msg.get_all("Tag") != [filename_tag]:
                    raise ValueError(f"wheel tag mismatch: {name}")
                rows = list(csv.reader(io.StringIO(wheel.read(record).decode("utf-8")), strict=True))
                if any(len(row) != 3 for row in rows) or len(rows) != len(names):
                    raise ValueError(f"invalid RECORD: {name}")
                listed = {row[0]: (row[1], row[2]) for row in rows}
                if len(listed) != len(rows) or set(listed) != set(names) or listed.get(record) != ("", ""):
                    raise ValueError(f"RECORD member mismatch: {name}")
                total_read = 0
                for member in names:
                    if member == record:
                        continue
                    sha = hashlib.sha256()
                    length = 0
                    with wheel.open(member) as content:
                        while chunk := content.read(1024 * 1024):
                            length += len(chunk)
                            total_read += len(chunk)
                            if length > MAX_MEMBER_BYTES or total_read > MAX_TOTAL_BYTES:
                                raise ValueError(f"wheel expanded size limit exceeded: {name}")
                            sha.update(chunk)
                    digest64 = base64.urlsafe_b64encode(sha.digest()).rstrip(b"=").decode("ascii")
                    if listed[member] != ("sha256=" + digest64, str(length)):
                        raise ValueError(f"RECORD digest mismatch: {member}")
                msg = BytesParser().parsebytes(wheel.read(metadata))
                if msg.get_all("Name") != ["pydostoevsky"] or msg.get_all("Version") != [version]:
                    raise ValueError(f"wheel identity mismatch: {name}")
    if len(observed_targets) != len(set(observed_targets)) or set(observed_targets) != set(targets):
        raise ValueError("wheel tags do not match the declared target set")
    return len(entries)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("manifest", type=Path)
    args = parser.parse_args()
    try:
        count = verify(args.directory, args.manifest)
    except (OSError, ValueError, csv.Error, UnicodeError, zipfile.BadZipFile) as exc:
        parser.exit(1, f"wheel verification failed: {exc}\n")
    print(f"verified {count} wheel(s); manifest authentication is separate")


if __name__ == "__main__":
    main()
