#!/usr/bin/env python3
"""Export the DolphinBench history of the three personas (morgan, alex, riley) to JSON lines, streamed.

Usage: export_corpus.py DOLPHINBENCH_DIR OUT.jsonl

Reads registry/personas/<persona>/life_sim.yaml after checking its sha256 against manifest.json (the same check
harness/submission.py read_release makes). One line per message, in history order per persona:
  {"persona", "session_id", "narrative_date", "order", "message"}
`order` is 1-based per persona. The line schema is this script's own; it has not been matched to any replay
harness (none was found), so rename fields there, not in the data. Writes line by line so the exporter never holds
the corpus as one object. Needs PyYAML (already in DolphinBench's requirements). No model call."""
import hashlib
import json
import sys
from pathlib import Path

import yaml

PERSONAS = ("morgan", "alex", "riley")


def main(root, out):
    root = Path(root).resolve()
    manifest = json.loads((root / "manifest.json").read_bytes())
    counts = {}
    with open(out, "w", encoding="utf-8") as fh:
        for persona in PERSONAS:
            rel = f"registry/personas/{persona}/life_sim.yaml"
            raw = (root / rel).read_bytes()
            if hashlib.sha256(raw).hexdigest() != manifest["files"].get(rel):
                raise SystemExit(f"{rel}: sha256 does not match manifest.json")
            sessions = yaml.safe_load(raw)["sessions"]
            expect = manifest["sources"][persona]["sessions"]
            if len(sessions) != expect:
                raise SystemExit(f"{persona}: {len(sessions)} sessions, manifest says {expect}")
            for order, s in enumerate(sessions, 1):
                msgs = s["messages"]
                if len(msgs) != 1 or not isinstance(msgs[0], str) or not msgs[0].strip():
                    raise SystemExit(f"{persona} {s.get('id')}: not a single non-empty message")
                fh.write(json.dumps({"persona": persona, "session_id": s["id"], "narrative_date": s["narrative_date"],
                                     "order": order, "message": msgs[0]}, ensure_ascii=False, separators=(",", ":")) + "\n")
            counts[persona] = len(sessions)
    print(json.dumps(counts))


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(__doc__)
    main(sys.argv[1], sys.argv[2])
