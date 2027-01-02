import json
import contextlib
import io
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

    def test_extra_origin_reports_line_and_prior_input(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "input.json"
            extra = Path(tmp) / "extra.jsonl"
            proof = {"schema": "zeo.proof-packet/v1", "project": "demo/task", "task_id": "case", "staged_at": "2026-12-30T00:00:00Z"}
            src.write_text(json.dumps({"lanes": [{"slug": "demo", "commits": [], "sessions": []}], "proof_packets": [proof]}))
            extra.write_text(json.dumps({"kind": "proof", "value": proof}) + "\n")
            origins = []
            data = pack.load(src, extra=[extra], origins=origins)
            output = io.StringIO()
            with contextlib.redirect_stderr(output):
                pack.bindings(data, origins)
            report = json.loads(output.getvalue().splitlines()[0].removeprefix("proof superseded: "))
            self.assertEqual(report["origin"], {"kind": "extra", "path": str(extra), "line": 1})
            self.assertEqual(report["replaced_by"], {"kind": "raw", "path": str(src), "index": 0})

    def test_invalid_number_in_extra_proof_reports_source_line(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "input.json"
            extra = Path(tmp) / "extra.jsonl"
            src.write_text(json.dumps({"lanes": [{"slug": "demo", "commits": [], "sessions": []}]}))
            harmless = json.dumps({"kind": "paper", "href": "doc", "value": "text"})
            extra.write_text(harmless + '\n' + '{"kind":"proof","value":{"secret":"PRIVATE-CANARY","n":1e400}}' + '\n')
            with self.assertRaises(ValueError) as caught:
                pack.load(src, extra=[extra])
            message = str(caught.exception)
            self.assertTrue(message.startswith('proof.number '))
            self.assertEqual(json.loads(message.removeprefix('proof.number '))['origin'],
                             {"kind": "extra", "path": str(extra), "line": 2})
            self.assertNotIn('PRIVATE-CANARY', message)
            extra.write_text('{"kind":"paper","href":"doc","value":1e400}\n')
            with self.assertRaises(pack.NumberError):
                pack.load(src, extra=[extra])

    def test_duplicate_keys_in_extra_proof_are_rejected(self):
        with tempfile.TemporaryDirectory() as tmp:
            src = Path(tmp) / "input.json"
            extra = Path(tmp) / "extra.jsonl"
            src.write_text(json.dumps({"lanes": [{"slug": "demo", "commits": [], "sessions": []}]}))
            extra.write_text('{"kind":"proof","value":{"project":"first","project":"second"}}\n')
            with self.assertRaisesRegex(ValueError, 'input.duplicate-key') as caught:
                pack.load(src, extra=[extra])
            self.assertEqual(json.loads(str(caught.exception).removeprefix('input.duplicate-key ')),
                             {'kind': 'extra', 'path': str(extra), 'line': 1})
            self.assertNotIn('first', str(caught.exception))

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
