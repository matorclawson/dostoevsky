"""Old-format boundary and damaged-header check for compartments.

  compat_boundary.py OLD_MODULE_DIR NEW_MODULE_DIR

Each directory holds a pydostoevsky sdk18 module. Synthetic records only. Exit 0 if every check holds.
"""
import hashlib
import json
import os
import subprocess
import sys
import tempfile

COUNTS = (0, 1, 31, 32, 33, 70)
KEY = "bytes([4]) * 32"

WRITE = f"""
import sys, pydostoevsky
c = pydostoevsky.Vault.open(sys.argv[1]).create_new("a", {KEY})
for i in range(int(sys.argv[2])):
    c.put_many(b"lab/doc/k%d\\t1\\talpha\\n" % i)
c.close()
"""
READ = f"""
import sys, pydostoevsky
c = pydostoevsky.Vault.open(sys.argv[1]).open_existing("a", {KEY})
print(len(c.search("alpha", 100)))
c.close()
"""
OPEN = f"""
import json, sys, pydostoevsky
v = pydostoevsky.Vault.open(sys.argv[1])
way = sys.argv[2]
try:
    if way == "open_existing":
        v.open_existing("a", {KEY})
    elif way == "create_new":
        v.create_new("a", {KEY})
    elif way == "compartment":
        v.compartment("a", {KEY})
    else:
        v.compartment("a", {KEY}, persistent=(way == "persistent"))
    print(json.dumps({{"opened": True}}))
except Exception as e:
    print(json.dumps({{"opened": False, "error": getattr(e, "code", None) or str(e)}}))
"""
WAYS = ("open_existing", "compartment", "persistent", "not_persistent", "create_new")


def run(module, code, *args):
    code = ("import sys, pathlib, pydostoevsky as mod\n"
            "if pathlib.Path(mod.__file__).resolve().parent != pathlib.Path("+repr(module)+").resolve(): raise RuntimeError('wrong module')\n")+code
    done = subprocess.run([sys.executable, "-B", "-c", code, *args], env=dict(os.environ, PYTHONPATH=module),
                          capture_output=True, text=True, check=True)
    return done.stdout.strip()


def digest(root):
    out = {}
    for base, _, files in os.walk(root):
        for name in files:
            path = os.path.join(base, name)
            with open(path, "rb") as f:
                out[os.path.relpath(path, root)] = hashlib.sha256(f.read()).hexdigest()
    return out


def attempt(new, path, label, way):
    before = digest(path)
    result = json.loads(run(new, OPEN, path, way))
    unchanged = digest(path) == before
    ok = not result["opened"] and unchanged
    print(f"{label}\t{way}\trefused={not result['opened']}\tfiles_unchanged={unchanged}\t{result.get('error', '')}")
    return ok and (way=="create_new" or result.get("error")=="CorruptWalHeader")


def main():
    old, new = (os.path.abspath(p) for p in sys.argv[1:3])
    ok = True
    with tempfile.TemporaryDirectory() as scratch:
        for n in COUNTS:
            path = os.path.join(scratch, f"old-{n}")
            run(old, WRITE, path, str(n))
            for way in WAYS:
                ok &= attempt(new, path, f"f044dcc7 commits={n}", way)
            read = int(run(old, READ, path))
            print(f"f044dcc7 commits={n}\told build reads afterwards\t{read} rows")
            ok &= read == n
        # The current format with one header byte changed: refused, nothing rewritten.
        for offset in (0, 8, 64, 512):
            path = os.path.join(scratch, f"damaged-{offset}")
            run(new, WRITE, path, "3")
            assert run(new, READ, path) == "3"
            with open(os.path.join(path, "a.wal"), "r+b") as f:
                f.seek(offset)
                byte = f.read(1)
                f.seek(offset)
                f.write(bytes([byte[0] ^ 0xFF]))
            # Require all four recorded refusal cases for this pinned revision.
            for way in ("open_existing", "compartment"):
                before = digest(path)
                result = json.loads(run(new, OPEN, path, way))
                expected = "CorruptWalHeader" if offset in (0,8) else "CorruptWalTail"
                ok &= not result["opened"] and digest(path)==before and result.get("error")==expected
                print(f"current format, byte {offset} flipped\t{way}\trefused={not result['opened']}"
                      f"\tfiles_unchanged={digest(path) == before}\t{result.get('error', '')}")
    print("boundary checks", "PASS" if ok else "FAIL")
    return 0 if ok else 1


if __name__ == "__main__":
    sys.exit(main())
