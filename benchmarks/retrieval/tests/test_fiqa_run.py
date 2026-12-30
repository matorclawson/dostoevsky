"""python3 -m unittest test_fiqa_run (from this folder)"""
import math
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent))
from fiqa_run import score  # noqa: E402


class Score(unittest.TestCase):
    def test_ndcg_and_recall_over_every_judged_query(self):
        qrels = {"a": {"x": 1, "y": 1}, "b": {"z": 1}}
        got = score({"a": ["n", "x"]}, qrels)  # b has no results and counts as zero
        ideal = 1 + 1 / math.log2(3)
        self.assertEqual(got, {"ndcg_cut_10": round((1 / math.log2(3)) / ideal / 2, 4), "recall_100": 0.25})


if __name__ == "__main__":
    unittest.main()
