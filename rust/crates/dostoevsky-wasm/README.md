# The WebAssembly module

The two crates of the engine that do no I/O, the frame format (`dostoevsky-format`) and the wire codec
(`dostoevsky-wire`), built as one WebAssembly module. Its exports are plain C functions over the module's own
memory: there is no generated glue and the module imports nothing, so a browser, Node or any other WebAssembly
host can call it. It holds no store: a store needs files.

```sh
rustup target add wasm32-unknown-unknown    # once
make wasm-test                              # from the repository root: needs cargo and node
```

`make wasm-test` builds `.dev/rust-target/wasm32-unknown-unknown/release/dostoevsky_wasm.wasm` and runs
`test/vectors.test.js`, which gives the module every row of four files the Go engine wrote
(`rust/testdata/crc32c-go.txt`, `base64-go.txt`, the frame rows of `frame3-go.txt`, and the header, request and
reply rows of `wire-go.txt`) and requires Go's bytes and Go's verdict for each.

## Calling it

Bytes go in through room the module gives: `dost_alloc(len)` returns an address, the caller writes there, passes
the address and the length, and gives the room back with `dost_free(address, len)`. A function that answers with
bytes leaves them in one result buffer, at `dost_result_ptr()` for `dost_result_len()` bytes, until the next call.

```js
const { exports: wasm } = new WebAssembly.Instance(new WebAssembly.Module(bytesOfTheModule), {});
const room = wasm.dost_alloc(frame.length);
new Uint8Array(wasm.memory.buffer, room, frame.length).set(frame);
const status = wasm.dost_frame3_read(room, frame.length);   // 0: the answer is the frame's body
wasm.dost_free(room, frame.length);
const body = new Uint8Array(wasm.memory.buffer, wasm.dost_result_ptr(), wasm.dost_result_len()).slice();
```

| Export | Returns | Answers with |
| --- | --- | --- |
| `dost_crc32c(crc, ptr, len)` | CRC-32C continued from `crc` (0 at the start) | |
| `dost_base64_encode(ptr, len)` | | the text |
| `dost_base64_decode(ptr, len)` | 1, or 0 for text Go's decoder refuses | the bytes |
| `dost_frame3_append(type, ptr, len)` | 0, or 5 for a body longer than a frame holds | the frame, or the error's words |
| `dost_frame3_read(ptr, len)` | 0 accepted, 1 short, 2 header check, 3 body check, 4 invalid | the body, or the error's words; `dost_frame3_type()` and `dost_frame3_size()` describe an accepted frame |
| `dost_wire_header(ptr, len)` | 0 accepted, 1 protocol error, 2 too long | |
| `dost_wire_request(ptr, len)` | the same, or 256 + the code a well-formed request is refused with | an accepted frame encoded again from its decoded fields |
| `dost_wire_reply(ptr, len)` | the same | the same |

## The wrapper

`index.mjs` puts plain functions over the exports, so a caller never handles an address: a `Codec` asks for room,
copies the bytes in, calls, gives the room back and copies the answer out. It imports nothing and runs in a
browser, in a worker and in Node. `index.d.mts` has the types.

```js
import { load } from './index.mjs';

const codec = await load(fetch('dostoevsky_wasm.wasm'));     // or the module's bytes, or a WebAssembly.Module
codec.crc32c(bytes);                                          // continued: codec.crc32c(more, crc)
codec.base64Decode(text);                                     // a Uint8Array, or null for text that is refused
const frame = codec.frameAppend(6, body);
codec.frameRead(frame);                                       // { verdict: 'ok', type: 6, size, body }
codec.wireRequest(received);                                  // { verdict: 'ok', frame } | { verdict: 'refuse', code } | ...
```

| Call | Returns |
| --- | --- |
| `crc32c(bytes, crc = 0)` | the checksum as a number without a sign |
| `base64Encode(bytes)` | the text |
| `base64Decode(text)` | the bytes, or `null`; the text is a string or its bytes |
| `frameAppend(type, body)` | the frame; a `RangeError` for a type outside 0 to 255 or a body longer than a frame holds |
| `frameRead(bytes)` | `{ verdict: 'ok', type, size, body }`, or `{ verdict, message }` with `short`, `header`, `checksum` or `invalid` |
| `wireHeader(bytes)` | `'ok'`, `'protocol'` or `'toolong'` |
| `wireRequest(bytes)`, `wireReply(bytes)` | `{ verdict: 'ok', frame }`, `{ verdict: 'protocol' }`, `{ verdict: 'toolong' }`, or `{ verdict: 'refuse', code }` |

Bytes are a `Uint8Array`, any other view of bytes, or an `ArrayBuffer`. `instantiate(bytesOrModule)` makes a
`Codec` at once, which a browser's main thread does not allow for a module of this size; `load` is the same
asynchronously and also takes a `Response`. In Node, `node.mjs` reads the module's file: `open()` gives a `Codec`
from the file `DOSTOEVSKY_WASM` names, or from `dostoevsky_wasm.wasm` beside it.

`make wasm-test` also runs `test/wrapper.test.mjs`: the same rows of the four vector files through a `Codec`.

## The package

`package.json` describes an npm package of the wrapper and the module: seven files and the manifest, no
dependency, no install script. **It is not published:** the manifest is marked `private` and its name is a
placeholder until a name on a registry is decided.

```sh
make wasm-package-test     # needs cargo with the wasm32 target, python3, node and npm; no network
```

It lays the package out (`scripts/wasm_package_staged.py`), packs it with `npm pack`, installs the tarball into an
empty directory with npm's `offline` setting, and there a program imports the package by its name, writes and
reads a frame and computes a checksum. The wrapper has run in Node only, not in a browser.

## Not exported

The decoded fields of a record, a commit, a checkpoint or a wire frame as separate values; the handshake; the
JSON encoding of the legacy journal; SHA-256; the segment index. The functions for them are in the two crates and
are exported when a caller needs them.
