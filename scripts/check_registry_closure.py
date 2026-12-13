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


def is_internal(name):
    return name == "dostoevsky" or name.startswith("dostoevsky-")


def check_extra_dependencies(manifest, name, workspace_deps):
    # Internal packages must use the reviewed, unrenamed normal-dependency
    # edges. Check all Cargo dependency sections, including target tables.
    sections = [(kind, manifest.get(kind, {})) for kind in
                ("dependencies", "dev-dependencies", "build-dependencies")]
    for target, config in manifest.get("target", {}).items():
        sections.extend((f"target {target} {kind}", config.get(kind, {})) for kind in
                        ("dependencies", "dev-dependencies", "build-dependencies"))
    for section, deps in sections:
        for key, spec in deps.items():
            package = spec.get("package", key) if isinstance(spec, dict) else key
            if isinstance(spec, dict) and spec.get("workspace") is True:
                shared = workspace_deps.get(key, {})
                if isinstance(shared, dict):
                    package = shared.get("package", package)
            internal = is_internal(key) or is_internal(package)
            if internal and (section != "dependencies" or key != package):
                raise ValueError(f"{name}: unexpected internal dependency {key} in {section}")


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
        check_extra_dependencies(manifest, name, workspace["dependencies"])
        deps = manifest.get("dependencies", {})
        internal = {key for key in deps if is_internal(key)}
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
