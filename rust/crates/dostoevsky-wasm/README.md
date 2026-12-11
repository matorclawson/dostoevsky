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

## Not exported

The decoded fields of a record, a commit, a checkpoint or a wire frame as separate values; the handshake; the
JSON encoding of the legacy journal; SHA-256; the segment index. The functions for them are in the two crates and
are exported when a caller needs them.
