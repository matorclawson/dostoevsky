# Receipts for row 12

One run of `scripts/rust_receipts.sh`, at the commit and tree `environment.txt` names (`6fe5598e`), from a
clean clone. Every part passed, nothing is NOT_RUN, and the script ended `complete` with status 0. Every file
but `claimed` ends with a line naming itself, and each was read again at the end and had the digest taken when
it was written. Row 11's receipts are removed.

This is the seventh run for the row. Those at `cef370a1`, `b3874d0e`, `7c3b58ad`, `40dec923`, `7f243611` and
`5804f9fd` were committed here before. Three times main was then merged in with Rust sources the run had not seen: the
sketches (row 13); the lookup of a record by its ID, which changes `node.rs` as this row does; and the tests'
limit of time with the test that reads the sources for it. Three times the row's own sources changed: the limit
in a test of the server crate, and after reviews the client's call under its context and the lines of a body
in chunks. Each time the files were
replaced by a run at the new commit. The script does not write into a directory that is there, and the
commit holds this one: so the run was given `rust/receipts/row-12-r1`, a directory of its own beside this
one, and its files were then put here under their own names, with this file kept and brought up to date. No
file of the run names its directory.

The run was made on a Linux ARM64 host with go1.27.0, Rust 1.97.0 and the committed `Cargo.lock`. Cargo was
offline: `subtle` 2.6.1 came from a vendored copy of the registry's crate, which cargo checks against the
checksum in `Cargo.lock`. The network was not denied to the run. The job was started in the background, where the
interrupt and quit signals are ignored; both were set back to the default before the script, because
`dostoevsky-cli`'s `tests/signals.rs` expects the default an interactive start gives and fails without it.
`DOSTOEVSKY_LISTENERS_REQUIRED` was set, so a test that needs a listener could not pass without binding one.

| File | What it shows |
| --- | --- |
| `claimed` | one line, created with the directory under the shell's `set -C`: the file whose exclusive creation gave the directory to this run |
| `environment.txt` | the commit, its tree, a clean working tree, the committed `Cargo.lock`; Linux ARM64, go1.27.0 as `go.mod` pins it, Rust 1.97.0, the locked `subtle`. No NOT_RUN line |
| `status.txt` | the exit status of every part: twelve PASS |
| `build.txt`, `drivers.txt` | PASS. The two drivers and the four tools built by this run, Rust's with `--locked` and taken from the paths cargo reported; the SHA-256 and size of each |
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 356 tests passed, 0 failed, and no test wrote `NOT RUN` |
| `private-calls.txt` | PASS. Each of the 21 examples that must not compile is refused once, for the private item it names |
| `crc32c-backend.txt` | PASS. CRC-32C went through `armv8-crc` |
| `differential-selftest.txt` | PASS. 80 cases, 0 failed |
| `write-deadline.txt` | PASS. The two cases of a driver that stops reading its input, each ending with status 2 as it must |
| `differential-go-go.txt` | PASS. The Go driver against itself, six runs, each with exit status 0: 42 comparisons, 0 different |
| `differential-go-rust.txt` | PASS. 42 comparisons, 0 different, 0 broken |
| `conformance.txt` | PASS. 176 pairings pass, 0 fail |
| `tools-compare.txt` | PASS, with `--all-cases`. 275 command lines of `dost-repair` and `dost-storage`, 0 different, 0 skipped |
| `still-clean.txt` | PASS. At the end the commit, its tree and `Cargo.lock` were what they were at the start, the drivers and the tools had the hashes of `drivers.txt`, and no tracked file had changed nor a new one appeared |

## Beside the run

Two files here are not the script's. After the script, in the same job, on the same host and in the same
clone, the job ran the two comparisons as `make server-compare` and `make gateway-compare` run them, each
with the binaries it built there from that commit:

| File | What it shows |
| --- | --- |
| `server-compare.txt` | `scripts/server_compare.py` on the two engines' `dostoevsky-server`: 40 cases, 0 different or failed |
| `gateway-compare.txt` | `scripts/gateway_compare.py`, its self-test and then the two engines' `dostoevsky-gateway`: 75 cases, 0 different or failed |

Each is the comparison's whole output. Its first line is the command, and the two after it are the commit
and the tree the job's clone had before the script and still had after both comparisons, when no tracked
file of it had changed; they are the ones `environment.txt` names. The lines cargo printed while it built the binary (two for each, with the job's own
directory in them) are left out, and the last two lines, the status the job recorded for the step and the
file's name, are added in the form of the script's files. The script took no digest of these two, and its
`still-clean.txt` was written before them.

## Not run by this run

- `scripts/server_load.py`. The servers under load were measured once, elsewhere and at an earlier commit,
  not by this run: the figures are in `rust/PORT-NOTES.md` under "Not yet known".
- `make gateway-clients`: the clients of the five languages against the Rust gateway.
- A Go node and a Rust node in one mesh, calling each other.
- macOS. APFS holds no name that is not UTF-8, so the comparison of the tools skips 33 of its 275 cases there,
  and with `--all-cases` a skipped case is a failure: receipts made on that file system cannot be complete.
- A run with the network denied, or with `subtle` fetched from the registry itself.
- `rust/testdata/regenerate.sh`.
- The files as each kill left them: the traces compare the replies after the store is opened again and the files
  at the end.
- A signal sent to Go's `dost-storage` while it works, as a kept test.
- Any failure of a system call: the script injects none.
