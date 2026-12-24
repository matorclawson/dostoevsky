import copy
import unittest

from compact_reply import Session, wire


def hit(doc="d", version="v", start=0, end=5, text="hello", **more):
    return dict(id=doc, version=version, byte_start=start, byte_end=end, text=text, date="2026-01-01", session="s",
                score=1.5, matched_terms=["hello"], missing_terms=[], coverage_ratio=1, match_mode="bm25_or",
                snippet_span=[start, end], total_byte_len=end, has_more=False, source="user", order=1, turn=0, **more)


def page(*hits, cursor=None):
    return dict(hits=list(hits), next_cursor=cursor, has_more=cursor is not None, generation=1, analyzer="unicode1")


class CompactReply(unittest.TestCase):
    def test_only_what_a_model_needs_is_kept_and_the_input_is_untouched(self):
        reply = page(hit(), cursor="c")
        before = copy.deepcopy(reply)
        out = Session().compact(reply)
        self.assertEqual(out, {"hits": [{"id": "d", "version": "v", "byte_start": 0, "byte_end": 5,
                                         "date": "2026-01-01", "session": "s", "text": "hello"}], "next_cursor": "c"})
        self.assertEqual(reply, before)
        self.assertLess(wire(out), wire(reply))

    def test_the_same_span_is_a_reference_and_a_new_span_of_the_document_is_not(self):
        s = Session()
        s.compact(page(hit()))
        again, other = s.compact(page(hit(), hit(start=10, end=15, text="world")))["hits"]
        self.assertEqual(again, {"id": "d", "version": "v", "byte_start": 0, "byte_end": 5, "seen": True})
        self.assertEqual(other["text"], "world")
        self.assertEqual(s.compact(page(hit(version="v2")))["hits"][0]["text"], "hello")

    def test_an_empty_snippet_is_not_counted_as_given(self):
        s = Session()
        for _ in range(2):
            self.assertNotIn("seen", s.compact(page(hit(start=0, end=0, text="")))["hits"][0])

    def test_a_note_after_calls_without_new_bytes_and_it_clears(self):
        s = Session()
        s.compact(page(hit(start=0, end=10, text="a" * 10)))
        inside = hit(start=2, end=8, text="a" * 6)  # a span not sent before, of bytes that were
        first = s.compact(page(inside))
        self.assertEqual((first["hits"][0]["text"], "note" in first), ("a" * 6, False))
        self.assertIn("note", s.compact(page()))
        self.assertNotIn("note", s.compact(page(hit(start=10, end=12, text="bb"))))

    def test_overlapping_spans_cover_their_union(self):
        s = Session(patience=1)
        s.compact(page(hit(start=0, end=6, text="x" * 6), hit(start=4, end=9, text="x" * 5)))
        self.assertIn("note", s.compact(page(hit(start=1, end=9, text="x" * 8))))
        self.assertNotIn("note", s.compact(page(hit(start=8, end=11, text="x" * 3))))

    def test_the_advice_of_an_empty_reply_is_kept_beside_ours(self):
        s = Session(patience=1)
        out = s.compact(dict(page(), zero_hit=True, note="Broaden the query."))
        self.assertEqual(out["zero_hit"], True)
        self.assertTrue(out["note"].startswith("Broaden the query. The last 1 calls"), out["note"])
        fresh = Session().compact(dict(page(), zero_hit=True, note="Broaden the query."))
        self.assertEqual(fresh["note"], "Broaden the query.")

    def test_a_depth_limit_without_a_cursor_still_shows(self):
        out = Session().compact(dict(page(hit()), depth_truncated=True, empty_analysis=False))
        self.assertEqual((out["depth_truncated"], "next_cursor" in out, "empty_analysis" in out), (True, False, False))

    def test_a_query_with_no_searchable_term_differs_from_no_match(self):
        unsearchable = Session().compact(dict(page(), empty_analysis=True, depth_truncated=False))
        self.assertEqual(unsearchable, {"hits": [], "empty_analysis": True})
        self.assertEqual(Session().compact(dict(page(), empty_analysis=False)), {"hits": []})

    def test_a_range_read_is_taken_as_one_hit(self):
        out = Session().compact(dict(hit(), has_more=True))
        self.assertEqual((len(out["hits"]), out["hits"][0]["has_more"]), (1, True))


if __name__ == "__main__":
    unittest.main()
