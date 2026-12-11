"""Tests of the Python binding, through `import dostoevsky_engine`. Standard library only.

    PYTHONPATH=DIRECTORY_OF_THE_MODULE python3 -m unittest discover -s rust/crates/dostoevsky-py/tests -v

`make python-binding-test` builds the module and runs them. The class at the end needs a module built with the
`seam` feature and is skipped without it.
"""
import gc
import os
import tempfile
import threading
import unittest

import dostoevsky_engine

FORMATS = (False, True)


def tree(root):
    found = {}
    for directory, _, files in os.walk(root):
        for name in files:
            path = os.path.join(directory, name)
            with open(path, "rb") as f:
                found[os.path.relpath(path, root)] = f.read()
    return found


class Store(unittest.TestCase):
    def setUp(self):
        self.holder = tempfile.TemporaryDirectory(prefix="dostoevsky-py-")
        self.addCleanup(self.holder.cleanup)
        self.opened = []
        self.addCleanup(lambda: [n.close() for n in self.opened])

    def open(self, name, segmented, topics=None):
        n = dostoevsky_engine.open(os.path.join(self.holder.name, name), node="a", nodes=["a"], topics=topics or {"t": 1},
                            segmented=segmented)
        self.opened.append(n)
        return n

    def refused(self, code, call, *args, **kwargs):
        with self.assertRaises(dostoevsky_engine.Error) as caught:
            call(*args, **kwargs)
        self.assertEqual(caught.exception.code, code)
        return caught.exception


class Binding(Store):
    def test_publishes_reads_commits_and_opens_again(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                name = "store-%s" % segmented
                n = self.open(name, segmented)
                self.assertEqual(n.truncated, (0, 0))
                first = n.publish("t", b"hi", id="one")
                self.assertEqual((first.topic, first.partition, first.offset, first.key, first.value, first.id),
                                 ("t", 0, 0, "", b"hi", "one"))
                self.assertIsInstance(first.time_ns, int)
                self.assertGreater(first.time_ns, 1_600_000_000 * 10 ** 9)
                # A value that is not given is the engine's nil, which is not the empty value.
                second = n.publish("t")
                self.assertEqual((second.offset, second.value), (1, None))
                self.assertEqual(n.read("t", 0, 0).value, b"hi")
                self.assertEqual(n.read("t", 0, 0).time_ns, first.time_ns)
                error = self.refused("empty", n.read, "t", 0, 2)
                self.assertEqual(str(error), "offset at end of log")
                records, following = n.read_batch("t", 0, 1, records=5, bytes=100)
                self.assertEqual(([r.offset for r in records], following), ([1], 2))
                self.assertEqual(n.position("t", 0, "g"), (0, None))
                n.commit_batch("t", 0, "g", 0, 2, b"state")
                self.assertEqual(n.position("t", 0, "g"), (2, b"state"))
                self.assertEqual(n.position("t", 0, "h"), (0, None))
                third = n.publish("t", b"three", key="k")
                self.assertEqual((third.offset, third.key), (2, "k"))
                # One offset at a time.
                n.commit("t", 0, "g", 2, b"next")
                self.assertEqual(n.position("t", 0, "g"), (3, b"next"))
                self.refused("conflict", n.commit, "t", 0, "g", 0)
                n.close()
                n = self.open(name, segmented)
                self.assertEqual(n.position("t", 0, "g"), (3, b"next"))
                records, following = n.read_batch("t", 0, 0, records=10, bytes=1 << 20)
                self.assertEqual(([(r.offset, r.id, r.key) for r in records], following),
                                 ([(0, "one", ""), (1, "", ""), (2, "", "k")], 3))
                self.assertEqual((records[0].value, records[2].value), (b"hi", b"three"))
                # Whether a stored record keeps no value apart from an empty one is the format's.
                self.assertFalse(records[1].value)
                n.close()

    def test_an_id_makes_a_retry_the_same_record(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                n = self.open("ids-%s" % segmented, segmented)
                first = n.publish("t", b"once", id="id-1")
                again = n.publish("t", b"once", id="id-1")
                self.assertEqual((again.offset, again.time_ns), (first.offset, first.time_ns))
                self.refused("conflict", n.publish, "t", b"other content", id="id-1")
                self.assertEqual(n.publish("t", b"next", id="id-2").offset, 1)

    def test_a_batch_keeps_its_order_and_is_refused_whole(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                n = self.open("batch-%s" % segmented, segmented, {"t": 1, "u": 1})
                written = n.publish_batch([("t", b"a", "", "b-1"), ("u", b"b", "k", ""), ("t", None, "", "")])
                self.assertEqual([(r.topic, r.offset, r.value, r.key, r.id) for r in written],
                                 [("t", 0, b"a", "", "b-1"), ("u", 0, b"b", "k", ""), ("t", 1, None, "", "")])
                error = self.refused("invalid", n.publish_batch, [("t", b"kept out", "", ""), ("nowhere", b"x", "", "")])
                self.assertEqual(str(error), "invalid argument")
                self.refused("invalid", n.publish_batch, [])
                self.refused("empty", n.read, "t", 0, 2)

    def test_refusals_carry_the_engine_s_code(self):
        self.assertTrue(issubclass(dostoevsky_engine.Error, Exception))
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                name = "refusals-%s" % segmented
                self.refused("invalid", self.open, name + "-none", segmented, {"bad name": 1})
                n = self.open(name, segmented)
                self.refused("invalid", n.publish, "missing", b"x")
                self.refused("limit", n.publish, "t", b"x" * ((1 << 20) + 1))
                self.refused("limit", n.publish, "t", b"x", id="i" * 257)
                self.refused("invalid", n.read, "t", 0, -1)
                self.refused("invalid", n.read, "t", 7, 0)
                self.refused("invalid", n.read_batch, "t", 0, 0, records=0, bytes=1)
                self.refused("invalid", n.position, "t", 0, "bad group")
                self.refused("invalid", n.commit_batch, "t", 0, "g", 0, 0)
                self.refused("conflict", n.commit_batch, "t", 0, "g", 0, 1)
                # Verification is a segmented store's; a journal has none.
                if segmented:
                    n.verify()
                else:
                    self.refused("invalid", n.verify)
                # A directory has one open writer.
                error = self.refused("other", self.open, name, segmented)
                self.assertIn("lock", str(error))
                n.close()
                n.close()
                self.refused("closed", n.publish, "t", b"x")
                self.refused("closed", n.read, "t", 0, 0)

    def test_arguments_of_the_wrong_type_are_python_s_errors(self):
        n = self.open("types", False)
        with self.assertRaises(TypeError):
            n.publish("t", "text is not bytes")
        with self.assertRaises(TypeError):
            n.publish(b"t", b"x")
        with self.assertRaises(TypeError):
            n.read("t", "0", 0)
        with self.assertRaises(OverflowError):
            n.read("t", 0, 1 << 64)
        with self.assertRaises((TypeError, ValueError)):
            n.publish_batch([("t", b"x")])
        self.refused("empty", n.read, "t", 0, 0)

    def test_with_closes_the_node(self):
        path = os.path.join(self.holder.name, "with")
        with dostoevsky_engine.open(path, node="a", nodes=["a"], topics={"t": 1}) as n:
            n.publish("t", b"x")
        self.refused("closed", n.publish, "t", b"x")
        with dostoevsky_engine.open(path, node="a", nodes=["a"], topics={"t": 1}) as n:
            self.assertEqual(n.read("t", 0, 0).value, b"x")

    def test_a_node_that_is_let_go_is_closed(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                path = os.path.join(self.holder.name, "let-go-%s" % segmented)
                settings = dict(node="a", nodes=["a"], topics={"t": 1}, segmented=segmented)
                n = dostoevsky_engine.open(path, **settings)
                n.publish("t", b"kept")
                # While the node is there the directory is its own.
                self.refused("other", dostoevsky_engine.open, path, **settings)
                # No close: the last name for it goes, and Python frees it.
                del n
                gc.collect()
                with dostoevsky_engine.open(path, **settings) as again:
                    self.assertEqual(again.read("t", 0, 0).value, b"kept")
                    self.assertEqual(again.publish("t", b"more").offset, 1)

    def test_a_read_at_the_end_is_refused_one_record_or_a_batch(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                n = self.open("end-%s" % segmented, segmented)
                limits = dict(records=10, bytes=1 << 20)
                # A log with nothing in it, and one read to its end: the batch is refused as the one record is,
                # and is not an empty list.
                self.refused("empty", n.read_batch, "t", 0, 0, **limits)
                n.publish("t", b"one")
                records, following = n.read_batch("t", 0, 0, **limits)
                self.assertEqual((len(records), following), (1, 1))
                self.refused("empty", n.read_batch, "t", 0, following, **limits)
                self.refused("empty", n.read, "t", 0, following)

    @unittest.skipUnless(hasattr(os, "fork"), "this system has no fork")
    def test_a_child_that_closes_its_copy_leaves_the_parent_its_store(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                path = os.path.join(self.holder.name, "fork-%s" % segmented)
                settings = dict(node="a", nodes=["a"], topics={"t": 1}, segmented=segmented)
                n = dostoevsky_engine.open(path, **settings)
                self.opened.append(n)
                n.publish("t", b"before")
                child = os.fork()
                if child == 0:
                    # The child has a copy of the node and must not write through it. It closes the copy and goes.
                    status = 1
                    try:
                        n.close()
                        status = 0
                    finally:
                        os._exit(status)
                self.assertEqual(os.waitpid(child, 0)[1], 0)
                # The parent's node is as it was, and the directory is still its own.
                self.assertEqual(n.publish("t", b"after").offset, 1)
                self.assertEqual(n.read("t", 0, 0).value, b"before")
                self.refused("other", dostoevsky_engine.open, path, **settings)

    def test_threads_publish_at_once(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                n = self.open("threads-%s" % segmented, segmented)
                offsets, failures = [], []

                def work(number):
                    try:
                        for i in range(25):
                            offsets.append(n.publish("t", b"%d-%d" % (number, i)).offset)
                    except Exception as e:  # reported below, in the test's own thread
                        failures.append(e)

                threads = [threading.Thread(target=work, args=(number,)) for number in range(4)]
                for t in threads:
                    t.start()
                for t in threads:
                    t.join()
                self.assertEqual(failures, [])
                self.assertEqual(sorted(offsets), list(range(100)))
                records, following = n.read_batch("t", 0, 0, records=1000, bytes=1 << 20)
                self.assertEqual((len(records), following), (100, 100))


@unittest.skipUnless(hasattr(dostoevsky_engine, "_seam"), "this module was built without the seam feature")
class Seam(Store):
    def write(self, name, segmented):
        dostoevsky_engine._seam.fix(1_790_000_000 * 10 ** 9, 1000, 7)
        self.addCleanup(dostoevsky_engine._seam.restore)
        n = self.open(name, segmented)
        times = [n.publish("t", b"one", id="a").time_ns, n.publish("t", None, key="k").time_ns]
        n.commit_batch("t", 0, "g", 0, 2, b"s")
        n.close()
        return times

    def test_fixed_inputs_give_the_same_bytes(self):
        for segmented in FORMATS:
            with self.subTest(segmented=segmented):
                first = self.write("first-%s" % segmented, segmented)
                second = self.write("second-%s" % segmented, segmented)
                self.assertEqual(first, second)
                for t in first:
                    self.assertEqual((t - 1_790_000_000 * 10 ** 9) % 1000, 0)
                one = tree(os.path.join(self.holder.name, "first-%s" % segmented))
                two = tree(os.path.join(self.holder.name, "second-%s" % segmented))
                self.assertTrue(one)
                self.assertEqual(one, two)


if __name__ == "__main__":
    unittest.main()
