"""Checks that the runner fails when it should. Standard library only."""
import base64
import contextlib
import io
import json
import os
import pathlib
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import unittest.mock

# No compiled files beside the sources: the source release copies this directory.
sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import run  # noqa: E402

# A driver whose list of runs is fixed when it is written.
FAKE = """#!{python}
import json, pathlib, sys
for line in sys.stdin:
    request = json.loads(line)
    result = None
    if request["op"] == "open":
        pathlib.Path(request["db"]).touch()
    elif request["op"] == "list":
        result = {{"runs": {runs}}}
    elif request["op"] == "describe":
        result = {{"id": request["run"]}}
    elif request["op"] == "history":
        result = {{"events": []}}
    elif request["op"] == "next_due":
        result = {{"due": None}}
    print(json.dumps({{"ok": True, "result": result}}), flush=True)
"""


class RunnerTest(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = pathlib.Path(folder.name)

    def fake(self, name, runs):
        path = self.folder / name
        path.write_text(FAKE.format(python=sys.executable, runs=runs))
        path.chmod(0o700)
        return str(path)

    def test_a_join_failure_on_a_later_page_still_finds_the_children_started_on_an_earlier_one(self):
        case = run.Case(None)
        child = "child-" + "0" * 31 + "1"
        started = {"events": [{"kind": "ChildrenStarted", "step": 1, "data": json.dumps([child], separators=(",", ":"))}]}
        failed = {"events": [{"kind": "WorkflowFailed", "step": 1, "data": f"child {child} failed"}]}
        self.assertEqual(case.stable(started, "r")["events"][0]["data"], '["child#1"]')
        self.assertEqual(case.stable(failed, "r")["events"][0]["data"], "child child#1 failed")
        # Another run's page does not borrow what "r" started, and with no run given every response stands alone.
        self.assertEqual(case.stable(failed, "s")["events"][0]["data"], f"child {child} failed")
        self.assertEqual(case.stable(failed)["events"][0]["data"], f"child {child} failed")

    def test_refuses_what_it_would_skip(self):
        for step in [{"do": "nothing"}, {"do": "list", "limt": 1}, {"do": "sleep"},
                     {"do": "switch", "ms": 1}, {"do": "list", "error": "invalid", "expect": {}}]:
            with self.subTest(step=step), self.assertRaises(run.Failed):
                run.check_shape([step])
        with self.assertRaises(run.Failed):
            run.check_shape([])

    def test_match_is_strict(self):
        case = run.Case("unused")
        case.match({"a": [1, "<nonzero>"]}, {"a": [1, "x"], "b": 2}, "")
        for want, got in [(1, True), (1, "1"), ({"a": 1}, {}), ([1], [1, 2]), ("<nonzero>", "0"), ("<nonzero>", []),
                          ("<nonzero>", {}), ("<nonzero>", 1), ("<nonzero>", True), (None, {})]:
            with self.subTest(want=want, got=got), self.assertRaises(run.Failed):
                case.match(want, got, "")

    def test_only_engine_written_values_are_replaced(self):
        case = run.Case("unused")
        first, second = "child-" + "a" * 32, "child-" + "b" * 32
        self.assertEqual(case.stable({"runs": [second, first, second]}), {"runs": ["child#1", "child#2", "child#1"]})
        payload = '{"due":5,"name":"' + first + '"}'
        events = [{"kind": "ActivityScheduled", "data": '{"due":7,"name":"x \\"due\\":8"}'},
                  {"kind": "ChildrenStarted", "data": f'["{first}","{second}"]'},
                  {"kind": "WorkflowFailed", "data": f"child {first} failed"},
                  {"kind": "WorkflowStarted", "data": payload}, {"kind": "ActivityFailed", "data": payload},
                  {"kind": "WorkflowFailed", "data": payload}]
        got = [e["data"] for e in case.stable({"events": events})["events"]]
        self.assertEqual(got, ['{"due":T,"name":"x \\"due\\":8"}', '["child#2","child#1"]', "child child#2 failed",
                               payload, payload, payload])
        self.assertEqual(case.stable({"task": {"run": first, "input": payload}})["task"],
                         {"run": "child#2", "input": payload})

    def test_an_engine_that_lacks_an_operation_is_excused_only_from_the_cases_that_use_it(self):
        one = self.fake("one", "[]")
        cases = self.folder / "cases"
        cases.mkdir()
        (cases / "uses.json").write_text(json.dumps({"steps": [{"do": "cancel", "run": "r"}]}))
        (cases / "does-not.json").write_text(json.dumps({"steps": [{"do": "list", "expect": {"runs": []}}]}))
        (cases / "rich.json").write_text(json.dumps({"steps": [
            {"do": "register", "name": "n", "version": 1, "steps": [{"kind": "timer", "name": "t", "ms": 1}]}]}))
        out = io.StringIO()
        with contextlib.redirect_stdout(out):
            code = run.main(["--engine", "one=" + one, "--cases", str(cases), "--golden", str(self.folder / "g"),
                             "--lacks", "one=cancel", "--lacks", "one=rich_steps", "--case", "uses", "--case", "rich"])
        self.assertIn("NOT COVERED uses one->one: one lacks cancel", out.getvalue())
        self.assertIn("NOT COVERED rich one->one: one lacks rich_steps", out.getvalue())
        self.assertEqual(code, 1)  # nothing passed: it is not a pass
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            run.main(["--engine", "one=" + one, "--lacks", "one=no_such_op"])

    def test_expected_error_and_result(self):
        one = self.fake("one", '["a"]')
        run.run_case([{"do": "list", "expect": {"runs": ["a"]}}], one, one)
        for step in [{"do": "list", "expect": {"runs": ["b"]}}, {"do": "list", "error": "invalid"}]:
            with self.subTest(step=step), self.assertRaises(run.Failed):
                run.run_case([step], one, one)

    def test_switch_compares_the_engines(self):
        one, two = self.fake("one", '["a"]'), self.fake("two", "[]")
        run.run_case([{"do": "switch"}], one, one)
        with self.assertRaisesRegex(run.Failed, "the other engine reads"):
            run.run_case([{"do": "switch"}], one, two)

    def test_a_bad_driver_fails(self):
        for name, body in [("exit", 'print(\'{"ok": true}\', flush=True)\nsys.stdin.read()\nsys.exit(3)'),
                           ("list", 'print("[]", flush=True)\nsys.stdin.read()'),
                           ("refuses", 'print(\'{"ok": false}\', flush=True)\nsys.stdin.read()')]:
            path = self.folder / name
            path.write_text(f"#!{sys.executable}\nimport sys\nsys.stdin.readline()\n{body}\n")
            path.chmod(0o700)
            with self.subTest(driver=name), self.assertRaises(run.Failed):
                run.run_case([{"do": "sleep", "ms": 1}], str(path), str(path))

    def test_kill_compares_before_and_after(self):
        # This driver's list of runs grows each time it is started.
        path = pathlib.Path(self.fake("grows", "list(pathlib.Path(__file__ + '.starts').read_text())"))
        path.write_text(path.read_text().replace(
            "for line in sys.stdin:", "open(__file__ + '.starts', 'a').write('s')\nfor line in sys.stdin:"))
        with self.assertRaisesRegex(run.Failed, "after the kill"):
            run.run_case([{"do": "kill"}], str(path), str(path))

    def test_db_rows_must_be_exact(self):
        one = self.fake("one", "[]")
        self.assertEqual(run.run_case([{"do": "db", "query": "SELECT 1,'a'", "rows": [[1, "a"]]}], one, one, {one}), 0)
        wrong = [{"do": "db", "query": "SELECT 1", "rows": [["1"]]}]
        with self.assertRaises(run.Failed):
            run.run_case(wrong, one, one, {one})
        # For an engine that does not keep the SQLite file the step is left out, and counted.
        self.assertEqual(run.run_case(wrong, one, one), 1)

    def test_switch_needs_one_kind_of_store(self):
        one, two = self.fake("one", "[]"), self.fake("two", "[]")
        with self.assertRaisesRegex(run.Failed, "same kind of store"):
            run.run_case([{"do": "switch"}], one, two, {one})

    def test_delay_is_bounded_on_both_sides(self):
        path = self.folder / "delay"
        data = base64.b64encode(b'{"due":3000,"name":"x"}').decode()
        path.write_text(f"""#!{sys.executable}
import json, sys
for line in sys.stdin:
    op = json.loads(line)["op"]
    result = {{"describe": {{"due": "9000"}}, "history": {{"events": [
        {{"kind": "Timer", "time": "1000", "data": "{data}"}}, {{"kind": "Lease", "time": "4000", "data": ""}}]}}}}.get(op)
    print(json.dumps({{"ok": True, "result": result}}), flush=True)
""")
        path.chmod(0o700)

        def check(kind, ms, **more):
            run.run_case([{"do": "delay", "run": "r", "kind": kind, "ms": ms, **more}], str(path), str(path))

        check("Timer", 2000)
        check("Lease", 5000)
        check("Lease", 4000, late=1000)
        for kind, ms, more in [("Timer", 1700, {}), ("Timer", 2300, {}), ("Lease", 4000, {}), ("Absent", 0, {}),
                               ("Timer", 2000, {"current": True})]:
            with self.subTest(kind=kind, ms=ms, **more), self.assertRaises(run.Failed):
                check(kind, ms, **more)

    def outcome(self, engine, cases, *more):
        """The runner's exit status and output for these case files."""
        folder = pathlib.Path(tempfile.mkdtemp(dir=self.folder))
        for name, case in cases.items():
            (folder / (name + ".json")).write_text(json.dumps(case))
        output = io.StringIO()
        with contextlib.redirect_stdout(output):
            status = run.main(["--engine", "one=" + engine, "--cases", str(folder), *more])
        return status, output.getvalue()

    def test_a_declared_lack_is_not_covered_and_never_a_pass(self):
        one = self.fake("one", '["a"]')
        plain = {"steps": [{"do": "list", "expect": {"runs": ["a"]}}]}
        needy = {"needs": ["start_once_at"], "steps": [{"do": "start_once_at", "run": "r"}]}
        lacks = ["--lacks", "one=start_once_at"]
        status, output = self.outcome(one, {"plain": plain, "needy": needy}, *lacks)
        self.assertEqual(status, 0, output)
        self.assertIn("NOT COVERED needy one->one: one lacks start_once_at", output)
        self.assertIn("1 passed, 0 failed, 1 NOT COVERED", output)
        self.assertEqual(self.outcome(one, {"needy": needy}, *lacks)[0], 1)
        for bad in ["one=other", "two=migrate", "one"]:
            with self.subTest(lacks=bad), contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
                self.outcome(one, {"plain": plain}, "--lacks", bad)

    def test_needs_must_match_the_steps(self):
        one = self.fake("one", '["a"]')
        listing = {"do": "list", "expect": {"runs": ["a"]}}
        for case, message in [({"steps": [{"do": "start_once_at", "run": "r"}]}, '"needs" is []'),
                              ({"needs": ["migrate"], "steps": [listing]}, "the steps need []"),
                              ({"need": [], "steps": [listing]}, "unknown keys")]:
            with self.subTest(case=case):
                status, output = self.outcome(one, {"c": case}, "--lacks", "one=start_once_at", "--lacks", "one=migrate")
                self.assertEqual(status, 1)
                self.assertIn(message, output)

    def test_pair_selects_who_opens_first(self):
        one, two = self.fake("one", '["a"]'), self.fake("two", "[]")
        (self.folder / "list.json").write_text(json.dumps({"steps": [{"do": "list", "expect": {"runs": ["a"]}}]}))
        arguments = ["--engine", "one=" + one, "--engine", "two=" + two, "--cases", str(self.folder), "--pair"]
        for pair, status in [("one:two", 0), ("two:one", 1)]:
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(run.main(arguments + [pair]), status, pair)
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            run.main(arguments + ["one:three"])

    def test_a_failure_or_nothing_run_fails(self):
        one = self.fake("one", "[]")
        cases, empty = self.folder / "cases", self.folder / "empty"
        cases.mkdir()
        empty.mkdir()
        (cases / "bad.json").write_text(json.dumps({"steps": [{"do": "list", "expect": {"runs": ["a"]}}]}))
        for folder in [cases, empty]:
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(run.main(["--engine", "one=" + one, "--cases", str(folder)]), 1)
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            run.main(["--engine", "one=" + one, "--case", "absent"])


    def migration(self, mode, step, fences=("register", "start", "poll"), code="fenced", other_source=False):
        """A fake engine that refuses the ops in "fences" with "code" once "store.fenced" is there, and refuses "start"
        once "store.half" is; and a fake migrator with one flaw."""
        engine = self.folder / "engine"
        text = FAKE.format(python=sys.executable, runs="[]")
        text = text.replace('pathlib.Path(request["db"]).touch()', 'db = request["db"]; pathlib.Path(db).touch()')
        text = text.replace('    if request["op"] == "open":', '''    at = request.get("db") or db
    fenced = request["op"] in %r and pathlib.Path(at + ".fenced").exists()
    if fenced or (request["op"] == "start" and pathlib.Path(at + ".half").exists()):
        print(json.dumps({"ok": False, "error": %r if fenced else "fenced"}), flush=True)
        continue
    if request["op"] == "poll":
        result = {"task": {"run": "r"}}
    if request["op"] == "open":''' % (tuple(fences), code))
        engine.write_text(text)
        engine.chmod(0o700)
        migrator = self.folder / "migrator"
        migrator.write_text(MIGRATOR.format(python=sys.executable, mode=mode))
        migrator.chmod(0o700)
        steps = [{"do": "register", "name": "job", "version": 1, "steps": [{"kind": "activity", "name": "a"}]},
                 {"do": "start", "run": "r", "name": "job", "version": 1, "queue": "q", "input": "0"}, step]
        if not other_source:
            run.run_case(steps, str(engine), str(engine), {str(engine)}, str(migrator))
            return
        second = self.folder / "second"
        shutil.copy(engine, second)
        run.run_case(steps, str(engine), str(second), {str(second)}, str(migrator))

    def test_only_a_fence_that_stops_all_new_work_counts(self):
        plain = {"do": "migrate", "direction": "forward"}
        self.migration("sound", plain, fences=("open",))
        for fences, code, mode, message in [
                (("register",), "fenced", "sound", r"still takes new work: \['poll', 'start'\]"),
                (("register", "start"), "fenced", "sound", r"still takes new work: \['poll'\]"),
                (("register", "poll"), "fenced", "sound", r"still takes new work: \['start'\]"),
                (("register", "start", "poll"), "other", "sound", "cannot tell"),
                (("open",), "other", "sound", "cannot tell"),
                (("register", "start", "poll"), "fenced", "half-target", "takes only some work")]:
            with self.subTest(fences=fences, code=code, mode=mode), self.assertRaisesRegex(run.Failed, message):
                self.migration(mode, plain, fences, code)

    def test_importing_the_runner_leaves_no_compiled_files(self):
        here = pathlib.Path(run.__file__).resolve().parent
        for name in ["test_run.py", "stand_in_migrator.py"]:
            copy = self.folder / name.replace(".py", "")
            copy.mkdir()
            for file in ["run.py", name]:
                shutil.copy(here / file, copy / file)
            code = ("import runpy,sys; sys.pycache_prefix = None; sys.dont_write_bytecode = False; "
                    "runpy.run_path(sys.argv[1], run_name='imported')")
            env = {k: v for k, v in os.environ.items() if k not in ("PYTHONDONTWRITEBYTECODE", "PYTHONPYCACHEPREFIX")}
            subprocess.run([sys.executable, "-c", code, str(copy / name)], check=True, env=env)
            with self.subTest(file=name):
                self.assertEqual(sorted(p.name for p in copy.iterdir()), sorted(["run.py", name]))

    def test_a_sound_migration_passes(self):
        self.migration("sound", {"do": "migrate", "direction": "forward"})
        for stop in sorted(run.STOPS):
            self.migration("sound", {"do": "migrate", "direction": "back", "stop": stop})
        self.migration("busy", {"do": "migrate", "direction": "forward", "open": True, "error": "busy"})

    def test_a_migration_refused_while_a_run_is_leased_must_leave_the_source_as_it_was(self):
        refused = {"do": "migrate", "direction": "forward", "leased": True, "error": "busy"}
        self.migration("busy", refused)
        for mode, message in [("sound", "while a run is leased, got"), ("busy-fences", "changed the source files"),
                              ("refuses", "want error busy"), ("busy-leaves-target", "left a writable store")]:
            with self.subTest(mode=mode), self.assertRaisesRegex(run.Failed, message):
                self.migration(mode, refused)

    def test_a_flawed_migration_fails(self):
        plain = {"do": "migrate", "direction": "forward"}
        stop = dict(plain, stop="copying")
        for mode, step, message in [
                ("no-fence", plain, "still takes new work"),
                ("no-target", plain, "takes no new work"),
                ("extra-record", plain, "records differ"),
                ("no-report", plain, "no record report"),
                ("ignores-stop", stop, "did not die"),
                ("two-writers", stop, "both stores take new work"),
                ("refuses", plain, "refused"),
                ("ignores-open", dict(plain, open=True, error="busy"), "want error busy")]:
            with self.subTest(mode=mode), self.assertRaisesRegex(run.Failed, message):
                self.migration(mode, step)

    def test_a_crash_point_has_to_be_reached_and_leave_the_right_store(self):
        for stop, mode, message in [
                ("copying", "dies-early", "without one line"),
                ("copying", "claims-early", "without having written anything"),
                ("before_handover", "claims-early", "without having written anything"),
                ("after_handover", "wrong-point", "stopped at 'copying'"),
                ("copying", "fences-early", "source no longer takes all work"),
                ("after_handover", "keeps-source", "does not take all work alone")]:
            with self.subTest(mode=mode), self.assertRaisesRegex(run.Failed, message):
                self.migration(mode, {"do": "migrate", "direction": "forward", "stop": stop})

    def test_a_refused_migration_changes_nothing_and_arrivals_are_checked(self):
        busy = {"do": "migrate", "direction": "forward", "open": True, "error": "busy"}
        for mode, step, message in [("busy-fences", busy, "changed the open store"),
                                    ("busy-leaves-target", busy, "left a writable store"),
                                    ("extra-table", {"do": "migrate", "direction": "forward"}, "another schema")]:
            with self.subTest(mode=mode), self.assertRaisesRegex(run.Failed, message):
                self.migration(mode, step)
        with self.assertRaisesRegex(run.Failed, "the report is not what arrived"):
            self.migration("extra-record", {"do": "migrate", "direction": "back"}, other_source=True)

    def test_a_migration_that_never_ends_fails(self):
        path = self.folder / "hangs"
        path.write_text(f"#!{sys.executable}\nimport time\ntime.sleep(30)\n")
        path.chmod(0o700)
        with unittest.mock.patch.object(run, "REPLY_SECONDS", 1), self.assertRaisesRegex(run.Failed, "did not end"):
            run.migrate(str(path), {"op": "migrate"})

    def test_a_reply_nobody_asked_for_fails(self):
        path = self.folder / "twice"
        path.write_text(f"#!{sys.executable}\nimport sys\nfor line in sys.stdin:\n"
                        "    print('{\"ok\": true}\\n{\"ok\": true}', flush=True)\n")
        path.chmod(0o700)
        with self.assertRaisesRegex(run.Failed, "nobody asked for"):
            run.run_case([{"do": "sleep", "ms": 1}], str(path), str(path))

    def test_only_identities_are_renamed_in_a_final_state(self):
        parent, other, child = "p", "q", "child-" + "a" * 32
        payload = f'{{"note":"{child}"}}'
        reason = f"child {child} failed"
        events = {parent: [("WorkflowStarted", 0, payload), ("ChildrenStarted", 0, f'["{child}"]'),
                           ("SignalReceived", 0, f'["{child}"]'), ("ChildrenJoined", 0, payload),
                           ("WorkflowFailed", 0, reason), ("WorkflowFailed", 1, reason)],
                  # A caller's own failure text, shaped like the engine's reason, in a run without that child.
                  other: [("ActivityFailed", 0, reason), ("WorkflowFailed", 0, reason)],
                  child: [("WorkflowStarted", 0, reason), ("ActivityFailed", 0, child)]}

        class Fake:
            def call(self, request):
                if request["op"] == "list":
                    result = {"runs": [child, parent, other]}
                elif request["op"] == "history":
                    result = {"events": [{"kind": k, "step": s, "data": run.encode(d), "time": "5"}
                                         for k, s, d in events[request["run"]]]}
                else:
                    # A failed run keeps the value it had, which is the caller's.
                    result = {"id": request["run"], "due": "0", "state": "failed", "value": run.encode(reason),
                              "attrs": {"k": child}}
                return {"ok": True, "result": result}

        first, second, third = run.full_state(Fake())
        self.assertEqual([e["data"] for e in first["events"]],
                         [payload, '["child#1"]', f'["{child}"]', payload, "child child#1 failed", reason])
        self.assertEqual([e["data"] for e in second["events"]], [reason, reason])
        self.assertEqual([e["data"] for e in third["events"]], [reason, child])
        self.assertEqual(third["run"]["id"], "child#1")
        for state in (first, second, third):
            self.assertEqual((state["run"]["value"], state["run"]["attrs"]), (reason, {"k": child}))
        seen = run.Case("unused").stable({"events": [{"kind": "ActivityFailed", "step": 0, "data": reason},
                                                    {"kind": "WorkflowFailed", "step": 0, "data": reason}]})
        self.assertEqual([e["data"] for e in seen["events"]], [reason, reason])

    def test_a_missing_driver_fails_its_case(self):
        status, output = self.outcome(str(self.folder / "absent"), {"c": {"steps": [{"do": "sleep", "ms": 1}]}})
        self.assertEqual(status, 1)
        self.assertIn("FileNotFoundError", output)

    def test_the_final_state_is_held_to_the_recorded_one(self):
        engine = self.folder / "states"
        engine.write_text(FAKE.format(python=sys.executable, runs='["a"]').replace(
            'result = {"id": request["run"]}', 'result = {"id": request["run"], "due": "123", "state": "ready", "step": 1}'))
        engine.chmod(0o700)
        golden = self.folder / "golden" / "c.json"
        steps = [{"do": "sleep", "ms": 1}]
        with self.assertRaisesRegex(run.Failed, "no recorded final state"):
            run.run_case(steps, str(engine), str(engine), golden=golden)
        run.run_case(steps, str(engine), str(engine), golden=golden, record=True)
        run.run_case(steps, str(engine), str(engine), golden=golden)
        recorded = golden.read_text()
        self.assertIn('"due": "T"', recorded)
        for old, new in [('"ready"', '"done"'), ('"events": []', '"events": [{}]'), ('"step": 1', '"step": true'),
                         ('"step": 1', '"step": 1.0'), ('"step": 1', '"step": 1, "more": null')]:
            golden.write_text(recorded.replace(old, new))
            with self.subTest(change=new), self.assertRaisesRegex(run.Failed, "differs"):
                run.run_case(steps, str(engine), str(engine), golden=golden)

    def test_migrate_shape_and_no_migrator(self):
        for step in [{"do": "migrate"}, {"do": "migrate", "direction": "up"},
                     {"do": "migrate", "direction": "back", "stop": "later"},
                     {"do": "migrate", "direction": "back", "open": True},
                     {"do": "migrate", "direction": "back", "error": "busy"},
                     {"do": "migrate", "direction": "back", "open": True, "error": "busy", "stop": "copying"}]:
            with self.subTest(step=step), self.assertRaises(run.Failed):
                run.check_shape([step])
        for step in [{"do": "migrate", "direction": "back", "leased": True, "open": True, "error": "busy"},
                     {"do": "migrate", "direction": "back", "leased": 1},
                     {"do": "migrate", "direction": "back", "leased": True, "error": "busy", "stop": "copying"}]:
            with self.subTest(step=step), self.assertRaises(run.Failed):
                run.check_shape([step])
        for step in [{"do": "migrate", "direction": "back", "leased": True},
                     {"do": "migrate", "direction": "back", "leased": True, "error": "busy"}]:
            run.check_shape([step])
        moving = {"needs": ["migrate"], "steps": [{"do": "migrate", "direction": "forward"}]}
        status, output = self.outcome(self.fake("two", "[]"), {"m": moving})
        self.assertEqual(status, 1)
        self.assertIn("NOT COVERED m one->one: no migrator", output)

    def test_what_a_migrator_lacks_is_declared_and_found_in_the_steps(self):
        moves = {"do": "migrate", "direction": "forward", "leased": True}
        refuses = {"do": "migrate", "direction": "forward", "leased": True, "error": "busy"}
        folder = self.folder / "needs"
        folder.mkdir()
        for case, needs, message in [([moves], ["migrate"], r"the steps need \['leased_migrate', 'migrate'\]"),
                                     ([refuses], ["migrate"], r"the steps need \['migrate', 'refuses_leased'\]"),
                                     ([moves, refuses], ["leased_migrate", "migrate"], "refuses_leased")]:
            (folder / "c.json").write_text(json.dumps({"needs": needs, "steps": case}))
            with self.subTest(needs=needs), self.assertRaisesRegex(run.Failed, message):
                run.load(folder / "c.json")
        one = self.fake("one", "[]")
        keeps = {"needs": ["leased_migrate", "migrate"], "steps": [moves]}
        stops = {"needs": ["migrate", "refuses_leased"], "steps": [refuses]}
        status, output = self.outcome(one, {"keeps": keeps, "stops": stops}, "--migrator", "/bin/true",
                                      "--migrator-lacks", "leased_migrate")
        self.assertIn("NOT COVERED keeps one->one: migrator lacks leased_migrate", output)
        self.assertNotIn("migrator lacks refuses_leased", output)
        with contextlib.redirect_stderr(io.StringIO()), self.assertRaises(SystemExit):
            run.main(["--engine", "one=" + one, "--migrator-lacks", "unknown"])

    def test_records_see_every_column_and_storage_class(self):
        seen = []
        for number, value in enumerate(["'1'", "1", "x'31'", "NULL", "''"]):
            path = self.folder / f"r{number}"
            connection = sqlite3.connect(path)
            connection.executescript(f"CREATE TABLE t(a,b); INSERT INTO t VALUES('k',{value});")
            connection.close()
            seen.append(run.records(path)[0][1])
        self.assertEqual(len(set(seen)), 5)

    def test_records_reads_a_closed_write_ahead_log_store(self):
        path = self.folder / "wal"
        connection = sqlite3.connect(path)
        connection.executescript(
            "PRAGMA journal_mode=wal; CREATE TABLE t(a); INSERT INTO t VALUES(1); PRAGMA wal_checkpoint(TRUNCATE);")
        connection.close()
        # Some SQLite builds remove these on close and some keep them. A renamed store arrives without them.
        for side in self.folder.glob("wal-*"):
            side.unlink()
        self.assertEqual(sorted(p.name for p in self.folder.glob("wal*")), ["wal"])
        self.assertEqual([r[0] for r in run.records(path)], ["t"])
        with self.assertRaises(sqlite3.OperationalError):
            run.records(self.folder / "absent")
        self.assertFalse((self.folder / "absent").exists())


# A migrator that copies the fake store and fences what it left, except for the one flaw named by its mode.
MIGRATOR = """#!{python}
import json, os, pathlib, shutil, sqlite3, sys
mode = "{mode}"
request = json.loads(sys.stdin.readline())
source, target = request["from"], request["to"]
pending = request.get("stop")
if mode.startswith("busy"):
    if mode == "busy-fences":
        pathlib.Path(source + ".fenced").touch()
    if mode == "busy-leaves-target":
        pathlib.Path(target).touch()
    print(json.dumps({{"ok": False, "error": "busy"}}))
    sys.exit(0)
if mode == "refuses":
    print(json.dumps({{"ok": False, "error": "other"}}))
    sys.exit(0)
def stop(point):
    if pending == point and mode != "ignores-stop":
        said = "copying" if mode == "wrong-point" else point
        print(json.dumps({{"stopped": said}}), flush=True)
        os._exit(7)
if pending and mode == "dies-early":
    os._exit(7)
if pending and mode == "two-writers":
    pathlib.Path(target).touch()
if mode == "fences-early":
    pathlib.Path(source + ".fenced").touch()
if mode == "claims-early":
    stop("copying")
    stop("before_handover")
pathlib.Path(target + ".partial").touch()
stop("copying")
if mode not in ("no-fence", "keeps-source"):
    pathlib.Path(source + ".fenced").touch()
stop("before_handover")
if mode not in ("no-target", "keeps-source"):
    shutil.copyfile(source, target)
if mode == "half-target":
    pathlib.Path(target + ".half").touch()
if mode == "extra-table":
    sqlite3.connect(target).executescript("CREATE TABLE extra(a);")
stop("after_handover")
records = {{"extra-record": [["runs", "00"]], "no-report": None}}.get(mode, [])
print(json.dumps({{"ok": True, "result": {{"records": records}}}}))
"""


if __name__ == "__main__":
    unittest.main()
