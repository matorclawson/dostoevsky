# Ranked-only open over SciFact

`bench.py` saves the same documents into a compartment in the default and in the paged checkpoint format, then times a fresh process for each reading: open, the first ranked query, the other queries, and all of them again. The two formats alternate, and every reading must give the same hits and scores.

## Run it

You need Rust 1.97, Python 3.11 or later and the BEIR copy of SciFact, which is not part of this repository:

```sh
curl -LO https://public.ukp.informatik.tu-darmstadt.de/thakur/BEIR/datasets/scifact.zip && unzip scifact.zip
```

Build the Python module with the compartment calls, from the repository root. The published wheel does not have them.

```sh
(cd rust && cargo build --locked --profile addon --features sdk18 -p dostoevsky-py)
mkdir -p .dev/bench-module
cp .dev/rust-target/addon/libdostoevsky_py.so .dev/bench-module/pydostoevsky.abi3.so      # .dylib on macOS
```

Then measure, and redraw the published JSON and charts from the two results:

```sh
python3 benchmarks/ranked/bench.py --module .dev/bench-module --scifact scifact --out .dev/bench-main --processes 24
python3 benchmarks/ranked/bench.py --module .dev/bench-module --scifact scifact --out .dev/bench-sweep --processes 12 --batches 50,10,1
python3 benchmarks/ranked/report.py .dev/bench-main/summary.json .dev/bench-sweep/summary.json
```

Each output directory holds `summary.json` and one row per process in `readings.csv`. `summary.json` records the commit, the machine, the load before and after, and the SHA-256 of the three dataset files used.

## What a reading is

- A new process, on a store written and saved before. The operating system's file cache is not dropped, so this is not the cost of a cold disk.
- Times are taken around the Python calls. Interpreter start and import are not in them.
- Memory is the process's peak resident size after its first reply.
