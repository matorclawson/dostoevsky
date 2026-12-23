# Compartment on-disk compatibility

Compartments are experimental and pre-alpha. **There is no in-place upgrade between their on-disk formats, and none is promised.**

## Compartments written before the WAL file header

A build from before the file header (commit `f044dcc7`, and #251 generally) writes a WAL whose first checkpoint slot starts at byte 0. Later builds keep an immutable header there, and refuse such a compartment:

- `open_existing` and `compartment`, persistent or not, fail with `CorruptWalHeader`. `create_new` fails because the compartment exists.
- A refused open changes no file. Nothing is initialized over the old data.
- **The name of the error reads like damage. For a compartment written by an older build, it means the format is older.** Do not delete the files on the strength of it.

To keep the data, read it with the build that wrote it, which still can after a refused open, and ingest it into a new compartment from your own source records. There is no export call and no import tool.

WAL-only compartments from before the anchor file (#250) are refused as `LegacyLineageUnverified`, also unchanged.

## Why no reader was kept

No release or package has carried these formats: at the time of this decision no version tag contained `f044dcc7`, `publish.yml` had no successful run, and PyPI and crates.io had no package. A reader for the old layout would be permanent code for data that only development builds wrote. If that turns out to be wrong for someone, the `f044dcc7` build remains the reader, and an export path can be added then.

## How it was checked

2026-12-23, macOS arm64: compartments with 0, 1, 31, 32, 33 and 70 commits written by a build of `f044dcc7`, then opened five ways by `34b936cf`. All 30 attempts were refused with every file's hash unchanged, and the `f044dcc7` build read all six afterwards. Not run on Linux.
