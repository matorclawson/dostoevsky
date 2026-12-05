"""Run the contract cases against one or more engine drivers.

    python3 contracts/v1/workflows/run.py --engine NAME=PATH [--engine NAME=PATH] [--sqlite NAME] [--case NAME]

With several engines every case runs once for each ordered pair, including an
engine with itself; a "switch" step moves the store to the other one of the pair.
See README.md. Standard library only.
"""
import argparse
import base64
import json
import pathlib
import queue
import re
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

CASES = pathlib.Path(__file__).resolve().parent / "cases"
BYTES = {"input", "value", "failure", "data"}
CHILD = "child-[0-9a-f]{32}"
# Events whose data the engine builds around its own due time.
DUE_EVENTS = {"ActivityScheduled", "SignalWaitStarted", "TimerStarted"}
REPLY_SECONDS = 30
# The fields a request may carry. "state" and "after" are not bytes.
FIELDS = {"name", "version", "steps", "run", "queue", "input", "attrs", "lease_ms", "token",
          "value", "failure", "key", "equal", "state", "after", "after_id", "limit", "at_ms"}
OPS = {"register", "start", "start_once", "start_once_at", "poll", "finish", "fail_permanent", "heartbeat", "signal",
       "cancel", "attributes", "describe", "history", "list", "find", "next_due"}
RUNNER = {
    "switch": set(),
    "kill": set(),
    "sleep": {"ms"},
    "db": {"query", "rows"},
    "delay": {"run", "kind", "ms"},
}
# How far a stored delay may be from the one asked for, in milliseconds.
EARLY, LATE = 250, 250


class Failed(Exception):
    pass


class Engine:
    def __init__(self, path, db):
        self.process = subprocess.Popen([path], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.lines = queue.Queue()
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        try:
            reply = self.call({"op": "open", "db": db})
            if not reply["ok"]:
                raise Failed(f"open: {reply}")
        except BaseException:
            self.kill()
            raise

    def _read(self):
        for line in self.process.stdout:
            self.lines.put(line)
        self.lines.put(None)

    def call(self, request):
        try:
            self.process.stdin.write((json.dumps(request) + "\n").encode())
            self.process.stdin.flush()
            line = self.lines.get(timeout=REPLY_SECONDS)
        except (BrokenPipeError, queue.Empty) as e:
            raise Failed(f"no reply to {request['op']}: {type(e).__name__}") from None
        if line is None:
            raise Failed(f"driver ended during {request['op']}")
        reply = json.loads(line)
        if not isinstance(reply, dict) or not isinstance(reply.get("ok"), bool):
            raise Failed(f"not a reply to {request['op']}: {reply!r}")
        return reply

    def close(self):
        self.process.stdin.close()
        status = self._end()
        if status != 0:
            raise Failed(f"driver exited with status {status}")

    def kill(self):
        self.process.kill()
        self._end()

    def _end(self):
        status = self.process.wait(timeout=REPLY_SECONDS)
        self.reader.join(timeout=REPLY_SECONDS)
        self.process.stdout.close()
        try:
            self.process.stdin.close()
        except BrokenPipeError:
            pass
        return status


def encode(value):
    """A byte field in a case file is text, or {"base64": ...}."""
    if isinstance(value, dict) and set(value) == {"base64"}:
        return value["base64"]
    if not isinstance(value, str):
        raise Failed(f"byte field must be text: {value!r}")
    return base64.b64encode(value.encode()).decode()


def decode(result):
    """Turn the byte fields of a reply back into the form case files use."""
    if isinstance(result, list):
        return [decode(v) for v in result]
    if not isinstance(result, dict):
        return result
    out = {}
    for key, value in result.items():
        if key == "attrs":
            out[key] = value
        elif key in BYTES and isinstance(value, str):
            raw = base64.b64decode(value, validate=True)
            try:
                out[key] = raw.decode()
            except UnicodeDecodeError:
                out[key] = {"base64": value}
        else:
            out[key] = decode(value)
    return out


class Case:
    def __init__(self, db):
        self.db = db
        self.saved = {}
        self.children = {}

    def alias(self, run):
        """child#1, child#2 and so on for random child run IDs; other IDs as they are."""
        if isinstance(run, str) and re.fullmatch(CHILD, run):
            return self.children.setdefault(run, f"child#{len(self.children) + 1}")
        return run

    def stable(self, result):
        """Replace what differs from run to run, only where the engine itself writes it: run IDs, and the due times
        and child IDs inside event data it builds. Inputs, results, signals and failures stay as they are."""
        if not isinstance(result, dict):
            return result
        out = dict(result)
        if isinstance(out.get("task"), dict):
            out["task"] = dict(out["task"], run=self.alias(out["task"].get("run")))
        if "id" in out:
            out["id"] = self.alias(out["id"])
        if isinstance(out.get("runs"), list):
            out["runs"] = [self.alias(run) for run in out["runs"]]
        if isinstance(out.get("events"), list):
            out["events"] = [self.event(event) for event in out["events"]]
        return out

    def event(self, event):
        kind, data = event.get("kind"), event.get("data")
        if not isinstance(data, str):
            return event
        if kind in DUE_EVENTS:
            data = re.sub(r'\A\{"due":\d+,"name":', '{"due":T,"name":', data)
        elif kind == "ChildrenStarted" and re.fullmatch(rf'\["{CHILD}"(,"{CHILD}")*\]', data):
            data = re.sub(CHILD, lambda m: self.alias(m[0]), data)
        elif kind == "WorkflowFailed":
            found = re.fullmatch(rf"child ({CHILD}) (failed|cancelled)", data)
            if found:
                data = f"child {self.alias(found[1])} {found[2]}"
        return dict(event, data=data)

    def substitute(self, value, expected=False):
        """Replace "$name" by what was saved. In an expectation a saved child ID becomes its child#N."""
        if isinstance(value, list):
            return [self.substitute(v, expected) for v in value]
        if isinstance(value, dict):
            return {k: self.substitute(v, expected) for k, v in value.items()}
        if isinstance(value, str) and value.startswith("$") and value[1:].isidentifier():
            if value[1:] not in self.saved:
                raise Failed(f"nothing saved as {value}")
            saved = self.saved[value[1:]]
            return self.alias(saved) if expected else saved
        return value

    def match(self, want, got, where):
        if want == "<nonzero>":
            if got in (None, 0, "", "0", False, [], {}):
                raise Failed(f"{where}: want a value, got {got!r}")
            return
        if isinstance(want, dict) and isinstance(got, dict):
            for key, value in want.items():
                if key not in got:
                    raise Failed(f"{where}.{key}: missing from {got!r}")
                self.match(value, got[key], f"{where}.{key}")
            return
        if isinstance(want, list) and isinstance(got, list):
            if len(want) != len(got):
                raise Failed(f"{where}: want {len(want)} items, got {got!r}")
            for i, (w, g) in enumerate(zip(want, got)):
                self.match(w, g, f"{where}[{i}]")
            return
        if type(want) is not type(got) or want != got:
            raise Failed(f"{where}: want {want!r}, got {got!r}")

    def query(self, sql):
        connection = sqlite3.connect(pathlib.Path(self.db).as_uri() + "?mode=ro", uri=True)
        try:
            return [list(row) for row in connection.execute(sql)]
        finally:
            connection.close()


def snapshot(engine):
    """What the public reads show: every run with its description and history, and for every state, attribute and
    queue found there the matching list, find and next_due."""
    def ask(request):
        reply = engine.call(request)
        if not reply["ok"] or not isinstance(reply.get("result"), dict):
            raise Failed(f"snapshot {request['op']}: {reply}")
        return reply["result"]

    runs = ask({"op": "list", "limit": 1000})["runs"]
    if len(runs) >= 1000:
        raise Failed("too many runs for a snapshot")
    out = {}
    states, attrs, queues = set(), set(), set()
    for run in runs:
        events = ask({"op": "history", "run": run, "limit": 1000})["events"]
        if len(events) >= 1000:
            raise Failed("too many events for a snapshot")
        described = ask({"op": "describe", "run": run})
        out[run] = [described, events]
        states.add(described.get("state", ""))
        queues.add(described.get("queue", ""))
        attrs.update((described.get("attrs") or {}).items())
    reads = [{"op": "list", "state": state, "limit": 1000} for state in sorted(states)]
    reads += [{"op": "find", "key": key, "equal": value, "limit": 1000} for key, value in sorted(attrs)]
    reads += [{"op": "next_due", "queue": q} for q in sorted(queues)]
    return out, [ask(read) for read in reads]


SCHEMA = "SELECT type,name,tbl_name,sql FROM sqlite_master ORDER BY type,name"


def request_for(case, step):
    request = {"op": step["do"]}
    for key, value in step.items():
        if key in FIELDS:
            # A definition holds labels such as "$end", never saved names.
            if key != "steps":
                value = case.substitute(value)
            request[key] = encode(value) if key in BYTES else value
    return request


def check_shape(steps):
    """Refuse a case that holds anything the runner would silently skip."""
    if not steps:
        raise Failed("no steps")
    for number, step in enumerate(steps, 1):
        do = step.get("do")
        if do in OPS:
            unknown = set(step) - FIELDS - {"do", "expect", "error", "save"}
            if "error" in step and ("expect" in step or "save" in step):
                raise Failed(f"step {number}: a refused request has no result")
        elif do in RUNNER:
            unknown = set(step) - RUNNER[do] - {"do"} - ({"late", "current"} if do == "delay" else set())
            if RUNNER[do] - set(step):
                raise Failed(f"step {number}: {do} needs {sorted(RUNNER[do])}")
        else:
            raise Failed(f"step {number}: unknown action {do!r}")
        if unknown:
            raise Failed(f"step {number}: unknown keys {sorted(unknown)}")


def delay(engine, case, step, where):
    """The latest event of "kind" set a time "ms" after its own: the due time in its data where the engine writes one
    there, else the run's. With "current" the run must still be waiting for that same due time."""
    run = case.substitute(step["run"])
    described = engine.call({"op": "describe", "run": run})
    history = engine.call({"op": "history", "run": run, "limit": 1000})
    if not described["ok"] or not history["ok"]:
        raise Failed(f"{where}: {described} {history}")
    events = [e for e in history["result"]["events"] if e["kind"] == step["kind"]]
    if not events:
        raise Failed(f"{where}: no {step['kind']} event")
    written = re.match(r'\{"due":(\d+),', base64.b64decode(events[-1]["data"]).decode(errors="replace"))
    due = int(written[1] if written else described["result"]["due"])
    got = due - int(events[-1]["time"])
    if not step["ms"] - EARLY <= got <= step["ms"] + step.get("late", LATE):
        raise Failed(f"{where}: due {got} ms after the event, want about {step['ms']}")
    if step.get("current") and int(described["result"]["due"]) != due:
        raise Failed(f"{where}: the event says due {due}, the run {described['result']['due']}")


def run_case(steps, first, second, sqlite=()):
    """Runs one case. The engines whose paths are in "sqlite" keep the Go engine's SQLite file: only while one of
    them has the store open are "db" steps run and the schema compared. Returns the number of "db" steps left out."""
    check_shape(steps)
    skipped = 0
    with tempfile.TemporaryDirectory() as folder:
        case = Case(str(pathlib.Path(folder).resolve() / "db"))
        paths = [first, second]
        engine = Engine(paths[0], case.db)
        try:
            for number, step in enumerate(steps, 1):
                do = step["do"]
                where = f"step {number} {do}"
                if do == "sleep":
                    time.sleep(step["ms"] / 1000)
                elif do == "delay":
                    delay(engine, case, step, where)
                elif do == "db":
                    if paths[0] in sqlite:
                        case.match(case.substitute(step["rows"]), case.query(step["query"]), where)
                    else:
                        skipped += 1
                elif do == "switch":
                    if (paths[0] in sqlite) != (paths[1] in sqlite):
                        raise Failed(f"{where}: the two engines do not keep the same kind of store")
                    schema = (lambda: case.query(SCHEMA)) if paths[0] in sqlite else (lambda: None)
                    before = snapshot(engine), schema()
                    engine.close()
                    paths.reverse()
                    engine = Engine(paths[0], case.db)
                    after = snapshot(engine), schema()
                    if before != after:
                        raise Failed(f"{where}: the other engine reads {after!r}, not {before!r}")
                elif do == "kill":
                    before = snapshot(engine)
                    engine.kill()
                    engine = Engine(paths[0], case.db)
                    after = snapshot(engine)
                    if before != after:
                        raise Failed(f"{where}: after the kill {after!r}, not {before!r}")
                else:
                    reply = engine.call(request_for(case, step))
                    if "error" in step:
                        if reply.get("ok") or reply.get("error") != step["error"]:
                            raise Failed(f"{where}: want error {step['error']}, got {reply}")
                        continue
                    if not reply.get("ok"):
                        raise Failed(f"{where}: {reply}")
                    result = decode(reply.get("result"))
                    stable = case.stable(result)
                    if "expect" in step:
                        case.match(case.substitute(step["expect"], expected=True), stable, where)
                    for name, path in step.get("save", {}).items():
                        value = result
                        for part in path.split("."):
                            if not isinstance(value, dict) or part not in value:
                                raise Failed(f"{where}: nothing at {path} in {result!r}")
                            value = value[part]
                        case.saved[name] = value
            engine.close()
        finally:
            if engine.process.poll() is None:
                engine.kill()
    return skipped


def main(arguments=None):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    parser.add_argument("--engine", action="append", required=True, metavar="NAME=PATH")
    parser.add_argument("--case", action="append", help="a case file's name without .json")
    parser.add_argument("--pair", action="append", metavar="FIRST:SECOND", help="run only these ordered pairs")
    parser.add_argument("--sqlite", action="append", default=[], metavar="NAME", help="an engine on the SQLite file")
    parser.add_argument("--without", action="append", default=[], metavar="NAME:CASE",
                        help="an engine that lacks what a case needs; the case is reported as skipped")
    parser.add_argument("--cases", type=pathlib.Path, default=CASES)
    options = parser.parse_args(arguments)
    engines = {}
    for text in options.engine:
        name, found, path = text.partition("=")
        if not (name and found and path) or name in engines:
            parser.error(f"bad or repeated engine {text!r}")
        engines[name] = str(pathlib.Path(path).resolve())
    files = {p.stem: p for p in sorted(options.cases.glob("*.json"))}
    for name in options.case or []:
        if name not in files:
            parser.error(f"unknown case {name!r}")
    if options.case:
        files = {name: files[name] for name in options.case}
    pairs = [(first, second) for first in engines for second in engines]
    if options.pair:
        pairs = [tuple(text.split(":")) for text in options.pair]
        for pair in pairs:
            if len(pair) != 2 or not set(pair) <= set(engines):
                parser.error(f"bad pair {':'.join(pair)!r}")
    if not set(options.sqlite) <= set(engines):
        parser.error("--sqlite names an unknown engine")
    without = set()
    for text in options.without:
        name, _, case = text.partition(":")
        if name not in engines or case not in {p.stem for p in options.cases.glob("*.json")}:
            parser.error(f"bad --without {text!r}")
        without.add((name, case))
    sqlite = {engines[name] for name in options.sqlite}
    passed = failed = skipped = unread = 0
    for name, path in files.items():
        for first, second in pairs:
            label = f"{name} {first}->{second}"
            if (first, name) in without or (second, name) in without:
                skipped += 1
                print("SKIP", label)
                continue
            try:
                steps = json.loads(path.read_text())["steps"]
                unread += run_case(steps, engines[first], engines[second], sqlite)
                passed += 1
                print("PASS", label)
            except Exception as e:  # whatever an engine does wrong fails its case, and the rest still run
                failed += 1
                print("FAIL", label, f"{type(e).__name__}: {e}")
    print(f"{passed} passed, {failed} failed, {skipped} skipped; {unread} db steps left out")
    return 0 if passed and not failed else 1


if __name__ == "__main__":
    sys.exit(main())
