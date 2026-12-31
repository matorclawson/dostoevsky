# Release tooling

Every merge to `main` can be a release (`.github/workflows/publish.yml`). These files are the executor:

- `plan.py` computes the version from the `vX.Y.Z` tags and the `changelog.d` fragments (see `changelog.d/README.md`) and refuses a version that crates.io, PyPI or npm already has. It also refuses to plan while a crate or the npm package has never been published, because trusted publishing cannot create one.
- `stamp.py` writes that version into `VERSION`, `rust/Cargo.toml`, `rust/Cargo.lock` and the two Node package manifests; every build and publish job runs it first. The client packages under `clients/` are versioned on their own.
- `event.py` writes `release-event.json`, the record of a release: tag, commit, tree, notes digest and the digest of every artifact. The workflow attests the uploaded file.
- `test_release.py` tests the plan and the stamp: `make release-tools-test`.

## Settings the workflow needs

| Where | What |
|---|---|
| Repository variable `RELEASE_ENABLED` | `true` turns releases on; anything else leaves every push to `main` green with no release |
| Repository variable `NPM_PACKAGE_NAME` | the npm package of the Node addon, for example `@scope/name` |
| Environment `pypi` | PyPI trusted publisher: project `pydostoevsky`, workflow `publish.yml`, environment `pypi` |
| Environment `npm` | npm trusted publisher for `NPM_PACKAGE_NAME`, workflow `publish.yml`, environment `npm` |
| Environment `crates-io` | crates.io trusted publisher for the six crates, workflow `publish.yml`, environment `crates-io` |

No registry token is stored anywhere.

## Merges in a burst, and resuming a partial release

- **A burst of merges.** GitHub keeps one waiting run per concurrency group, so with one release running, a third push replaces the second. Nothing is lost: `plan.py` counts every changelog fragment added since the last tag, so the run that does go ahead releases the merges of the dropped one, in one version. Each merge is not promised a release of its own. If a run never reached its tag, start `publish` by hand on `main` (`workflow_dispatch`; it refuses any other ref).
- **A partial release** (a registry or the Release done, the attestation failed). The tag is already on the commit. Open the run that tagged it and choose **Re-run failed jobs**: that run's artifacts are kept, so the same bytes are published, compared and attested. **Re-run all jobs** and a new run rebuild different bytes (archive times, wheel metadata), so `plan.py` refuses a commit that already carries a release tag and says so.
- **Verification gates the release.** `publish.yml` calls `ci.yml` as its `verify` job (`make verify`, the Node tarball test, the Python wheel test); the tag, and so every registry publication, waits for it. `ci.yml` no longer runs on its own for a push to `main`.
