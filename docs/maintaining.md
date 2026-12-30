# Maintaining Dostoevsky

Rules that apply when changing, testing and releasing this repository.

## What the checks cover

- `make verify` builds the default Cargo features only. It does not compile the compartment engine in `dostoevsky-memory` (`experimental-v42`, `native-live`, `codec-probe`) or the compartment calls in the Python and Node bindings. For a change there, also run `make sdk18-test`.
- Label every test or benchmark receipt with the host name and `uname` output captured during the run, never with a venue name from memory.
- Take published latency and throughput figures on a dedicated, idle host, holding its lock. Timings from a shared development machine are indicative only.

## Qualification workflows

- Pin `actions/upload-artifact` to a full commit SHA.
- Keep the CI run's `SHA256SUMS` apart from the packaging `SHA256SUMS`. Never overwrite the runner's inventory: package the downloaded artifact unchanged in its own folder and put the packaging inventory above it.

## Compartment engine constraints

- One durability cycle takes at most 8 queued batches and never lingers to fill a group.
- On Linux the engine reports a FUSE filesystem type, which VirtioFS mounts also report, as `guest_os_only_virtiofs`. This is a conservative classification: it claims durability only as far as the guest's view. Receipts from such a mount must carry that scope.

## Retrieval changes

- Deduplicate on the exact delivered span (document, version, byte range), never on the document id alone, which drops new spans of a document already seen.
- Stop on lack of new evidence, with a way to continue, not at a fixed number of calls.

## Languages and releases

- Daemons, command-line tools and engines are written in Rust. Other languages appear only as bindings and clients.
- The repository owner decides when to release. Contributors and coding assistants prepare the commands and notes, and do not create tags or releases by hand.
- `.github/workflows/publish.yml` can tag, publish and create the GitHub release on a merge to `main`, but only while the repository variable `RELEASE_ENABLED` is `true`, which the owner controls. See [the release tooling](../.github/release/README.md).
