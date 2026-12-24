"""A common term gives FTS5 scores near 1e-6. The run file must keep them distinct: trec_eval ignores the rank column
and breaks score ties by document id, so rounded scores would reorder the ranking."""
import os
import struct
import subprocess
import sys
import tempfile
import unittest

SCRIPT = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "fts5_run.py")


class CommonTermScores(unittest.TestCase):
    def test_scores_stay_distinct_and_in_rank_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            docs = os.path.join(tmp, "docs")
            os.mkdir(docs)
            for name, body in [("a", "tea"), ("b", "tea pot cup"), ("c", "tea one two three four five six")]:
                with open(os.path.join(docs, name + ".txt"), "w", encoding="utf-8") as f:
                    f.write(body)
            queries, out = os.path.join(tmp, "q.tsv"), os.path.join(tmp, "run.trec")
            with open(queries, "w", encoding="utf-8") as f:
                f.write("1\ttea\n")
            subprocess.run([sys.executable, SCRIPT, "--docs", docs, "--queries", queries, "--out", out,
                            "--db", os.path.join(tmp, "db")], check=True, capture_output=True)
            with open(out, encoding="utf-8") as f:
                rows = [line.split() for line in f]
            self.assertEqual([r[2] for r in rows], ["a", "b", "c"])
            # trec_eval reads scores as C floats
            scores = [struct.unpack("f", struct.pack("f", float(r[4])))[0] for r in rows]
            self.assertTrue(scores[0] > scores[1] > scores[2], scores)


if __name__ == "__main__":
    unittest.main()
