# Encrypted timeline experiment

This isolated Rust workspace exports a read-only DOSTENC1 timeline. Keep the HTML reader and encrypted archive together and distribute the key separately. The viewer accepts v6 through v9 of this experimental timeline profile. Other Dostoevsky file families have separate readers. See FORMAT.md for the wire contract, visible metadata, exact ranking conditions and limits.

## Local build and verification

Use Rust with wasm32-unknown-unknown installed, a C/C++ toolchain, CMake, Python 3.11+, Python cryptography with AESGCMSIV, Node 20+ and Git. From this directory in a fresh checkout run the following.

    bash build.sh
    cargo test --locked --workspace --release
    python3 -IB proof-test.py
    python3 -IB conformance.py
    python3 -IB integers-test.py
    python3 -IB float-parity.py
    python3 -IB duplicate-keys-test.py
    evidence=$(mktemp -d)
    python3 -IB differential.py "$evidence"
    python3 -IB stress.py > "$evidence/stress.csv"
    bash test-history.sh
    python3 -IB stream-test.py
    node reject-test.mjs
    DOST_SEAL="$PWD/dost-seal" node reject-test.mjs

Build outputs are local. The two pinned HTML fixtures in fleet/ are compatibility controls. The generated ZEO-Progress-Timeline-LIVE.html embeds the current Wasm reader. Use trusted inputs in a private directory with sufficient scratch space.

The two reject-test runs exercise the Python and native writers respectively with synthetic data. They check wrong-key and selected corruption failures in Node; they do not qualify browser or deployment behavior.

To run the proof-packet controls against specific builds, set `DOST_SEAL` to the native writer path and `NODE` to the Node executable before running `python3 -IB proof-test.py`. Without those variables the test uses `./dost-seal` and `node` from PATH.

    umask 077
    ./dost-seal pack /private/inventory.json /private/new.dost --new-key /private/new.key

Use a new path and keep the owner-only key out of source control, logs, links and shared folders. Select the file in the trusted viewer and enter the key locally. Verify totals and rankings before distributing anything. For an independent browser latency experiment, install Playwright with Chromium, run python3 -IB compare.py > "$evidence/Comparison.csv" and inspect with python3 -IB gate.py "$evidence/Comparison.csv" --enforce. A latency miss is expected to fail the speed gate. Preserve the raw observations.
