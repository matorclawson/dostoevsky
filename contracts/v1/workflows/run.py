"""Run the contract cases against one or more engine drivers.

    python3 contracts/v1/workflows/run.py --engine NAME=PATH [--engine NAME=PATH] [--sqlite NAME] [--case NAME]
        [--migrator PATH] [--lacks NAME=FEATURE] [--golden DIR] [--record]

With several engines every case runs once for each ordered pair, including an
engine with itself; a "switch" step moves the store to the other one of the pair.
See README.md. Standard library only.
"""
import argparse
import base64
import hashlib
import json
import pathlib
import queue
import re
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time

CASES = pathlib.Path(__file__).resolve().parent / "cases"
GOLDEN = CASES.parent / "golden"
# A due time this large was given by a case as an absolute instant; smaller ones come from the clock.
GIVEN = 4_000_000_000_000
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
    "migrate": {"direction"},
}
OPTIONAL = {"delay": {"late", "current"}, "migrate": {"stop", "open", "error", "leased"}}
# What a case may need that a build under test can lack, and the step that shows a case needs it.
FEATURES = ("migrate", "start_once_at")
# What a migrator can do beyond moving a store, found in the steps that show it: "leased_migrate" moves a store while a
# run is leased and carries the lease over; "refuses_leased" refuses with "busy" while a run is leased. A migrator
# declares what it lacks with --migrator-lacks.
MIGRATOR_FEATURES = ("leased_migrate", "refuses_leased")
# Where a migration can be told to die: while copying, and just before and just after the new store takes over.
STOPS = {"copying", "before_handover", "after_handover"}
# How far a stored delay may be from the one asked for, in milliseconds.
EARLY, LATE = 250, 250


class Failed(Exception):
    pass


class Fenced(Failed):
    """The engine refused to open a store that was migrated away."""


class Engine:
    def __init__(self, path, db):
        self.process = subprocess.Popen([path], stdin=subprocess.PIPE, stdout=subprocess.PIPE)
        self.lines = queue.Queue()
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()
        try:
            reply = self.call({"op": "open", "db": db})
            if not reply["ok"]:
                raise (Fenced if reply.get("error") == "fenced" else Failed)(f"open: {reply}")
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
        extra = [line for line in iter(self.lines.get_nowait, None)]
        if extra:
            raise Failed(f"driver wrote replies nobody asked for: {extra[:3]}")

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


def join_reason(event, started):
    """The child ID in the reason the engine writes when a join fails, or None. A caller's failure text can have the
    same shape, so it counts only on a step at which this run started that very child; "started" maps the steps of one
    run's history so far to the children started there."""
    data = event.get("data")
    found = isinstance(data, str) and re.fullmatch(rf"child ({CHILD}) (failed|cancelled)", data)
    return found[1] if found and found[1] in started.get(event.get("step"), ()) else None


def note_children(event, started):
    data = event.get("data")
    if event.get("kind") == "ChildrenStarted" and isinstance(data, str):
        if re.fullmatch(rf'\["{CHILD}"(,"{CHILD}")*\]', data):
            started.setdefault(event.get("step"), set()).update(re.findall(CHILD, data))
            return True
    return False


class Case:
    def __init__(self, db):
        self.db = db
        self.saved = {}
        self.children = {}
        # For each run whose history was read, the children it started at each step, kept across the pages of that history.
        self.provenance = {}
        # What the case has registered and where it has started runs, for trying whether a store takes new work.
        self.definitions = set()
        self.queues = set()

    def alias(self, run):
        """child#1, child#2 and so on for random child run IDs; other IDs as they are."""
        if isinstance(run, str) and re.fullmatch(CHILD, run):
            return self.children.setdefault(run, f"child#{len(self.children) + 1}")
        return run

    def stable(self, result, run=None):
        """Replace what differs from run to run, only where the engine itself writes it: run IDs, and the due times
        and child IDs inside event data it builds. Inputs, results, signals and failures stay as they are. "run" is the
        run whose history this is: what it started is remembered from page to page, so that a failure to join on a later
        page still finds the children started on an earlier one."""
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
            started = self.provenance.setdefault(run, {}) if run is not None else {}
            out["events"] = [self.event(event, started) for event in out["events"]]
        return out

    def event(self, event, started):
        kind, data = event.get("kind"), event.get("data")
        if not isinstance(data, str):
            return event
        if kind in DUE_EVENTS:
            data = re.sub(r'\A\{"due":\d+,"name":', '{"due":T,"name":', data)
        elif note_children(event, started):
            data = re.sub(CHILD, lambda m: self.alias(m[0]), data)
        elif kind == "WorkflowFailed" and join_reason(event, started):
            data = re.sub(CHILD, lambda m: self.alias(m[0]), data)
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
            if not isinstance(got, str) or got in ("", "0"):
                raise Failed(f"{where}: want a string that is not empty or zero, got {got!r}")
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


def full_state(engine):
    """Everything describe and history show of every run, in an order and form that do not differ from run to run:
    runs started by a case by ID, then child runs in the order their parents list them and named child#N in that order;
    times and clock-made due times as "T"."""
    def ask(request):
        reply = engine.call(request)
        if not reply["ok"] or not isinstance(reply.get("result"), dict):
            raise Failed(f"full state {request['op']}: {reply}")
        return decode(reply["result"])

    runs = ask({"op": "list", "limit": 1000})["runs"]
    if len(runs) >= 1000:
        raise Failed("too many runs for a full state")
    order = sorted(run for run in runs if not re.fullmatch(CHILD, run))
    histories = {}
    for run in order:  # grows while it is walked
        events = ask({"op": "history", "run": run, "limit": 1000})["events"]
        if len(events) >= 1000:
            raise Failed("too many events for a full state")
        histories[run] = events
        for event in events:
            if event["kind"] == "ChildrenStarted":
                order += [child for child in json.loads(event["data"]) if child not in order]
    if sorted(order) != sorted(runs):
        raise Failed(f"runs that no parent lists, or listed runs that are gone: {sorted(set(order) ^ set(runs))}")
    children = [run for run in order if re.fullmatch(CHILD, run)]
    names = {run: f"child#{number}" for number, run in enumerate(children, 1)}

    def named(text):
        return re.sub(CHILD, lambda m: names.get(m[0], m[0]), text)

    def clock(due):
        if not isinstance(due, str) or not due.isdigit():
            raise Failed(f"a due time that is not a decimal string: {due!r}")
        return due if due == "0" or int(due) >= GIVEN else "T"

    out = []
    for run in order:
        described = ask({"op": "describe", "run": run})
        if re.fullmatch(CHILD, str(described.get("id"))):
            described["id"] = named(described["id"])
        described["due"] = clock(described.get("due"))
        events, started = [], {}
        for event in histories[run]:
            kind, data, when = event.get("kind"), event.get("data"), event.get("time")
            if not isinstance(when, str) or not when.isdigit() or when == "0":
                raise Failed(f"an event time that is not a decimal string of a time: {when!r}")
            if kind in DUE_EVENTS and isinstance(data, str):
                data = re.sub(r'\A\{"due":\d+,"name":', '{"due":T,"name":', data)
            elif note_children(event, started) or (kind == "WorkflowFailed" and join_reason(event, started)):
                data = named(data)
            events.append(dict(event, data=data, time="T"))
        out.append({"run": described, "events": events})
    return out


def exact(value):
    """A value as text that differs whenever a key set, a value or the type of a value differs."""
    return json.dumps(value, sort_keys=True)


def compare_golden(state, path, record):
    """A case's final state against the one recorded from the reference, so that one engine alone is held to every
    field and byte, not only to what the steps expect."""
    if record:
        path.parent.mkdir(exist_ok=True)
        lines = ",\n".join(" " + json.dumps(run, sort_keys=True) for run in state)
        path.write_text("[\n" + lines + "\n]\n" if state else "[]\n")
        return
    if not path.exists():
        raise Failed(f"no recorded final state {path.name}")
    want = json.loads(path.read_text())
    if exact(want) != exact(state):
        for number, (w, g) in enumerate(zip(want, state)):
            if exact(w) != exact(g):
                raise Failed(f"final state differs from {path.name} at run {number}: want {w}, got {g}")
        raise Failed(f"final state differs from {path.name}: want {len(want)} runs, got {len(state)}")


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
            unknown = set(step) - RUNNER[do] - {"do"} - OPTIONAL.get(do, set())
            if RUNNER[do] - set(step):
                raise Failed(f"step {number}: {do} needs {sorted(RUNNER[do])}")
            if do == "migrate" and (step["direction"] not in ("forward", "back")
                                    or ("stop" in step and step["stop"] not in STOPS)
                                    or ("open" in step and "error" not in step)
                                    or ("error" in step and "open" not in step and "leased" not in step)
                                    or ("open" in step and (step["open"] is not True or "stop" in step))
                                    or ("leased" in step and (step["leased"] is not True or "open" in step))
                                    or ("leased" in step and "error" in step and "stop" in step)):
                raise Failed(f"step {number}: bad migrate step")
        else:
            raise Failed(f"step {number}: unknown action {do!r}")
        if unknown:
            raise Failed(f"step {number}: unknown keys {sorted(unknown)}")


def differ(want, got):
    """Counts per table, and how many records of each side the other lacks."""
    if not isinstance(got, list):
        return f"no record report: {got!r}"
    want, got = [tuple(r) for r in want], [tuple(r) for r in got]
    tables = sorted({r[0] for r in want + got})
    counts = {t: (sum(r[0] == t for r in want), sum(r[0] == t for r in got)) for t in tables}
    return (f"records differ; (expected, got) per table {counts}; {len(set(want) - set(got))} missing, "
            f"{len(set(got) - set(want))} unexpected")


def rich_step(step):
    """Whether a register step has a step of a kind beyond activity, signal, timer and switch, or fields beyond the
    store's: labels, jumps and switches are the store's now; children are not."""
    if step.get("do") not in ("register",):
        return False
    return any(s.get("kind") not in ("activity", "signal", "timer", "switch")
               or set(s) - {"kind", "name", "attempts", "backoff_ms", "millis", "retry_delays_ms",
                            "label", "next", "field", "cases", "default"}
               for s in step.get("steps", []))


def timer_step(step):
    return step.get("do") == "register" and any(s.get("kind") == "timer" for s in step.get("steps", []))


def migrator_needs(steps):
    """The migrator features the steps show: a migration marked "leased" that succeeds moves a lease; one that is
    refused shows the refusal."""
    found = set()
    for step in steps:
        if step.get("do") == "migrate" and step.get("leased"):
            found.add("refuses_leased" if "error" in step else "leased_migrate")
    return found


def load(path):
    """A case file's steps and needs. What a case needs is declared, so that no build is excused from a case by
    accident or fails one unannounced."""
    case = json.loads(path.read_text())
    if set(case) - {"about", "needs", "steps"}:
        raise Failed(f"unknown keys {sorted(set(case) - {'about', 'needs', 'steps'})}")
    steps, needs = case["steps"], case.get("needs", [])
    used = sorted(({step.get("do") for step in steps} & set(FEATURES)) | migrator_needs(steps))
    if needs != used:
        raise Failed(f'"needs" is {needs}, the steps need {used}')
    return steps, needs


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


def records(db):
    """One [table, SHA-256] for every row of the Go engine's SQLite file, sorted. The hash covers the table name and
    each column in order: a letter for its storage class, then the length as 8 bytes, big endian, then the bytes."""
    # Not mode=ro: a closed write-ahead-log database may have no shared-memory file, and some SQLite builds then refuse
    # a read-only open. mode=rw still fails on a missing file.
    connection = sqlite3.connect(pathlib.Path(db).absolute().as_uri() + "?mode=rw", uri=True)
    connection.text_factory = bytes
    try:
        connection.execute("PRAGMA query_only=ON")
        out = []
        tables = connection.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()
        for (name,) in tables:
            table = name.decode()
            columns = [row[1].decode() for row in connection.execute(f'PRAGMA table_info("{table}")')]
            select = ",".join(f'typeof("{c}"),"{c}"' for c in columns)
            for row in connection.execute(f'SELECT {select} FROM "{table}"'):
                digest = hashlib.sha256()
                fields = [(b"t", name)]
                for kind, value in zip(row[::2], row[1::2]):
                    if value is None:
                        value = b""
                    elif not isinstance(value, bytes):
                        value = str(value).encode()
                    fields.append((kind[:1], value))
                for kind, value in fields:
                    digest.update(kind + len(value).to_bytes(8, "big") + value)
                out.append([table, digest.hexdigest()])
        return sorted(out)
    finally:
        connection.close()


def migrate(migrator, request):
    """One migration by its own process: its reply, or {"stopped": POINT} from one that died at a stop and said so."""
    try:
        done = subprocess.run([migrator], input=(json.dumps(request) + "\n").encode(), stdout=subprocess.PIPE,
                              timeout=REPLY_SECONDS)
    except subprocess.TimeoutExpired:
        raise Failed("the migration did not end") from None
    lines = done.stdout.splitlines()
    if len(lines) != 1:
        raise Failed(f"migrator exited with status {done.returncode} without one line: {done.stdout!r}")
    reply = json.loads(lines[0])
    if isinstance(reply, dict) and set(reply) == {"stopped"} and done.returncode != 0:
        return reply
    if done.returncode != 0 or not isinstance(reply, dict) or not isinstance(reply.get("ok"), bool):
        raise Failed(f"not a reply to migrate, status {done.returncode}: {reply!r}")
    return reply


def admits(engine, db, case):
    """The new work the engine takes on the store and the work it refuses as fenced, each a list of ops. It is tried on
    a copy: a lease from every queue the case started a run on, a new definition, and a new run of every definition the
    case registered. Any other refusal fails, since it does not show that the store is fenced. A path with nothing at it
    takes no work."""
    db = pathlib.Path(db)
    if not db.exists():
        return [], []
    with tempfile.TemporaryDirectory() as folder:
        copy = pathlib.Path(folder).resolve() / "store"
        shutil.copytree(db.parent, copy)
        try:
            probe = Engine(engine, str(copy / db.name))
        except Fenced:
            return [], ["open"]
        except Failed as e:
            raise Failed(f"cannot tell whether the store takes work: {e}") from None
        try:
            requests = [{"op": "poll", "queue": q, "lease_ms": 60000} for q in sorted(case.queues)]
            steps = [{"kind": "activity", "name": "probe"}]
            requests.append({"op": "register", "name": "writable-probe", "version": 1, "steps": steps})
            for number, (name, version) in enumerate(sorted(case.definitions)):
                requests.append({"op": "start", "run": f"writable-probe-{number}", "name": name, "version": version,
                                 "queue": "writable-probe", "input": encode("0")})
            took, refused = [], []
            for request in requests:
                reply = probe.call(request)
                if reply["ok"]:
                    # A poll that finds nothing shows neither.
                    if request["op"] != "poll" or (reply.get("result") or {}).get("task") is not None:
                        took.append(request["op"])
                elif reply.get("error") == "fenced":
                    refused.append(request["op"])
                else:
                    raise Failed(f"cannot tell whether the store takes work: {request['op']} got {reply}")
            return took, refused
        finally:
            probe.kill()


def tree(db):
    """Every file beside the store, by name and content: what a refused migration must leave as it found it."""
    folder = pathlib.Path(db).parent
    return {str(f.relative_to(folder)): hashlib.sha256(f.read_bytes()).hexdigest()
            for f in sorted(folder.rglob("*")) if f.is_file()}


def takes_all(engine, db, case):
    took, refused = admits(engine, db, case)
    return bool(took) and not refused


def after_crash(where, stop, source, target, case):
    """What a migration that died at "stop" must have left: while copying, the source as it was and nothing to use at
    the target; before the handover, still nothing to use at the target; after it, only the target. Which stop was
    reached is the migrator's own word; before the handover the runner can see only that something was written."""
    if stop != "after_handover" and not any(pathlib.Path(target[1]).parent.iterdir()):
        raise Failed(f"{where}: said it stopped at {stop} without having written anything at the target")
    left, arrived = admits(source[0], source[1], case)[0], admits(target[0], target[1], case)[0]
    if left and arrived:
        raise Failed(f"{where}: after the crash both stores take new work")
    if stop == "copying" and not takes_all(source[0], source[1], case):
        raise Failed(f"{where}: after a crash while copying the source no longer takes all work")
    if stop != "after_handover" and arrived:
        raise Failed(f"{where}: the target takes work before the handover")
    if stop == "after_handover" and (left or not takes_all(target[0], target[1], case)):
        raise Failed(f"{where}: after the handover the target does not take all work alone")


def run_case(steps, first, second, sqlite=(), migrator=None, golden=None, record=False):
    """Runs one case. The engines whose paths are in "sqlite" keep the Go engine's SQLite file: only while one of
    them has the store open are "db" steps run and the schema compared. Returns the number of "db" steps left out."""
    check_shape(steps)
    skipped = 0
    with tempfile.TemporaryDirectory() as folder:
        root = pathlib.Path(folder).resolve()

        def place(number):
            """Where the store lives: each migration gets a new directory of its own."""
            (root / str(number)).mkdir()
            return str(root / str(number) / "db")

        case = Case(place(0))
        migrations = 0
        paths = [first, second]
        engine = Engine(paths[0], case.db)
        try:
            fresh = case.query(SCHEMA) if paths[0] in sqlite else None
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
                elif do == "migrate":
                    forward = step["direction"] == "forward"
                    if (forward and paths[0] not in sqlite) or (not forward and paths[1] not in sqlite):
                        raise Failed(f"{where}: forward leaves a SQLite file, back arrives in one")
                    before = snapshot(engine)
                    source = case.db
                    request = {"op": "migrate", "direction": step["direction"], "from": source}
                    if "leased" in step and "error" in step:
                        # The log records a lease: the migrator must refuse, leave the source as it was, still
                        # writable, and leave nothing at the target that takes work.
                        engine.close()
                        shut = tree(case.db)
                        migrations += 1
                        target = place(migrations)
                        reply = migrate(migrator, dict(request, to=target))
                        if reply.get("ok") is not False or reply.get("error") != step["error"]:
                            raise Failed(f"{where}: want error {step['error']} while a run is leased, got {reply}")
                        if tree(case.db) != shut:
                            raise Failed(f"{where}: the refused migration changed the source files")
                        if tree(target) and admits(paths[1], target, case)[0]:
                            raise Failed(f"{where}: the refused migration left a writable store")
                        engine = Engine(paths[0], case.db)
                        after = snapshot(engine)
                        if before != after:
                            raise Failed(f"{where}: after the refused migration {after!r}, not {before!r}")
                        if not takes_all(paths[0], source, case):
                            raise Failed(f"{where}: after the refused migration the source no longer takes all work")
                        continue
                    if "open" in step:
                        target = place(migrations + 1)
                        migrations += 1
                        held = records(source) if paths[0] in sqlite else None
                        reply = migrate(migrator, dict(request, to=target))
                        if reply.get("ok") is not False or reply.get("error") != step["error"]:
                            raise Failed(f"{where}: want error {step['error']} while the store is open, got {reply}")
                        if (snapshot(engine) != before or (held is not None and records(source) != held)
                                or not takes_all(paths[0], source, case)):
                            raise Failed(f"{where}: the refused migration changed the open store")
                        if admits(paths[1], target, case)[0]:
                            raise Failed(f"{where}: the refused migration left a writable store")
                        continue
                    engine.close()
                    migrations += 1
                    target = place(migrations)
                    request["to"] = target
                    kept = records(source) if paths[0] in sqlite else None
                    if "stop" in step:
                        reply = migrate(migrator, dict(request, stop=step["stop"]))
                        if "stopped" not in reply:
                            raise Failed(f"{where}: the migration did not die at {step['stop']}: {reply}")
                        if reply["stopped"] != step["stop"]:
                            raise Failed(f"{where}: stopped at {reply['stopped']!r}, not {step['stop']}")
                        after_crash(where, step["stop"], (paths[0], source), (paths[1], target), case)
                    reply = migrate(migrator, request)
                    if not reply.get("ok"):
                        raise Failed(f"{where}: the migration was refused or died: {reply}")
                    reported = (reply.get("result") or {}).get("records")
                    held = (reply.get("result") or {}).get("leased_runs")
                    if held is not None and bool(held) != bool(step.get("leased")):
                        raise Failed(f"{where}: the step is {'' if step.get('leased') else 'not '}marked leased, but "
                                     f"the migrator moved {held} leased runs")
                    if kept is not None and reported != kept:
                        raise Failed(f"{where}: {differ(kept, reported)}")
                    took = admits(paths[0], source, case)[0]
                    if took:
                        raise Failed(f"{where}: the store left behind still takes new work: {took}")
                    took, refused = admits(paths[1], target, case)
                    if not took:
                        raise Failed(f"{where}: the new store takes no new work")
                    if refused:
                        raise Failed(f"{where}: the new store takes only some work, not {refused}")
                    if paths[1] in sqlite:
                        arrived = records(target)
                        if reported != arrived:
                            raise Failed(f"{where}: the report is not what arrived: {differ(arrived, reported)}")
                    case.db = target
                    paths.reverse()
                    engine = Engine(paths[0], case.db)
                    after = snapshot(engine)
                    if before != after:
                        raise Failed(f"{where}: after the migration {after!r}, not {before!r}")
                    if fresh is not None and paths[0] in sqlite and case.query(SCHEMA) != fresh:
                        raise Failed(f"{where}: the SQLite file arrived with another schema: {case.query(SCHEMA)}")
                elif do == "kill":
                    before = snapshot(engine)
                    engine.kill()
                    engine = Engine(paths[0], case.db)
                    after = snapshot(engine)
                    if before != after:
                        raise Failed(f"{where}: after the kill {after!r}, not {before!r}")
                else:
                    request = request_for(case, step)
                    reply = engine.call(request)
                    if "error" in step:
                        if reply.get("ok") or reply.get("error") != step["error"]:
                            raise Failed(f"{where}: want error {step['error']}, got {reply}")
                        continue
                    if not reply.get("ok"):
                        raise Failed(f"{where}: {reply}")
                    if do == "register":
                        case.definitions.add((step.get("name"), step.get("version")))
                    elif do in ("start", "start_once", "start_once_at"):
                        case.queues.add(case.substitute(step.get("queue")))
                    result = decode(reply.get("result"))
                    stable = case.stable(result, request.get("run") if do == "history" else None)
                    if "expect" in step:
                        case.match(case.substitute(step["expect"], expected=True), stable, where)
                    for name, path in step.get("save", {}).items():
                        value = result
                        for part in path.split("."):
                            if not isinstance(value, dict) or part not in value:
                                raise Failed(f"{where}: nothing at {path} in {result!r}")
                            value = value[part]
                        case.saved[name] = value
            if golden is not None:
                compare_golden(full_state(engine), golden, record)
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
    parser.add_argument("--lacks", action="append", default=[], metavar="NAME=FEATURE",
                        help="an engine that does not have a feature: its cases that need it print NOT COVERED")
    parser.add_argument("--migrator", metavar="PATH", help="runs migrations; without it their cases print NOT COVERED")
    parser.add_argument("--migrator-lacks", action="append", default=[], choices=MIGRATOR_FEATURES, metavar="FEATURE",
                        help="declares what the migrator cannot do (" + " or ".join(MIGRATOR_FEATURES) + "); the cases "
                        "that need it print NOT COVERED")
    parser.add_argument("--cases", type=pathlib.Path, default=CASES)
    parser.add_argument("--golden", type=pathlib.Path,
                        help="the recorded final states; by default those beside the built-in cases")
    parser.add_argument("--record", action="store_true", help="write the recorded final states instead of comparing")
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
    lacks = set()
    for text in options.lacks:
        name, _, feature = text.partition("=")
        if name not in engines or feature not in FEATURES + tuple(sorted(OPS)) + ("rich_steps", "timer_steps"):
            parser.error(f"--lacks {text!r}: not a given engine and a known feature, operation, rich_steps or timer_steps")
        lacks.add((name, feature))
    migrator_lacks = set(options.migrator_lacks)
    sqlite = {engines[name] for name in options.sqlite}
    migrator = str(pathlib.Path(options.migrator).resolve()) if options.migrator else None
    golden = options.golden or (GOLDEN if options.cases == CASES else None)
    if options.record and (golden is None or len(pairs) != 1):
        parser.error("--record writes one engine's states: give one --pair and, with other cases, --golden")
    passed = failed = uncovered = unread = 0
    for name, path in files.items():
        for first, second in pairs:
            label = f"{name} {first}->{second}"
            try:
                steps, needs = load(path)
                # An engine that lacks an operation, or the steps beyond activity and signal, is excused only from the
                # cases that use them, found in the steps; the case files declare nothing for these.
                used = set(needs) | ({step.get("do") for step in steps} & OPS) | (
                    {"rich_steps"} if any(rich_step(step) for step in steps) else set()) | (
                    {"timer_steps"} if any(timer_step(step) for step in steps) else set())
                missing = sorted({f"{engine} lacks {feature}" for engine in (first, second) for feature in used
                                  if (engine, feature) in lacks})
                if "migrate" in needs and migrator is None:
                    missing.append("no migrator")
                missing += [f"migrator lacks {feature}" for feature in sorted(set(needs) & migrator_lacks)]
                if missing:
                    uncovered += 1
                    print(f"NOT COVERED {label}: {', '.join(missing)}")
                    continue
                unread += run_case(steps, engines[first], engines[second], sqlite, migrator,
                                   golden / path.name if golden else None, options.record)
                passed += 1
                print("PASS", label)
            except Exception as e:  # whatever an engine does wrong fails its case, and the rest still run
                failed += 1
                print("FAIL", label, f"{type(e).__name__}: {e}")
    counts = f"{passed} passed, {failed} failed" + (f", {uncovered} NOT COVERED" if uncovered else "")
    print(f"{counts}; {unread} db steps left out")
    return 0 if passed and not failed else 1


if __name__ == "__main__":
    sys.exit(main())
