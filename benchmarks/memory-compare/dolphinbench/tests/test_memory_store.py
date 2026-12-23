import json, os, stat, sys, tempfile, unittest
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from memory_store import MemoryStores

FAKE = """#!/bin/sh
# Fake dostoevsky: keeps an event count in the store dir; snapshot prints N:H.
store=""; prev=""
for a in "$@"; do [ "$prev" = "--store" ] && store="$a"; prev="$a"; done
mkdir -p "$store"
case "$2" in
  put) n=$(cat "$store/n" 2>/dev/null || echo 0); echo $((n+1)) > "$store/n" ;;
  reindex) : ;;
  snapshot) n=$(cat "$store/n" 2>/dev/null || echo 0); printf '%s:%064d\\n' "$n" "$n" ;;
esac
"""

class Test(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(dir=os.environ["ZEO_TEST_TMP"])
        root = Path(self.tmp.name)
        fake = root / "dostoevsky"; fake.write_text(FAKE); fake.chmod(fake.stat().st_mode | stat.S_IXUSR)
        self.m = MemoryStores(fake, root / "stores")

    def tearDown(self): self.tmp.cleanup()

    def test_freeze_then_verify_then_change_is_detected(self):
        self.m.ingest_message("morgan", 1, "2026-01-02", "hello")
        cp = self.m.freeze("morgan")
        self.assertEqual(cp["events"], 1)
        self.m.verify_checkpoint("morgan", cp)
        self.m.ingest_message("morgan", 2, "2026-01-03", "again")
        with self.assertRaises(RuntimeError):
            self.m.verify_checkpoint("morgan", cp)

    def test_interaction_order_is_stable_and_tests_phase_is_refused(self):
        from types import SimpleNamespace as R
        a = R(persona="morgan", phase="ingestion", interaction_id="i-1", narrative_time="2026-01-02T09:00:00Z", dated_message="[x] hi")
        b = R(persona="morgan", phase="ingestion", interaction_id="i-2", narrative_time="2026-01-03T09:00:00Z", dated_message="[y] yo")
        self.assertTrue(self.m.ingest_interaction(a).endswith("/1"))
        self.assertTrue(self.m.ingest_interaction(b).endswith("/2"))
        self.assertTrue(self.m.ingest_interaction(a).endswith("/1"))  # replay keeps order 1
        with self.assertRaises(RuntimeError):
            self.m.ingest_interaction(R(**{**a.__dict__, "phase": "tests"}))

    def test_bad_inputs(self):
        with self.assertRaises(ValueError): self.m.store_dir("../x")
        with self.assertRaises(ValueError): self.m.ingest_message("morgan", 0, "2026-01-02", "x")
        with self.assertRaises(ValueError): self.m.ingest_message("morgan", 1, "2026-1-2", "x")

    def test_bad_persona_writes_nothing(self):
        from types import SimpleNamespace as R
        root = Path(self.tmp.name)
        before = sorted(root.rglob("*"))
        with self.assertRaises(ValueError):
            self.m.ingest_message("../../x", 1, "2026-01-02", "hello")
        with self.assertRaises(ValueError):
            self.m.ingest_interaction(R(persona="../x", phase="ingestion", interaction_id="i-1",
                                        narrative_time="2026-01-02T09:00:00Z", dated_message="hi"))
        self.assertEqual(sorted(root.rglob("*")), before)

if __name__ == "__main__": unittest.main()
