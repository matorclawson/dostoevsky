"""The compartment calls of a build with the sdk18 feature: skipped on a build without it."""
import os
import subprocess
import sys
import tempfile
import threading
import unittest

import pydostoevsky

KEY = bytes([4]) * 32

# Reads the compartment in a process of its own, so what it finds came from disk.
READ = """
import sys, pydostoevsky
c = pydostoevsky.Vault.open(sys.argv[1]).compartment("a", bytes([4]) * 32)
print(c.search("alpha", 1), c.search("beta", 1))
"""


@unittest.skipUnless(hasattr(pydostoevsky, "Vault"), "built without the sdk18 feature")
class Compartments(unittest.TestCase):
    def setUp(self):
        scratch = tempfile.TemporaryDirectory()
        self.addCleanup(scratch.cleanup)
        self.path = os.path.join(scratch.name, "vault")
        self.vault = pydostoevsky.Vault.open(self.path)

    def test_a_replaced_row_survives_a_reopen_in_another_process(self):
        c = self.vault.compartment("a", KEY, persistent=True)
        self.assertEqual(c.put_many(b"lab/doc/k\t1\talpha\n"), 1)
        c.put_many(b"lab/doc/k\t2\tbeta\n")
        c.flush()
        c.close()
        done = subprocess.run([sys.executable, "-c", READ, self.path], stdout=subprocess.PIPE, check=True, text=True)
        self.assertEqual(done.stdout.strip(), "[] ['lab/doc/k']")

    def test_a_fault_has_a_stable_code_and_its_position(self):
        c = self.vault.create_new("a", KEY)
        c.put_many(b"lab/doc/k\t1\talpha\n")
        c.close()
        wal = os.path.join(self.path, "a.wal")
        with open(wal, "r+b") as f:
            f.truncate(os.path.getsize(wal) - 1)
        with self.assertRaises(pydostoevsky.WalError) as caught:
            self.vault.open_existing("a", KEY)
        e = caught.exception
        self.assertEqual(e.code, "WalTruncatedBelowCheckpoint")
        self.assertEqual(e.observed_bytes, e.expected_end - 1)
        with self.assertRaises(pydostoevsky.WalError) as caught:
            self.vault.open_existing("absent", KEY)
        self.assertEqual(caught.exception.code, "MissingAnchor")

    def test_a_saved_ranked_view_is_loaded_by_a_ranked_only_open(self):
        c = self.vault.ranked_only("a", KEY, create=True)
        c.put_documents([{"id": "lab/doc/one", "order": 1, "text": "ginger tea at noon"}])
        with self.assertRaises(OSError):
            c.search("ginger", 1)
        c.flush_ranked()
        self.assertEqual(c.rank_status(), "saved")
        c.close()
        c = self.vault.ranked_only("a", KEY)
        self.addCleanup(c.close)
        self.assertEqual(c.rank_status(), "cold")
        self.assertEqual([h["id"] for h in c.search_ranked("ginger")["hits"]], ["lab/doc/one"])
        self.assertEqual(c.rank_status(), "loaded")
        c.scrub_ranked()

    def test_paged_ranked_is_opted_into_per_handle_and_answers_the_same(self):
        c = self.vault.ranked_only("a", KEY, create=True)
        c.put_documents([{"id": "lab/doc/one", "order": 1, "text": "ginger tea at noon"}])
        expected = c.search_ranked("ginger")
        with self.assertRaises(TypeError):
            c.experimental_paged_ranked("true")
        paged = lambda: any(".rankp." in name for name in os.listdir(self.path))
        for on in (False, True):
            c.experimental_paged_ranked(on)
            self.assertEqual(c.rank_status(), "cold")
            c.flush_ranked()
            self.assertEqual((c.rank_status(), paged()), ("saved", on))
        c.close()
        c = self.vault.ranked_only("a", KEY)
        self.addCleanup(c.close)
        for on in (False, True, False):
            c.experimental_paged_ranked(on)
            self.assertEqual(c.search_ranked("ginger"), expected)
            self.assertEqual(c.rank_status(), "loaded")
            c.scrub_ranked()

    def test_ranked_retrieval_calls(self):
        c = self.vault.create_new("a", KEY)
        self.addCleanup(c.close)
        c.put_documents(
            [
                {"id": "lab/doc/one", "order": 1, "text": "ginger tea at noon", "session": "s", "turn": 1},
                {"id": "lab/doc/two", "order": 1, "text": "black coffee", "session": "s", "turn": 2},
            ]
        )
        ids = lambda out: [hit["id"] for hit in out["hits"]]
        ranked = c.search_ranked("ginger")
        self.assertEqual(ids(ranked), ["lab/doc/one"])
        self.assertEqual(sorted(ids(c.search_many(["ginger", "coffee"]))), ["lab/doc/one", "lab/doc/two"])
        version = ranked["hits"][0]["version"]
        part = c.read_body_range("lab/doc/one", version, 7, 3)
        self.assertEqual((part["text"], part["byte_start"], part["has_more"]), ("tea", 7, True))
        self.assertEqual(ids(c.scroll_around("s", 1, 0, 1, 100)), ["lab/doc/one", "lab/doc/two"])
        c.put_fact("lab/doc/drink", 1, "tea")
        self.assertEqual([hit["text"] for hit in c.get_current_facts("lab/doc/drink")["hits"]], ["tea"])
        with self.assertRaises(OSError):
            c.read_body_range("lab/doc/one", "no-such-version", 0, 3)

    def test_search_modes_dates_and_pages(self):
        c = self.vault.create_new("a", KEY)
        self.addCleanup(c.close)
        self.assertEqual(c.degraded_slots(), 0)
        c.put_documents(
            [
                {"id": f"lab/doc/{i}", "order": 1, "text": f"ginger {'honey' if i % 2 == 0 else 'lemon'}",
                 "date": f"2026-03-0{i}"}
                for i in range(1, 7)
            ]
        )
        ids = lambda out: [hit["id"][-1] for hit in out["hits"]]
        out = c.search_ranked("ginger honey", mode="and", date_from=None, date_to="2026-03-05")
        self.assertEqual(ids(out), ["2", "4"])
        hit = out["hits"][0]
        self.assertEqual((hit["matched_terms"], hit["missing_terms"], hit["coverage_ratio"]),
                         (["ginger", "honey"], [], 1))
        self.assertEqual((hit["match_mode"], hit["fused_position"]), ("and", 1))
        first = c.search_many(["ginger"], limit=4)
        second = c.search_many(["ginger"], limit=4, cursor=first["next_cursor"])
        self.assertEqual(len(set(ids(first) + ids(second))), 6)
        self.assertEqual((second["has_more"], second["next_cursor"]), (False, None))
        with self.assertRaisesRegex(OSError, "D0_CURSOR$"):
            c.search_many(["honey"], limit=4, cursor=first["next_cursor"])
        other = self.vault.create_new("b", KEY)
        self.addCleanup(other.close)
        other.put_documents([{"id": "lab/doc/1", "order": 1, "text": "ginger"}])
        with self.assertRaisesRegex(OSError, "D0_SCOPE"):
            other.search_many(["ginger"], limit=4, cursor=first["next_cursor"])
        c.put_documents([{"id": "lab/doc/7", "order": 1, "text": "ginger"}])
        with self.assertRaisesRegex(OSError, "D0_CURSOR_STALE"):
            c.search_many(["ginger"], limit=4, cursor=first["next_cursor"])

    def test_the_snippet_budget_reaches_every_hit(self):
        c = self.vault.create_new("a", KEY)
        self.addCleanup(c.close)
        c.put_documents(
            [{"id": f"lab/doc/{i}", "order": 1, "text": "ginger " * (5 if i < 3 else 1) + "filler " * 300}
             for i in range(10)]
        )
        lengths = lambda out: [len(hit["text"].encode()) for hit in out["hits"]]
        got = lengths(c.search_ranked("ginger", limit=10))
        self.assertEqual((got[:2], min(got) > 200, sum(got) <= 6400), ([1600, 1600], True, True))
        self.assertLessEqual(max(got[3:]), 640)
        small = lengths(c.search_ranked("ginger", limit=10, max_total_snippet_bytes=1000))
        self.assertEqual((min(small) > 0, sum(small) <= 1000), (True, True))

    def test_threads_share_a_group_writer(self):
        c = self.vault.create_new("a", KEY)
        w = c.into_writer()
        with self.assertRaises(OSError):
            c.search("alpha", 1)
        ids = []
        threads = [
            threading.Thread(target=lambda n=n: ids.append(w.put_many(b"lab/doc/k%d\t1\talpha\n" % n)))
            for n in range(16)
        ]
        for t in threads:
            t.start()
        for t in threads:
            t.join()
        self.assertEqual(sorted(ids), list(range(1, 17)))
        w.flush()
        w.close()
        with self.assertRaises(pydostoevsky.WalError) as caught:
            w.put_many(b"lab/doc/k\t1\talpha\n")
        self.assertEqual(caught.exception.code, "WriterFenced")
        c = self.vault.open_existing("a", KEY)
        self.addCleanup(c.close)
        self.assertEqual(len(c.search("alpha", 100)), 16)

    def test_create_and_open_are_separate_calls(self):
        with self.assertRaises(OSError):
            self.vault.open_existing("a", KEY)
        self.vault.create_new("a", KEY).close()
        with self.assertRaises(OSError):
            self.vault.create_new("a", KEY)
        self.vault.open_existing("a", KEY).close()
        self.assertIn(self.vault.durability_scope(), ("local_filesystem", "guest_os_only_virtiofs"))

    def test_refusals(self):
        c = self.vault.compartment("a", KEY)
        with self.assertRaises(OSError):
            self.vault.compartment("a", KEY)
        with self.assertRaises(OSError):
            c.put_many(b"lab/doc/k\t1\talpha\nbad\n")
        self.assertEqual(c.search("alpha", 1), [])
        c.put_many(b"lab/doc/k\t1\talpha\n")
        self.assertEqual(self.vault.compartment("b", KEY).search("alpha", 1), [])
        c.close()
        with self.assertRaises(OSError):
            c.search("alpha", 1)
        with self.assertRaises(OSError):
            self.vault.compartment("a", bytes([5]) * 32)


if __name__ == "__main__":
    unittest.main()
