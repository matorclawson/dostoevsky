# Contracts, version 1

What every implementation of Dostoevsky must do, checked from outside. A behavior is written down here before an
implementation is changed to meet it.

| area | what it drives | cases |
|---|---|---|
| [`engine`](engine) | a conformance driver ([protocol and steps](engine/DRIVER.md)) | `engine/cases/*.json` |
| [`wire`](wire) | a server, with the byte strings of the [wire protocol](../../docs/wire-v1.md) | `wire/vectors.json` |
| [`server`](server) | the server command: protocol behavior, start, stop and the store it holds | `server/cases/*.json` |
| [`gateway`](gateway) | the HTTP gateway command, including socket handover | `gateway/cases/*.json` |
| [`workflows`](workflows) | a workflow engine driver, and a migrator between its stores | `workflows/cases/*.json` |

Each area has a `run.py` that needs only Python 3.10 or later and its standard library (the server cases that use TLS
also call the `openssl` command). It takes the programs under test as arguments, exits non-zero on any failure and fails
when nothing ran. `make contracts` runs the engine, wire and server areas against the Rust engine; `make verify` includes it.

The historical `workflows` reference can be run separately and is not part of `make verify`: it downloads the reference engine's
Go module and needs a C compiler and the system SQLite library besides Go and Python (3.9 or later).

Contracts compare error codes and stored results. The inherited-socket command cases also require diagnostic fragments to identify the refusal branch; other cases do not compare message text. A case that is wrong is changed here with the
reason in the commit; it is not skipped.

## What is outside these cases

Behavior that cannot be provoked in a running server without a hook stays in each implementation's own tests: limits
that the command has no flag for (window, pools, connection count, shorter deadlines), the configuration constraints of
the library, reuse of a request id while its reply is half written, how queued publishes are grouped into batches, and
refusal of plaintext on a listener handed to the library.
