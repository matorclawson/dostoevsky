# Release tooling

Every merge to `main` can be a release (`.github/workflows/publish.yml`). These files are the executor:

- `plan.py` computes the version from the `vX.Y.Z` tags and the `changelog.d` fragments (see `changelog.d/README.md`) and refuses a version that crates.io, PyPI or npm already has.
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
