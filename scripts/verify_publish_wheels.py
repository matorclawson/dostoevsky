#!/usr/bin/env python3
"""Check an explicitly enumerated wheel set against a release-owner manifest.

This checks artifact bytes and metadata; it does not authenticate the manifest
or authorize a release. Those checks belong to the release handoff.
"""
import argparse
import hashlib
import json
import re
import zipfile
from email.parser import BytesParser
from pathlib import Path


def unique_object(pairs):
    result = {}
    for key, value in pairs:
        if key in result:
            raise ValueError(f"duplicate manifest key: {key}")
        result[key] = value
    return result


def verify(directory, manifest_path):
    if directory.is_symlink() or manifest_path.is_symlink():
        raise ValueError("symlinked directory or manifest")
    manifest = json.loads(manifest_path.read_text(encoding="utf-8"), object_pairs_hook=unique_object)
    if not isinstance(manifest, dict) or set(manifest) != {"version", "wheels"} or not isinstance(manifest["wheels"], dict) or not manifest["wheels"]:
        raise ValueError("expected version and a nonempty wheels mapping")
    version = manifest["version"]
    if not isinstance(version, str) or not re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+", version):
        raise ValueError("invalid release version")
    expected = manifest["wheels"]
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
        with path.open("rb") as artifact:
            actual_digest = hashlib.file_digest(artifact, "sha256").hexdigest()
            if actual_digest != digest:
                raise ValueError(f"digest mismatch: {name}")
            artifact.seek(0)
            with zipfile.ZipFile(artifact) as wheel:
                names = wheel.namelist()
                if len(names) != len(set(names)):
                    raise ValueError(f"duplicate wheel members: {name}")
                if any("\\" in n or n.startswith("/") or any(part in (".", "..") for part in n.split("/")) for n in names):
                    raise ValueError(f"unsafe wheel member path: {name}")
                dist_infos = {n.split("/", 1)[0] for n in names if n.split("/", 1)[0].endswith(".dist-info")}
                expected_info = f"pydostoevsky-{version}.dist-info"
                if dist_infos != {expected_info}:
                    raise ValueError(f"expected one distribution metadata directory: {name}")
                metadata = f"{expected_info}/METADATA"
                if metadata not in names or wheel.getinfo(metadata).file_size > 1024 * 1024:
                    raise ValueError(f"missing or oversized distribution metadata: {name}")
                msg = BytesParser().parsebytes(wheel.read(metadata))
                if msg.get_all("Name") != ["pydostoevsky"] or msg.get_all("Version") != [version]:
                    raise ValueError(f"wheel identity mismatch: {name}")
    return len(entries)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("manifest", type=Path)
    args = parser.parse_args()
    try:
        count = verify(args.directory, args.manifest)
    except (OSError, ValueError, zipfile.BadZipFile) as exc:
        parser.exit(1, f"wheel verification failed: {exc}\n")
    print(f"verified {count} wheel(s); manifest authentication is separate")


if __name__ == "__main__":
    main()
