# Ranked-only open over SciFact

`bench.py` saves the same documents into a compartment in the default and in the paged checkpoint format, then times a fresh process for each reading: open, the first ranked query, the other queries, and all of them again. The two formats alternate, and every reading must give the same hits and scores.

## Run it

You need Rust 1.97, Python 3.11 or later and the BEIR copy of SciFact, which is not part of this repository:

```sh
curl -LO https://public.ukp.informatik.tu-darmstadt.de/thakur/BEIR/datasets/scifact.zip && unzip scifact.zip
```

From the root of a git checkout (not an exported tree), with no uncommitted change under `rust/` or `benchmarks/ranked/`, measure and then redraw the published JSON and charts from the two results. `bench.py` builds the Python module with the compartment calls itself (the published wheel does not have them):

```sh
python3 benchmarks/ranked/bench.py --scifact scifact --out .dev/bench-main --processes 24
python3 benchmarks/ranked/bench.py --scifact scifact --out .dev/bench-sweep --processes 12 --batches 50,10,1
python3 benchmarks/ranked/report.py .dev/bench-main/summary.json .dev/bench-sweep/summary.json
```

Each output directory holds `summary.json` and one row per process in `readings.csv`. `summary.json` records the commit, the SHA-256 of the module built from it and of the three dataset files, the compiler and flags, the machine, and the one-minute load at the start and at the end of the run.

## Measuring on another machine

A machine of the same operating system and architecture can measure without Rust or a checkout. Build where the toolchain is, copy `bench.py`, the built directory and SciFact across, and measure there:

```sh
python3 benchmarks/ranked/bench.py --build-only .dev/bench-module
python3 bench.py --prebuilt bench-module --scifact scifact --out bench-main --processes 24
```

`summary.json` carries the commit and compiler of the build and the machine that measured, and the run refuses a module whose SHA-256 differs from the one recorded at build time.

## What a reading is

- A new process, on a store written and saved before. The operating system's file cache is not dropped, so this is not the cost of a cold disk.
- Times are taken around the Python calls. Interpreter start and import are not in them.
- Memory is the process's peak resident size after its first reply.
