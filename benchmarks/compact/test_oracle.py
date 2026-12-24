"""Every compact hit is checked against the bytes reconstructed from what was delivered earlier (oracle.py)."""
import copy
import random
import unittest

from compact_reply import Session
from oracle import verify

DOC = ("año 2026 – ginger, 生姜, \U0001f331. " * 40).encode()


def hit(start, end, doc="d", version="v", data=DOC):
    return dict(id=doc, version=version, byte_start=start, byte_end=end, text=data[start:end].decode())


def boundaries(data):
    return [i for i in range(len(data) + 1) if i == len(data) or data[i] & 0xC0 != 0x80]


class Oracle(unittest.TestCase):
    def test_random_overlapping_multibyte_spans_are_all_reconstructable(self):
        at, rng, references = boundaries(DOC), random.Random(20261224), 0
        for _ in range(50):
            session, history = Session(), {}
            for _ in range(40):
                page = []
                for _ in range(rng.randint(1, 8)):
                    i = rng.randrange(len(at) - 1)
                    j = rng.randint(i + 1, min(len(at) - 1, i + 60))
                    page.append(hit(at[i], at[j], version=rng.choice(("v1", "v2"))))
                for raw, compact in zip(page, session.compact({"hits": page})["hits"]):
                    verify(raw, compact, history)
                    references += bool(compact.get("seen"))
        self.assertGreater(references, 1000)

    def test_joined_spans_count_and_a_wrong_reference_is_caught(self):
        session, history = Session(), {}
        for span in ((0, 4), (4, 10), (0, 10)):
            raw = hit(*span)
            compact = session.compact(raw)["hits"][0]
            verify(raw, compact, history)
        self.assertTrue(compact["seen"])
        changed = dict(raw, text="x" * len(raw["text"].encode()))
        with self.assertRaises(ValueError):
            verify(changed, compact, history)

    def test_a_refused_reply_marks_nothing_as_delivered(self):
        good = hit(0, 10)
        for fault in ({"byte_end": 21}, {"coverage_ratio": "unknown"}, {"coverage_ratio": [1]}):
            session = Session()
            with self.assertRaises((TypeError, ValueError)):
                session.compact({"hits": [good, dict(hit(10, 20), **fault)]})
            self.assertNotIn("seen", session.compact({"hits": [good]})["hits"][0], fault)

    def test_the_reply_is_not_changed_and_reply_flags_survive(self):
        reply = dict(hits=[hit(0, 10)], depth_truncated=True, empty_analysis=True, strategy_hint="s")
        before = copy.deepcopy(reply)
        out = Session().compact(reply)
        self.assertEqual(reply, before)
        self.assertEqual((out["depth_truncated"], out["empty_analysis"], out["strategy_hint"]), (True, True, "s"))


if __name__ == "__main__":
    unittest.main()
