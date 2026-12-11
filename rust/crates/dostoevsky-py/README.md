# The Python binding

The node of the Rust engine as the Python module `dostoevsky_engine`: open a store, publish, read, commit. It runs the
engine inside the Python process; there is no server. One build serves every CPython from 3.10 on (the stable ABI).

Import name `dostoevsky_engine`; the install name, once there is a package, is `dostoevsky-engine`. The bare name
`dostoevsky` on PyPI is an unrelated package with that import name, and this module never uses it, so both can be
installed together. The network client is the separate package `dostoevsky-client` (`clients/python`).

```python
import dostoevsky_engine

with dostoevsky_engine.open("data", node="a", nodes=["a"], topics={"events": 1}, segmented=True) as node:
    record = node.publish("events", b"hello", key="user-7", id="request-41")
    print(record.offset, record.time_ns)

    records, following = node.read_batch("events", 0, 0, records=100, bytes=1 << 20)
    node.commit_batch("events", 0, "billing", 0, following, b"state after them")
    print(node.position("events", 0, "billing"))        # (1, b'state after them')

    try:
        node.read("events", 0, following)
    except dostoevsky_engine.Error as e:
        print(e.code, e)                                 # empty offset at end of log
```

## Build and test

From the repository root, with the toolchain of `rust/rust-toolchain.toml` and Python 3.10 or later:

```sh
make python-binding-test
```

It builds the module twice into `.dev/python/plain` and `.dev/python/seam`, each as `dostoevsky_engine.abi3.so`, runs
`tests/test_binding.py` against both, and on Linux compares the binding with the Go engine. To use the module, put
`.dev/python/plain` on `PYTHONPATH`, or copy the file from it.

`make python-wheel` writes the package into `dist/python`: a wheel for the platform it runs on (Linux ARM64 or
macOS ARM64) and a source distribution, which builds the module with cargo where there is no wheel.
`make python-wheel-test` installs both into fresh virtual environments and runs the tests against the installed
module. Nothing is published yet.

By hand: `cd rust && cargo build --profile addon -p dostoevsky-py`, then copy `libdostoevsky_py.so` (on macOS
`libdostoevsky_py.dylib`) from `.dev/rust-target/addon/` to `dostoevsky_engine.abi3.so`. The profile `addon` is the
release profile without the strip of the finished library: the loader of macOS 27 refuses a library that a release
build stripped ("mis-aligned LINKEDIT string pool").

## Calls

| Call | Returns | Engine |
| --- | --- | --- |
| `open(dir, *, node, nodes, topics, segmented=False)` | `Node` | `Open`, `OpenSegmented` |
| `Node.publish(topic, value=None, *, key="", id="")` | `Record` | `Publish` |
| `Node.publish_batch([(topic, value, key, id), ...])` | list of `Record` | `PublishBatch` |
| `Node.read(topic, partition, offset)` | `Record` | `Read`, without waiting |
| `Node.read_batch(topic, partition, offset, *, records, bytes)` | `(records, next)` | `ReadBatch`, without waiting |
| `Node.position(topic, partition, group)` | `(next, state)` | `Position` |
| `Node.commit(topic, partition, group, offset, state=None)` | | `Commit` |
| `Node.commit_batch(topic, partition, group, offset, next, state=None)` | | `CommitBatch` |
| `Node.verify()` | | `VerifySegments` |
| `Node.truncated` | `(at, bytes)` | `Truncated` |
| `Node.close()`, and `with` | | `Close` |

A `Record` has `topic`, `partition`, `offset`, `key`, `value`, `id` and `time_ns` (nanoseconds since the Unix
epoch), and cannot be changed.

- **Values and states are `bytes`,** or `None`. The engine keeps a record published with no value apart from one
  published with an empty value, and so does the module. Topics, keys, IDs and groups are `str`.
- **A refusal of the engine is `dostoevsky_engine.Error`.** Its `code` is the engine's name for the refusal, the one the
  conformance driver reports: `invalid`, `limit`, `owner`, `closed`, `conflict`, `expired`, `empty`,
  `journal_full`, `corrupt_log`, `upgrade_required` and the others of `cmd/dost-conform/README.md`, or `other` for
  an error no caller can test for. Its text is the engine's message. An argument of the wrong type is Python's own
  `TypeError`, `ValueError` or `OverflowError`, raised before the engine is called.
- **Threads.** Every call releases the interpreter while the engine works, and a node may be used from several
  threads at once: publishes made together share a sync, as in the engine.
- **Nothing waits.** A read at the end of the log is refused with `empty`, and so is `read_batch`: it does not
  return an empty list. A loop that consumes catches that refusal to know it has caught up. A call cannot be
  interrupted; none of them blocks on anything but the disk.
- **Close a node when done with it;** `with` does. A directory has one open writer, and an open node keeps the
  directory. A node that is let go of without `close` is closed when Python frees it, which CPython does as soon as
  the last reference to it is gone; a node caught in a reference cycle, or still alive when the interpreter exits,
  is closed later or not at all, so do not rely on it. What a publish or a commit returned for is on disk either
  way.

What the engine has and the module does not: `rust/PORT-NOTES.md`, row 14a.

## The comparison with the Go engine

There is no Go binding. The reference is the Go engine, through its conformance driver `cmd/dost-conform`.
`tests/driver.py` is the same driver written over this module: it reads the driver's request lines and writes its
reply lines, as Go's `encoding/json` writes them. `scripts/python_binding_compare.py` then

- runs `scripts/differential.py`, unchanged, on the stock traces `publish-read-commit` and `node-edges`, in the
  legacy and the segmented format, with the retention requests taken out for both engines (the module has no
  retention): every reply must be the same bytes but for the text of an error's message, and the two directory trees
  the same bytes;
- has both write a store from the same requests, then each open the store the other wrote, read all of it and write
  more, then each open its own again; after each round the replies and the trees must be the same bytes.

Bytes can only be equal with the engine's clock and random source fixed. The `seam` cargo feature adds
`dostoevsky_engine._seam.fix(start, step, seed)` and `restore()` for that. It is off in a normal build: the module that
`.dev/python/plain` holds has no `_seam`.
