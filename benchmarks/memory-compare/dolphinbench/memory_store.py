"""Memory-store half of a DolphinBench harness for dostoevsky-mem.

Draft, untested: no model call and no build was made when this was written.
It covers what the benchmark asks the harness to own about memory: one store
per persona, a durable checkpoint at freeze, and a verification that the saved
store still matches it. The agent loop (`run_agent`) and cost accounting need a
model and a budget decision and are not here.

The CLI contract is from rust/crates/dostoevsky-memory/README.md:
`dostoevsky mem snapshot --store DIR` prints `N:H`, where N counts stored events
and H chains SHA-256 over every event, so equal output means an identical log.
"""

import json
import re
import subprocess
from pathlib import Path

SNAPSHOT = re.compile(r"^(\d+):([0-9a-f]{64})$")


class MemoryStores:
    def __init__(self, dostoevsky_bin, root):
        self.bin = str(dostoevsky_bin)
        self.root = Path(root)

    def store_dir(self, persona):
        # A separate empty store per persona, as the benchmark requires.
        if not re.fullmatch(r"[A-Za-z0-9._-]+", persona) or persona in {".", ".."}:
            raise ValueError(f"unsafe persona name: {persona!r}")
        return self.root / persona

    def _run(self, *args):
        done = subprocess.run([self.bin, *args], capture_output=True, text=True, check=False)
        if done.returncode != 0:
            raise RuntimeError(f"dostoevsky {' '.join(args)} exited {done.returncode}: {done.stderr.strip()}")
        return done.stdout

    def snapshot(self, persona):
        out = self._run("mem", "snapshot", "--store", str(self.store_dir(persona))).strip()
        m = SNAPSHOT.match(out)
        if not m:
            raise RuntimeError(f"unexpected snapshot output: {out!r}")
        return {"events": int(m.group(1)), "chain_sha256": m.group(2)}

    def freeze(self, persona):
        """Writes are acknowledged durable by the CLI before it returns, so there
        is no background processing to wait for; rebuild the index so tests never
        write, then record the checkpoint."""
        self._run("mem", "reindex", "--store", str(self.store_dir(persona)))
        checkpoint = {"store": "dostoevsky-mem", **self.snapshot(persona)}
        path = self.store_dir(persona) / "checkpoint.json"
        # Written beside the store, outside the log, so it does not change the snapshot.
        path.write_text(json.dumps(checkpoint, sort_keys=True))
        return checkpoint

    def verify_checkpoint(self, persona, checkpoint):
        now = self.snapshot(persona)
        if checkpoint.get("store") != "dostoevsky-mem":
            raise RuntimeError("checkpoint is for another memory system")
        if now["events"] != checkpoint["events"] or now["chain_sha256"] != checkpoint["chain_sha256"]:
            raise RuntimeError(f"memory for {persona} changed since freeze: {now} != {checkpoint}")

    def mcp_server(self, persona):
        """The read-only server the agent gets during tests (it never writes)."""
        return {"command": self.bin, "args": ["mem", "mcp", "--store", str(self.store_dir(persona))]}
