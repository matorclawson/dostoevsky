# Dostoevsky for Node

A Node package for the same Dostoevsky project as the Python and Rust packages: a store of the Rust engine,
opened and used from JavaScript in the same process. The library speaks Node-API, the C
interface Node keeps stable across its releases, so one build serves every Node from 18 on. Its declarations of
that interface are written out in `src/napi.rs`: the crate uses no outside crate and needs no Node headers.

```js
const dostoevsky = require('./index.js');

const store = dostoevsky.open('data', { node: 'a', nodes: ['a'], topics: { events: 1 } });
const record = store.publish('events', { key: 'k', value: 'hello', id: 'request-1' });
store.read('events', record.partition, record.offset);      // { topic, partition, offset, key, value, id, time }
store.commit('events', 0, 'workers', record.offset, 'state after it');
store.position('events', 0, 'workers');                     // { next: 1, state: <Buffer ...> }
store.close();
```

| Call | Does |
| --- | --- |
| `open(dir, { segmented, node, nodes, topics })` | opens the store in `dir`, creating it when there is none; `store.truncated` is what recovery cut off |
| `store.publish(topic, { key, value, id })` | stores one record and returns it once it is durable; an `id` given again with the same key and value returns the record stored the first time, and with other content is refused with `conflict` |
| `store.read(topic, partition, offset)` | the record at an offset |
| `store.position(topic, partition, group)` | the group's next offset and its state |
| `store.commit(topic, partition, group, offset, state)` | moves the group past one record and replaces its state |
| `store.commitBatch(topic, partition, group, offset, next, state)` | the same over several records |
| `store.close()` | closes the store; every later call is refused with `closed` |

A value or a state is a `Buffer`, a `Uint8Array`, a string (stored as UTF-8) or `null`; it comes back as a `Buffer`
or `null`. The legacy journal keeps no value apart from an empty one; a segmented store reads both back as
empty, as the Go engine does. A record's `time` is nanoseconds since the Unix epoch, as
a `BigInt`. `index.d.ts` has the types.

**Errors.** What the engine refuses is thrown as an `Error` whose `code` is the engine's name for it, the same
names the conformance driver reports: `invalid`, `closed`, `conflict`, `empty`, `expired`, `limit`, `owner`,
`journal_full`, `corrupt_log`, `upgrade_required`, `segmented_journal` and the rest, and `other` for a failure
without a name. An argument of the wrong type is a `TypeError` and never reaches the engine. So is a string that
holds half of a surrogate pair, wherever a string is taken (a directory, a name, a topic, a key, an ID, a group, a
value or a state given as a string): it has no UTF-8 form, and stored with U+FFFD in its place it would be another
string, so that two IDs differing only there would be taken for one.

**Every call is synchronous** and runs on the JavaScript thread: `publish` returns when its record is on disk, and
nothing else in the program runs until then.

## Build and test

```sh
make node-binding-test     # from the repository root: needs cargo, go and node
```

It builds the library with the `test-seam` feature into `.dev/node/dostoevsky.node` and runs:

- `test/binding.test.js`: every call and every refusal, in both storage formats;
- `test/cross.test.js`: the Go engine (through `cmd/dost-conform`) opens a store the addon wrote and the addon
  opens it again, and the other way around, with records, IDs and group state compared at each step;
- `test/example.test.js`: the example of [the users' page](../../../docs/node.md) runs, prints what the page says,
  and is shown there as it is in the file;
- on Linux, `scripts/differential.py` with `test/driver.js`, a conformance driver written over this interface,
  beside the Go driver and the Rust driver on `traces/binding-surface.json`: the bytes of every reply and of
  every file the three write must be the same.

To use the addon elsewhere, build it without the seam and put the library beside `index.js` under the name Node
loads, or name it in `DOSTOEVSKY_NODE_ADDON`:

```sh
python3 scripts/node_addon_built.py --into rust/crates/dostoevsky-node
```

## The package

`package.json` beside `index.js` describes an npm package of the addon: `index.js`, `index.d.ts` and one compiled
library for each system it was built for, under `prebuilds/<platform>-<arch>/dostoevsky.node`. It has no
dependency and no install script, and installing it downloads nothing. The repository's development manifest is
private; the native release package is named `dostoevsky`. Linux x64 is currently
unsupported. A Linux x64 build and offline package smoke have passed on one Ubuntu runner and Node version;
this limited check does not establish broader compatibility or a released artifact.

`index.js` looks for the library in this order: the file `DOSTOEVSKY_NODE_ADDON` names; `dostoevsky.node` beside
`index.js`, where the build command above puts it; the package's `prebuilds` directory. On a system the package
has no library for, and on Linux without glibc (Alpine), loading throws an `Error` that names the system, the
systems the package has, and the build command.

```sh
make node-package-test     # needs cargo, python3, node and npm; no network
```

It builds the library without the test seam, lays the package out (`scripts/node_package_staged.py`), packs it
with `npm pack`, installs the tarball into an empty directory with npm's `offline` setting, and there: checks that
the tarball holds the six files and nothing else, runs `examples/node-addon/quickstart.js` against the installed
copy, imports it from an ES module, and takes the library away to see the error.

`make npm-tarballs` packs this package and the WebAssembly module's into `.dev/npm/out`, installs each tarball
with no network, uses it once, and writes `TARBALLS.txt` there: each tarball's SHA-256 and npm integrity, every
file it holds, the tools' versions and the newest glibc symbol version the Linux library needs. It publishes
nothing, asks no registry and reads no token.

`make npm-tarballs-test` runs `test/tarballs.test.js` on the script behind it: the record with names and without,
checked against the files, and each refusal (one name without the other, a name npm does not take, two names the
same, a directory that is not empty, a library or a module that is not one, a version unlike `VERSION`).

The `test-seam` feature adds `testSeam.fixInputs(start, step, seed)` and `testSeam.advance(nanoseconds)`, which set
the engine's clock and random source for the whole process. They exist so that two engines can be made to write
the same bytes; a library built without the feature does not have them.

## Not exposed

- Reads that wait for a record, batches (`publish_batch`, `read_batch`), retention, backup, migration,
  verification, inspection, repair and upgrade, the workflow store, the server and the peers.
- Keys and IDs that are not valid UTF-8, which both engines refuse in a publish anyway. A JavaScript string that
  holds half of a surrogate pair is refused with a `TypeError`.
- Offsets beyond 2^53 - 1: an offset is a JavaScript number.
- Asynchronous calls. Nothing here returns a promise.
- Windows: the engine is not built there, and the library is linked as Linux and macOS link one.
- Publishing from this checkout: its development manifest is marked private.

Release builds use the checked-in Cargo lockfile. With vendored or cached dependencies, pass `--offline` to `scripts/node_addon_built.py` to prevent Cargo network access.
