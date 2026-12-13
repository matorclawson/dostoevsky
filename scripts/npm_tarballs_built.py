#!/usr/bin/env python3
"""Packs the two npm packages (the Node addon, the WebAssembly module) and writes down what the tarballs are.

  npm_tarballs_built.py --into DIR --addon SYSTEM=FILE [--addon SYSTEM=FILE ...] --module FILE
                        [--addon-name NAME --wasm-name NAME] [--npm npm] [--node node]

It lays each package out (scripts/node_package_staged.py, scripts/wasm_package_staged.py), runs `npm pack` on it
with npm set to offline, installs each tarball into an empty directory, also offline, uses it once from there, and
writes DIR/TARBALLS.json and DIR/TARBALLS.txt: each tarball's name, version, size, SHA-256 and npm integrity
(SHA-512), every file in it with its size and SHA-256, the versions of the tools, the newest glibc symbol version
a Linux library needs, and whether the installed tarball worked.

**Nothing is published and no registry is asked.** There is no token here and none is read. Without the two
names the tarballs are those of the repository's manifests: a placeholder name, marked private, which npm refuses
to publish. With --addon-name and --wasm-name the manifests inside the tarballs carry those names and are not
marked private: such a tarball can be published by whoever has the right to the name, with `npm publish FILE`.
The repository's manifests are not changed either way.

Exit status: 0 both tarballs are packed, installed, used and written down; 1 otherwise.
"""
import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
LIMIT = 300
NAME = re.compile(r"^(@[a-z0-9][a-z0-9._-]*/)?[a-z0-9][a-z0-9._-]*$")

ADDON_USE = """
const fs = require('node:fs'), os = require('node:os'), path = require('node:path');
const dostoevsky = require(process.argv[2]);
const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-tarball-'));
try {
  const store = dostoevsky.open(dir, { node: 'a', nodes: ['a'], topics: { events: 1 } });
  const r = store.publish('events', { key: 'k', value: 'v', id: 'one' });
  const back = store.read('events', r.partition, r.offset);
  store.close();
  if (back.value.toString() !== 'v' || back.id !== 'one' || dostoevsky.testSeam !== undefined) process.exit(3);
  console.log('ok');
} finally {
  fs.rmSync(dir, { recursive: true, force: true });
}
"""

WASM_USE = """
const { open } = await import(process.argv[2] + '/node');
const codec = open();
if (codec.crc32c(new TextEncoder().encode('123456789')) !== 0xe3069283) process.exit(3);
const frame = codec.frameAppend(6, new TextEncoder().encode('w'));
if (codec.frameRead(frame).verdict !== 'ok') process.exit(3);
console.log('ok');
"""


class Failed(Exception):
    pass


def run(command, **kwargs):
    done = subprocess.run(command, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, timeout=LIMIT, **kwargs)
    if done.returncode != 0:
        raise Failed("%s: exit %d\n%s%s" % (" ".join(command[:3]), done.returncode, done.stdout, done.stderr))
    return done.stdout


def offline(scratch):
    """An environment for npm with no network, no token and nothing of the caller's configuration."""
    env = {k: v for k, v in os.environ.items() if not re.match(r"(?i)^(npm_|node_auth|DOSTOEVSKY_)", k)}
    env.update(
        HOME=scratch,
        npm_config_cache=os.path.join(scratch, "npm-cache"),
        npm_config_userconfig=os.path.join(scratch, "npmrc"),
        npm_config_globalconfig=os.path.join(scratch, "npmrc-global"),
        npm_config_offline="true",
        npm_config_audit="false",
        npm_config_fund="false",
        npm_config_update_notifier="false",
        npm_config_ignore_scripts="true",
        PYTHONDONTWRITEBYTECODE="1",
    )
    return env


def sha256(data):
    return hashlib.sha256(data).hexdigest()


def renamed(stage, name):
    """The staged manifest under a name that can be published: the name set, the private mark taken out."""
    path = os.path.join(stage, "package.json")
    with open(path) as f:
        manifest = json.load(f)
    manifest["name"] = name
    manifest.pop("private", None)
    with open(path, "w") as f:
        json.dump(manifest, f, indent=2)
        f.write("\n")


def described(tarball):
    """What a tarball is: its own digests and every file in it."""
    with open(tarball, "rb") as f:
        data = f.read()
    files = []
    with tarfile.open(tarball, "r:gz") as tar:
        for member in sorted(tar.getmembers(), key=lambda m: m.name):
            if not member.isfile():
                raise Failed("%s holds %s, which is not a plain file" % (tarball, member.name))
            content = tar.extractfile(member).read()
            files.append({"path": member.name, "size": member.size, "sha256": sha256(content)})
        manifest = json.load(tar.extractfile("package/package.json"))
    return {
        "file": os.path.basename(tarball),
        "name": manifest["name"],
        "version": manifest["version"],
        "private": bool(manifest.get("private", False)),
        "size": len(data),
        "sha256": sha256(data),
        "integrity": "sha512-" + base64.b64encode(hashlib.sha512(data).digest()).decode(),
        "files": files,
    }


def glibc_floor(library):
    """The newest glibc symbol version a library asks for, as `objdump -T` names it, or why it was not read."""
    objdump = shutil.which("objdump")
    if not objdump:
        return "not read: objdump is not there"
    try:
        symbols = run([objdump, "-T", library])
    except Failed as e:
        return "not read: " + str(e).splitlines()[0]
    versions = set(re.findall(r"GLIBC_(\d+(?:\.\d+)+)", symbols))
    if not versions:
        return "none named"
    return "GLIBC_" + max(versions, key=lambda v: tuple(int(n) for n in v.split(".")))


def version(command):
    try:
        return run(command).strip().splitlines()[0]
    except (Failed, OSError, IndexError) as e:
        return "not read: %s" % str(e).splitlines()[0]


def main():
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--into", required=True)
    parser.add_argument("--addon", action="append", default=[], metavar="SYSTEM=FILE")
    parser.add_argument("--module", required=True)
    parser.add_argument("--addon-name")
    parser.add_argument("--wasm-name")
    parser.add_argument("--npm", default="npm")
    parser.add_argument("--node", default="node")
    args = parser.parse_args()

    if bool(args.addon_name) != bool(args.wasm_name):
        print("npm_tarballs_built: give both names or neither", file=sys.stderr)
        return 1
    for name in (args.addon_name, args.wasm_name):
        if name and (not NAME.match(name) or len(name) > 214):
            print("npm_tarballs_built: %r is not a name npm takes" % name, file=sys.stderr)
            return 1
    # npm flattens @scope/name into scope-name in the tarball basename.
    def pack_name(name):
        return name.removeprefix("@").replace("/", "-")

    if args.addon_name and pack_name(args.addon_name) == pack_name(args.wasm_name):
        print("npm_tarballs_built: the two packages need distinct tarball names", file=sys.stderr)
        return 1
    if os.path.exists(args.into) and os.listdir(args.into):
        print("npm_tarballs_built: %s is not empty" % args.into, file=sys.stderr)
        return 1
    into = os.path.abspath(args.into)
    work = os.path.join(into, "work")
    os.makedirs(work)
    env = offline(work)
    python = sys.executable or "python3"

    try:
        stages = {"addon": os.path.join(work, "stage-addon"), "wasm": os.path.join(work, "stage-wasm")}
        command = [python, os.path.join(ROOT, "scripts", "node_package_staged.py"), "--into", stages["addon"]]
        for addon in args.addon:
            command += ["--addon", addon]
        run(command, env=env)
        run([python, os.path.join(ROOT, "scripts", "wasm_package_staged.py"), "--into", stages["wasm"], "--module", args.module], env=env)
        if args.addon_name:
            renamed(stages["addon"], args.addon_name)
            renamed(stages["wasm"], args.wasm_name)

        tarballs, packed_paths = {}, {}
        for kind, stage in stages.items():
            pack_dir = os.path.join(work, "pack-" + kind)
            os.makedirs(pack_dir)
            packed = json.loads(run([args.npm, "pack", "--json", "--pack-destination", pack_dir], cwd=stage, env=env))
            if len(packed) != 1:
                raise Failed("npm pack answered with %d tarballs for the %s package" % (len(packed), kind))
            filename = packed[0]["filename"]
            if not filename or os.path.basename(filename) != filename:
                raise Failed("npm pack returned an invalid filename for the %s package" % kind)
            packed_paths[kind] = os.path.join(pack_dir, filename)
            tarballs[kind] = described(packed_paths[kind])
            if tarballs[kind]["integrity"] != packed[0].get("integrity", tarballs[kind]["integrity"]):
                raise Failed("npm's integrity of %s is not the SHA-512 of the file" % packed[0]["filename"])

        if tarballs["addon"]["file"] == tarballs["wasm"]["file"]:
            raise Failed("the two packages produced the same tarball filename")
        for kind, tarball in tarballs.items():
            shutil.copyfile(packed_paths[kind], os.path.join(into, tarball["file"]))

        # Each tarball installed by itself into an empty directory, with no network, and used once from there.
        for kind, tarball in tarballs.items():
            app = os.path.join(work, "app-" + kind)
            os.makedirs(app)
            with open(os.path.join(app, "package.json"), "w") as f:
                json.dump({"name": "app", "version": "0.0.0", "private": True}, f)
            run([args.npm, "install", "--no-save", os.path.join(into, tarball["file"])], cwd=app, env=env)
            program = os.path.join(app, "use.js" if kind == "addon" else "use.mjs")
            with open(program, "w") as f:
                f.write(ADDON_USE if kind == "addon" else WASM_USE)
            said = run([args.node, program, tarball["name"]], cwd=app, env=env).strip()
            if said != "ok":
                raise Failed("the installed %s said %r" % (tarball["file"], said))
            tarball["installed and used"] = "ok, offline, with %s" % version([args.node, "--version"])

        floors = {}
        for addon in args.addon:
            system, _, path = addon.partition("=")
            floors[system] = glibc_floor(path) if system.startswith("linux-") else "not a Linux library"
        with open(os.path.join(ROOT, "VERSION")) as f:
            repository_version = f.read().strip()
        record = {
            "published": False,
            "names": "given: these tarballs can be published" if args.addon_name else "the repository's placeholders, marked private: npm refuses to publish these",
            "version of the repository": repository_version,
            "commit": version(["git", "-C", ROOT, "rev-parse", "HEAD"]),
            "tools": {
                "node": version([args.node, "--version"]),
                "npm": version([args.npm, "--version"]),
                "rustc": version(["rustc", "--version"]),
                "cargo": version(["cargo", "--version"]),
            },
            "newest glibc symbol version each Linux library needs (objdump -T)": floors,
            "tarballs": [tarballs["addon"], tarballs["wasm"]],
        }
        for tarball in record["tarballs"]:
            if tarball["version"] != repository_version:
                raise Failed("%s has version %s and VERSION says %s" % (tarball["file"], tarball["version"], repository_version))
            if tarball["private"] == bool(args.addon_name):
                raise Failed("%s is %smarked private" % (tarball["file"], "" if tarball["private"] else "not "))
    except (Failed, OSError, ValueError, KeyError, subprocess.TimeoutExpired, tarfile.TarError) as e:
        print("npm_tarballs_built: %s" % e, file=sys.stderr)
        return 1
    finally:
        shutil.rmtree(work, ignore_errors=True)

    with open(os.path.join(into, "TARBALLS.json"), "w") as f:
        json.dump(record, f, indent=2)
        f.write("\n")
    lines = ["NOT PUBLISHED. No registry was asked and no token was read.", "names: " + record["names"], ""]
    lines += ["commit: " + record["commit"], "version: " + repository_version]
    lines += ["%s: %s" % (tool, said) for tool, said in record["tools"].items()]
    lines += ["glibc, %s: %s" % (system, floor) for system, floor in sorted(floors.items())]
    for tarball in record["tarballs"]:
        lines += ["", "%s  (%s@%s, %d bytes)" % (tarball["file"], tarball["name"], tarball["version"], tarball["size"])]
        lines += ["  sha256     " + tarball["sha256"], "  integrity  " + tarball["integrity"]]
        lines += ["  installed and used: " + tarball["installed and used"]]
        lines += ["  %s  %8d  %s" % (f["sha256"], f["size"], f["path"]) for f in tarball["files"]]
    with open(os.path.join(into, "TARBALLS.txt"), "w") as f:
        f.write("\n".join(lines) + "\n")
    print("\n".join(lines))
    return 0


if __name__ == "__main__":
    sys.exit(main())
