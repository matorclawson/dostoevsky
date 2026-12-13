#!/usr/bin/env python3
"""Check the intended crates.io facade closure without accessing a registry.

Requires Python 3.11 or later. This checks manifests only; it does not prove a
package can be published, resolved or installed from a registry.
"""
import pathlib
import sys
import tomllib

ROOT = pathlib.Path(__file__).resolve().parent.parent
ORDER = ("dostoevsky-format", "dostoevsky-core", "dostoevsky-workflow", "dostoevsky")
EDGES = {
    "dostoevsky-format": set(),
    "dostoevsky-core": {"dostoevsky-format"},
    "dostoevsky-workflow": {"dostoevsky-format", "dostoevsky-core"},
    "dostoevsky": {"dostoevsky-core", "dostoevsky-workflow"},
}


def read(path):
    with path.open("rb") as stream:
        return tomllib.load(stream)


def main():
    workspace = read(ROOT / "rust" / "Cargo.toml")["workspace"]
    version = (ROOT / "VERSION").read_text(encoding="utf-8").strip()
    if workspace["package"]["version"] != version:
        raise ValueError("VERSION and workspace version differ")
    for name in ORDER:
        manifest = read(ROOT / "rust" / "crates" / name / "Cargo.toml")
        package = manifest["package"]
        if package["name"] != name or package.get("version") != {"workspace": True}:
            raise ValueError(f"{name}: unexpected package name or version source")
        deps = manifest.get("dependencies", {})
        internal = {key for key in deps if key.startswith("dostoevsky-")}
        if internal != EDGES[name]:
            raise ValueError(f"{name}: internal dependency set changed: {sorted(internal)}")
        for dep in sorted(internal):
            if deps[dep].get("workspace") is not True:
                raise ValueError(f"{name}: {dep} is not a workspace dependency")
            declared = workspace["dependencies"][dep]
            if declared.get("version") != f"={version}" or declared.get("path") != f"crates/{dep}":
                raise ValueError(f"{dep}: unexpected path or version pin")
        workflow = deps.get("dostoevsky-workflow")
        if name == "dostoevsky" and (not workflow.get("optional") or
                                       manifest.get("features", {}).get("workflow") != ["dep:dostoevsky-workflow"]):
            raise ValueError("facade workflow feature no longer matches the closure")
        print(f"{name} {version}: dependencies {', '.join(sorted(internal)) or '(none)'}")
    print(f"workspace publish setting: {workspace['package'].get('publish', '(unset)')}")
    print("Manifest check only: no registry availability, publication, resolution or install was tested.")


if __name__ == "__main__":
    try:
        main()
    except (KeyError, OSError, TypeError, ValueError, tomllib.TOMLDecodeError) as error:
        print(f"registry closure check failed: {error}", file=sys.stderr)
        sys.exit(1)
