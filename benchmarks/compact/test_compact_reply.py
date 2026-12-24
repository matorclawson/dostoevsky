"""The compact reply's rules, on hand-made hits. Standard library only."""
import unittest
from compact_reply import Session, wire


def _mk_hit(doc_id, start, end, version="v1_64char_" + "a" * 54, cov=0.75, has_more=False, text=None):
    if text is None:
        text = "x" * max(0, end - start)
    return dict(
        id=doc_id,
        version=version,
        byte_start=start,
        byte_end=end,
        total_byte_len=max(end, 2000 if has_more else end),
        date="2025-12-18",
        session=doc_id.split("/")[-1],
        text=text,
        coverage_ratio=cov,
        has_more=has_more,
        score=12.345678,
        source="chat",
    )


class CompactReplyV2Tests(unittest.TestCase):
    def test_exact_and_subspan_suppression_preserves_disjoint_and_partial_overlaps(self):
        s = Session()
        # Call 1 delivers [0, 1600) at Rank #1
        r1 = s.compact({"hits": [_mk_hit("lab/doc/s002536", 0, 1600, has_more=True)]})
        self.assertNotIn("seen", r1["hits"][0])
        self.assertEqual(len(r1["hits"][0]["text"]), 1600)
        self.assertEqual(r1["hits"][0]["cov"], 0.75)
        self.assertTrue(r1["hits"][0]["has_more"])

        # Call 2 delivers a 640-byte KWIC sub-span [240, 880) strictly inside [0, 1600) -> MUST be suppressed as seen=True!
        r2 = s.compact({"hits": [_mk_hit("lab/doc/s002536", 240, 880, has_more=True)]})
        self.assertTrue(r2["hits"][0].get("seen"))
        self.assertNotIn("text", r2["hits"][0])
        self.assertEqual(r2["hits"][0]["version"], r1["hits"][0]["version"])

        # Call 3 reads [1400, 2600) (partially overlapping + 1,000 new bytes) -> MUST deliver full text and merge to [0, 2600)!
        r3 = s.compact(_mk_hit("lab/doc/s002536", 1400, 2600, has_more=False))
        self.assertNotIn("seen", r3["hits"][0])
        self.assertEqual(len(r3["hits"][0]["text"]), 1200)

        # Call 4 requests [1000, 2000) (now covered by coalesced union [0, 2600)!) -> MUST be suppressed as seen=True!
        r4 = s.compact({"hits": [_mk_hit("lab/doc/s002536", 1000, 2000)]})
        self.assertTrue(r4["hits"][0].get("seen"))
        self.assertNotIn("text", r4["hits"][0])

        # Different version of same doc_id is NEVER suppressed!
        r5 = s.compact({"hits": [_mk_hit("lab/doc/s002536", 0, 800, version="v2_new_revision")]})
        self.assertNotIn("seen", r5["hits"][0])
        self.assertEqual(len(r5["hits"][0]["text"]), 800)

    def test_empty_snippet_is_never_marked_seen(self):
        s = Session()
        r1 = s.compact({"hits": [_mk_hit("lab/doc/s000001", 0, 0, text="")]})
        self.assertNotIn("seen", r1["hits"][0])
        r2 = s.compact({"hits": [_mk_hit("lab/doc/s000001", 0, 500)]})
        self.assertNotIn("seen", r2["hits"][0])
        self.assertEqual(len(r2["hits"][0]["text"]), 500)

    def test_zero_hit_note_and_mode_are_preserved(self):
        s = Session()
        raw_zero = {
            "mode": "and",
            "hits": [],
            "zero_hit": True,
            "note": "No past message in scope contains ALL of these terms.",
        }
        c = s.compact(raw_zero)
        self.assertEqual(c["mode"], "and")
        self.assertTrue(c["zero_hit"])
        self.assertIn("No past message in scope", c["note"])

    def test_low_yield_saturation_fires_on_7_of_8_repeat_thrashing_and_resets_on_novel_evidence(self):
        s = Session(patience=2, low_yield_ratio=0.25, min_fresh_bytes=400)
        # Seed 7 documents in Call 1
        seed_hits = [_mk_hit(f"lab/doc/s{i:04d}", 0, 600) for i in range(1, 8)] + [_mk_hit("lab/doc/s0008", 0, 600)]
        c1 = s.compact({"hits": seed_hits})
        self.assertNotIn("note", c1)

        # Call 2: 7 repeats + 1 tiny 250-byte marginal distractor (fresh_ratio = 1/8 = 0.125 <= 0.25, fresh_bytes = 250 < 400) -> stale=1
        c2_hits = [_mk_hit(f"lab/doc/s{i:04d}", 0, 600) for i in range(1, 8)] + [_mk_hit("lab/doc/s0101", 0, 250)]
        c2 = s.compact({"hits": c2_hits})
        self.assertEqual(s.stale, 1)
        self.assertNotIn("note", c2)

        # Call 3: 6 repeats + 2 tiny 150-byte distractors (fresh_ratio = 2/8 = 0.25 <= 0.25, fresh_bytes = 300 < 400) -> stale=2 -> FIRES!
        c3_hits = [_mk_hit(f"lab/doc/s{i:04d}", 0, 600) for i in range(1, 7)] + [
            _mk_hit("lab/doc/s0102", 0, 150),
            _mk_hit("lab/doc/s0103", 0, 150),
        ]
        c3 = s.compact({"hits": c3_hits})
        self.assertEqual(s.stale, 2)
        self.assertIn("mostly already-seen text", c3["note"])

        # Call 4: agent changes query and finds 4 genuinely new 600-byte sessions -> stale resets to 0!
        c4_hits = [_mk_hit(f"lab/doc/s{i:04d}", 0, 600) for i in range(1, 5)] + [
            _mk_hit(f"lab/doc/s020{j}", 0, 600) for j in range(1, 5)
        ]
        c4 = s.compact({"hits": c4_hits})
        self.assertEqual(s.stale, 0)
        self.assertNotIn("note", c4)


if __name__ == "__main__":
    unittest.main()
