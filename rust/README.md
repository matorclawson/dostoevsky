# The Rust engine

Dostoevsky is being rebuilt in Rust, in two phases. Phase 1, here, is a faithful port of the Go engine in the
repository root: module by module, the same bytes on disk and on the wire, the same error codes. The Go engine keeps
shipping until the Rust engine passes every gate.

**State: rows 0 to 13, TLS, and the Node addon and the WebAssembly module of row 14 are done.** A store of either format opens, publishes, reads, commits, retains, is backed up,
migrated, verified, inspected, repaired and upgraded, and both engines open what the other wrote. `dost-repair` and
`dost-storage` are built and behave as Go's do. The workflow store runs on its log: definitions, runs, leases,
signals and histories, with every conformance case passing in both directions. The wire server, the mesh of peers, the
HTTP gateway and the sketches are ported too; the server and the gateway speak TLS (`rustls`). A store is opened from
Node through an addon, and the frame format and the wire codec are built as a WebAssembly module. The Python
binding is written (row 14a, `crates/dostoevsky-py`).

| Read | For |
| --- | --- |
| `PORT-NOTES.md` | the map from Go files to Rust modules, what Go does and what Rust does, what is not yet known |
| `DEPS.md` | the pinned toolchain, every outside crate with its reason, own code where a crate would be usual |
| `differential/README.md` | the differential driver and its traces |
| `testdata/README.md` | the vectors written by the Go engine, and how to write them again |
| `receipts/` | the output of each row's gates |

## Crates

| Crate | Holds |
| --- | --- |
| `dostoevsky-wire` | the codec, no I/O |
| `dostoevsky-format` | frames, checkpoints, sidecars and the journal encoding, no I/O; JSON as Go writes and reads it |
| `dostoevsky-core` | the store; the test seam; the error kinds; `peers`; the `sketch` package |
| `dostoevsky-workflow` | the workflow layer |
| `dostoevsky-server` | the wire server; `clienthttp` and HTTP/1.1 for the gateway |
| `dostoevsky-cli` | the command-line tools and the conformance driver |
| `dostoevsky-py`, `dostoevsky-node` | the bindings |
| `dostoevsky-wasm` | the frame format and the wire codec as a WebAssembly module with plain exports |

## Gates

From the repository root:

```sh
make rust-check          # cargo fmt --check, cargo clippy -D warnings, cargo test
make conformance-rust    # every case, each engine opening the other's stores
make differential        # the same requests to both engines; the stores and replies must be equal
make tools-compare       # dost-repair and dost-storage of both engines on the same command lines
make python-binding-test # the Python module: built, its tests, and on Linux the same requests as the Go engine
```

The toolchain is pinned in `rust-toolchain.toml`. Build output goes to `.dev/rust-target`.

## Install the command

On the machine that will run it, with the toolchain of `rust-toolchain.toml`, from the repository root:

```sh
make rust-install DESTDIR="$HOME/.local/bin"
```

It builds `dostoevsky` in release mode. The new files are prepared in a private directory inside DESTDIR and renamed into place, so a running copy is not overwritten in place.

Every install writes `dostoevsky.sha256` beside the command. To install on a machine that does not build, copy both files from a machine of the same system and architecture into one folder, then, from the repository root:

```sh
make rust-install DESTDIR="$HOME/.local/bin" BINARY=./dostoevsky
```

This builds nothing and refuses a file whose SHA-256 differs from the one in `BINARY.sha256`. The checksum catches a damaged or incomplete copy; it does not show who built the file.

Either way the command is run once before it replaces the old one. An install that is refused, or fails before the new files are renamed into place, leaves the old command and its checksum as they were. The install is refused when others can write to DESTDIR, or when `dostoevsky` or `dostoevsky.sha256` there is a link or anything but a regular file.

One install at a time holds `DESTDIR/.dostoevsky.lock`. An install that was killed outright leaves that directory behind; remove it once no install is running. The command and its checksum are two renames: if the install stops between them, they do not match and a `BINARY=` install of that pair is refused; run the install again.
