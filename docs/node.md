# Use the Rust engine from Node, and its codec from WebAssembly

Two ways to reach the Rust engine from JavaScript without a server in between:

- **The Node addon** opens a store in your own process. Records are on disk when `publish` returns, as with the
  [embedded library](library.md). Linux and macOS, Node 18 or later.
- **The WebAssembly module** holds the frame format and the [wire protocol](wire-v1.md)'s codec, and no store. It
  runs wherever WebAssembly does, a browser included.

To talk to a running server or gateway instead, use the [clients](clients.md).

Neither is on a package registry yet: both are built from this repository.

## The Node addon

### Build it

From the repository root, with `cargo` and `python3`:

```sh
python3 scripts/node_addon_built.py --into rust/crates/dostoevsky-node
```

This puts `dostoevsky.node` beside `rust/crates/dostoevsky-node/index.js`, which loads it. To keep the library
somewhere else, name it in the environment variable `DOSTOEVSKY_NODE_ADDON`.

### Open a store, publish, read, close

This is [`examples/node-addon/quickstart.js`](../examples/node-addon/quickstart.js):

```js
'use strict';

// Open a store in this process, publish a record, read it back, move a consumer group past it, close.
// Run from the repository root, after building the addon (docs/node.md):
//
//   node examples/node-addon/quickstart.js [directory]

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

const dostoevsky = require('../../rust/crates/dostoevsky-node/index.js');

const dir = process.argv[2] || fs.mkdtempSync(path.join(os.tmpdir(), 'dostoevsky-quickstart-'));

const store = dostoevsky.open(dir, {
  node: 'app',
  nodes: ['app'],
  topics: { orders: 4 },
});

// The key chooses the partition. The record is on disk when publish returns.
const record = store.publish('orders', { key: 'account-42', id: 'order-918', value: 'paid' });
console.log(`published at offset ${record.offset}`);

// A retry with the same ID returns the record stored the first time.
const again = store.publish('orders', { key: 'account-42', id: 'order-918', value: 'paid' });
console.log(`published again: offset ${again.offset}`);

const read = store.read('orders', record.partition, record.offset);
console.log(`read ${read.key} = ${read.value.toString()}`);

// A consumer group's position and its state move together, in one step. The group commits the record only
// if that is where it stands, so running this again on the same directory changes nothing.
if (store.position('orders', record.partition, 'billing').next === record.offset) {
  store.commit('orders', record.partition, 'billing', record.offset, 'invoiced');
}
const position = store.position('orders', record.partition, 'billing');
console.log(`billing is at ${position.next} with state ${position.state.toString()}`);

// What the engine refuses is thrown as an Error with a code.
try {
  store.read('orders', record.partition, record.offset + 1);
} catch (e) {
  console.log(`nothing after it yet: ${e.code}`);
}

store.close();
```

```sh
node examples/node-addon/quickstart.js
```

```text
published at offset 0
published again: offset 0
read account-42 = paid
billing is at 1 with state invoiced
nothing after it yet: empty
```

A record that is read is `{ topic, partition, offset, key, value, id, time }`: `value` is a `Buffer` or `null`, and
`time` is nanoseconds since 1970 as a `BigInt`.

For the segmented format, pass `segmented: true` to `open`; the [storage guide](segmented-recovery.md) says when
to choose it.

### What each call does

| Call | Does |
| --- | --- |
| `open(dir, { segmented, node, nodes, topics })` | Opens the store in `dir` and creates it when there is none. `topics` gives each topic's number of partitions. `store.truncated` is what recovery removed: an append that was interrupted, and so was never acknowledged. |
| `store.publish(topic, { key, value, id })` | Stores one record and returns it once it is durable. The key chooses the partition. |
| `store.read(topic, partition, offset)` | Returns the record at an offset. |
| `store.position(topic, partition, group)` | Returns the group's next offset and its state. |
| `store.commit(topic, partition, group, offset, state)` | Moves the group past one record and replaces its state, in one step. |
| `store.commitBatch(topic, partition, group, offset, next, state)` | The same over the records from `offset` up to `next`. |
| `store.close()` | Closes the store. Closing again does nothing. |

**Values.** A value or a state is a `Buffer`, a `Uint8Array`, a string (stored as UTF-8) or `null`. It comes back
as a `Buffer` or `null`. The single journal keeps "no value" apart from an empty value; a segmented store reads both
back as empty.

**Retries.** Give a record an `id` and publish it again after a failure: the same `id` with the same key and value
returns the record stored the first time, at the same offset. The same `id` with other content is refused with
`conflict`.

**One store per directory.** A second `open` of a directory that is open is refused.

### Errors

What the engine refuses is thrown as an `Error` whose `code` is the engine's name for the refusal:

| `code` | When, for example |
| --- | --- |
| `invalid` | a topic that is not configured, a negative offset, a group name the engine does not accept |
| `empty` | no record at that offset |
| `conflict` | an `id` used again with other content; a commit that does not start at the group's position |
| `limit` | an `id` longer than 256 bytes, a key longer than 4096 |
| `closed` | any call after `close()` |

The other codes (`expired`, `owner`, `journal_full`, `corrupt_log`, `upgrade_required`, `segmented_journal`, ...)
are in `index.d.ts`; `other` is a failure without a name. An argument of the wrong type is a `TypeError`, thrown
before the engine is called. So is a string that holds half of a surrogate pair (`'\ud800'` alone): it has no
UTF-8 form, so it is refused wherever a string is taken.

```js
try {
  store.read('orders', 0, 10_000);
} catch (e) {
  if (e.code !== 'empty') throw e;   // nothing there yet
}
```

### What to know before you use it

- **Every call is synchronous.** `publish` returns when its record is on disk, and nothing else in the program runs
  until then. Nothing returns a promise. Loading the addon in a worker thread has not been tested.
- **Not exposed:** reads that wait for a record, batches, retention, backup, migration, verification and repair,
  the workflow store, the server. The Go library and the Rust crates have them.
- **Offsets are JavaScript numbers**, so they end at 2^53 - 1.
- **Not on Windows.**
- **TypeScript:** `index.d.ts` beside `index.js` has the types.

### How it is tested

`make node-binding-test` (needs `cargo`, `go` and `node`) runs the example above and checks that this page shows
it as it is, runs every call and every refusal in both formats, lets
the Go engine open a store the addon wrote and the addon open one the Go engine wrote, and on Linux compares the
bytes of every reply and of every file with what the Go engine produces for the same requests. On macOS the
library is built and linked by the project's checks, but none of them loads it in Node yet.

## The WebAssembly module

### Build it

```sh
rustup target add wasm32-unknown-unknown    # once
cd rust && cargo build --release --target wasm32-unknown-unknown --package dostoevsky-wasm
```

The module is `.dev/rust-target/wasm32-unknown-unknown/release/dostoevsky_wasm.wasm`. It imports nothing, so it is
instantiated with an empty import object.

### Call it

Bytes go in through room the module hands out, and an answer made of bytes waits in one result buffer until the
next call:

```js
const { exports: wasm } = new WebAssembly.Instance(new WebAssembly.Module(bytesOfTheModule), {});

function call(fn, input) {
  const room = wasm.dost_alloc(input.length);
  new Uint8Array(wasm.memory.buffer, room, input.length).set(input);
  const status = fn(room, input.length);
  wasm.dost_free(room, input.length);
  const answer = new Uint8Array(wasm.memory.buffer, wasm.dost_result_ptr(), wasm.dost_result_len()).slice();
  return { status, answer };
}

const { status, answer } = call(wasm.dost_frame3_read, frame);   // status 0: answer is the frame's body
```

Make the view of `wasm.memory.buffer` anew after each call: the memory can grow, and an old view then points
nowhere.

| Export | Returns | Answers with |
| --- | --- | --- |
| `dost_crc32c(crc, ptr, len)` | CRC-32C continued from `crc` (0 at the start) | |
| `dost_base64_encode(ptr, len)` | | the text |
| `dost_base64_decode(ptr, len)` | 1, or 0 for text that is refused | the bytes |
| `dost_frame3_append(type, ptr, len)` | 0, or 5 for a body longer than a frame holds | the frame, or the error's words |
| `dost_frame3_read(ptr, len)` | 0 accepted, 1 short, 2 header check, 3 body check, 4 invalid | the body, or the error's words |
| `dost_wire_header(ptr, len)` | 0 accepted, 1 protocol error, 2 too long | |
| `dost_wire_request(ptr, len)` | the same, or 256 + the code a well-formed request is refused with | an accepted frame, encoded again |
| `dost_wire_reply(ptr, len)` | the same | the same |

After `dost_frame3_read` accepts a frame, `dost_frame3_type()` and `dost_frame3_size()` describe it.

### What it is for, and what it is not

Use it to check or build frames and wire messages with the engine's own code: in a browser tool that inspects a
journal's frames, or in a test that must agree with the server byte for byte. It cannot open a store, which needs
files, and it does not hand out the decoded fields of a record or a wire frame one by one.

`make wasm-test` gives the module every row of four files of vectors the Go engine wrote and requires Go's bytes
and Go's verdict for each. It has been loaded in Node only, not in a browser.
