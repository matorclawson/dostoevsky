"""The compartment calls of a build with the sdk18 feature: skipped on a build without it."""
import os
import subprocess
import sys
import tempfile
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
