# Receipts that depend on the machine and the toolchains

`scripts/rust_receipts.sh <directory>` writes one set into a directory that does not exist yet, and fails unless every
part of it passed. `environment.txt`
binds the set to the commit, its tree, a clean working tree, the committed `Cargo.lock`, and the versions of Go, Rust
and `subtle`, and begins a line with NOT_RUN for each thing the machine is not. `status.txt` has the exit status of
every part.

| Set | Made on | NOT_RUN |
| --- | --- | --- |
| `x86_64-go1.24.7/` | Linux x86-64, Go 1.24.7, Rust 1.97.0, a stand-in for `subtle`; CRC-32C through `sse4.2`. Made by an earlier form of the script, at row 5 | the pinned Go, the locked `subtle`, ARM64 |

Later sets are beside the rows they were made for (`rust/receipts/row-7/`). A set with no NOT_RUN line can only be
made on a machine with the pinned Go, a registry for the locked `subtle`, and ARM64 for the `armv8-crc` backend.
