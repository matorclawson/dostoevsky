# changelog.d: one fragment per PR

Every merge to `main` is a release (`.github/workflows/publish.yml`). Its
version is computed, never edited: the highest `v` tag reachable from `main`
(or the newest version on a registry, if that is higher) plus one increment.
A PR declares the increment by adding one fragment here, so the level is part
of what review approves:

```markdown
bump: patch
What changed, for the release notes, in a sentence or a short list.
```

- **The first line** is `bump: patch`, `bump: minor` or `bump: major`, and nothing else.
  Before 1.0 a breaking change is a `minor` and a compatible one a `patch`;
  `major` is for the move to 1.0.
- **The rest** is the release notes text. The GitHub Release for that version
  shows it, followed by the list of merged PRs.
- **Name it after your branch**, for example `changelog.d/checked-reads.md`.
- **Optional:** a PR with no fragment is a patch release, with a one-line note.
- **Never edit or delete a merged fragment.** A release reads the fragments added
  since the last release tag, so a merge whose run failed still counts in the
  next release, and older ones stay as history and are never counted again. A
  fragment changed or deleted since the last tag fails the release. This README
  is the only exception.
- **The version in the tree is a baseline.** `VERSION`, `rust/Cargo.toml`, the
  lock file and the Node package manifests are rewritten with the computed
  version (`.github/release/stamp.py`) in every build job and in every publish
  job; the released artifacts carry it, the tree does not.
- **The registries.** A computed version that crates.io, PyPI or npm already
  has fails the plan before anything is tagged. Yank a bad release on PyPI and
  crates.io; never delete it, because a registry refuses a file name again.

`CHANGELOG.md` is also kept current: a PR that changes something worth telling
a user adds its line under Unreleased. The GitHub Releases page has the notes
of each released version.
