# Receipts for the TLS row

One run of `scripts/rust_receipts.sh rust/receipts/row-tls`, at the commit and tree `environment.txt` names
(`b14078ca`), from a clean clone. Every part passed, nothing is NOT_RUN, and the script ended `complete` with
status 0. Every file but `claimed` ends with a line naming itself, and each was read again at the end and had
the digest taken when it was written. Row 11a's receipts are removed.

This is the first run for the row, and the script wrote into this directory itself: the files are here as it
left them. The row is TLS for the wire server, on its loop, and for the gateway.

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
| `rust-check.txt` | PASS. `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, with `--locked`: 381 tests passed, 0 failed, and no test wrote `NOT RUN` |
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

Four files here are not the script's. After the script, in the same job, on the same host and in the same
clone, the job ran the two comparisons as `make server-compare` and `make gateway-compare` run them, the
contract's server cases as `make contracts` runs them, and then the load three times as `make server-load`
runs it, each with the binaries it built there from that commit:

| File | What it shows |
| --- | --- |
| `server-compare.txt` | `scripts/server_compare.py` on the two engines' `dostoevsky-server`: 44 cases, 0 different or failed. Four of them are over TLS: a P-256 key with any version, with TLS 1.3 and no other, with TLS 1.2 and no other, and an RSA key with TLS 1.2; the version each connection agreed on is printed and compared |
| `gateway-compare.txt` | `scripts/gateway_compare.py`, its self-test and then the two engines' `dostoevsky-gateway`: 79 cases, 0 different or failed, four of them the protocol over TLS with the same four certificates and versions |
| `contracts-server.txt` | `contracts/v1/server/run.py` with both servers and nothing declared as lacking: 82 passed, 0 failed, none NOT COVERED; `tls` and `start-refusals-tls` pass for the Go server and for the Rust server |
| `server-load.txt` | `scripts/server_load.py` on the two engines' `dostoevsky-server`, without TLS, three runs, each with exit status 0. Go beside Rust: the most threads 8 and 10 in every run; the most resident memory 58,680 to 63,340 kB and 22,016 to 22,688 kB; processor time while the reads wait 0.15 s and 0.11 s in every run; at rest with all 4096 waits held, 0.0% of one processor on either side |

Each of the first three is the whole output of its command. Its first line is the command, and the two after
it are the commit and the tree the job's clone had before the script and still had after the comparisons and
the load, when no tracked file of it had changed; they are the ones `environment.txt` names. The lines cargo
printed while it built the binary (two for each comparison, with the job's own directory in them) are left
out, and the last two lines, the status the job recorded for the step and the file's name, are added in the
form of the script's files. `server-load.txt` has the same three lines at its head, then the whole output of
each run under a line that numbers it and over the status the job recorded for it, and the file's name at the
end. The script took no digest of these four, and its `still-clean.txt` was written before them.

The figures of the load in `rust/PORT-NOTES.md` under "Not yet known" are those of an earlier run, at
`bdbc71d1`, on a host of the same kind; this run's are in the file. In this run the Rust server had
13,140 to 15,180 kB resident before any connection.

## Not run by this run

- The load over TLS: `scripts/server_load.py` has no certificate, so the session that never waits has been under
  the tests and the comparisons and not under 1024 connections.
- Go's own client against the Rust server over TLS: the comparisons' client is Python's.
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
