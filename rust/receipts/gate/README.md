# Receipts that depend on the machine and the toolchains

`scripts/rust_receipts.sh <directory>` writes one set: the environment, the CRC-32C backend, the differential runner's
self-test, and the seam receipts (Go against itself six times, Go against Rust). Its `environment.txt` begins with a
NOT_RUN line for each thing the machine is not: the pinned Go, the locked `subtle` crate, ARM64.

| Set | Made on | NOT_RUN |
| --- | --- | --- |
| `x86_64-go1.24.7/` | Linux x86-64, Go 1.24.7, Rust 1.97.0, a stand-in for `subtle`; CRC-32C through `sse4.2` | the pinned Go, the locked `subtle`, ARM64 |

Three receipts are owed and cannot be made on that machine. Each is one run of the script on a machine that has what
is missing:

- **The seam receipt on the pinned Go with the locked `subtle`:** `differential-go-go.txt` and
  `differential-go-rust.txt` of a set whose `environment.txt` has no NOT_RUN line for either.
- **An ARM64 receipt naming the `armv8-crc` backend:** `crc32c-backend.txt` of a set made on ARM64.
- **The write deadline:** `differential-selftest.txt`, cases "a driver that stops reading its input" and "streams: a
  driver that stops reading its input". The set here has both, ending with status 2 as they must; they do not
  depend on the Go release or on `subtle`.
