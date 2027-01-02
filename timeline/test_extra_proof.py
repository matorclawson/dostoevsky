import json
import tempfile
import unittest
from pathlib import Path
import pack

class ExtraProofTests(unittest.TestCase):
    def test_extra_proof_is_validated_and_bound(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "input.json"
            extra = Path(tmp) / "extra.jsonl"
            src.write_text(json.dumps({"lanes": [{"slug": "demo", "commits": [], "sessions": []}]}))
            proof = {"schema": "zeo.proof-packet/v1", "project": "other/task", "task_id": "case", "staged_at": "2026-12-30T00:00:00Z"}
            def write():
                extra.write_text(json.dumps({"kind": "proof", "value": proof}) + "\n")
            write()
            data = pack.load(src, extra=[extra])
            self.assertIn("other", [lane["slug"] for lane in data["lanes"]])
            self.assertEqual(pack.bindings(data)["other"][0][2], proof)
            proof["task_id"] = " "
            write()
            with self.assertRaises(ValueError):
                pack.load(src, extra=[extra])

    def test_invalid_existing_lane_is_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "input.json"
            bad = "x" * 257
            src.write_text(json.dumps({"lanes": [{"slug": bad, "commits": [], "sessions": []}],
                "proof_packets": [{"schema": "zeo.proof-packet/v1", "project": bad,
                                   "task_id": "case", "staged_at": "2026-12-30T00:00:00Z"}]}))
            with self.assertRaises(ValueError):
                pack.load(src)

if __name__ == "__main__":
    unittest.main()
