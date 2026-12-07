#!/usr/bin/env python3
"""A stand-in migrator between two SQLite files of the Go engine.

It lets the migration cases and the runner be checked against the reference before any migration into the Dostoevsky
log exists. It is not that migration. It moves leases; with STAND_IN_REFUSES_LEASED set it refuses with busy, touching
nothing, while a run is leased. Standard library only.
"""
import json
import os
import pathlib
import sqlite3
import sys

# No compiled files beside the sources: the source release copies this directory.
sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import run  # noqa: E402

FENCE = "migrated_away"


def die(request, point):
    if request.get("stop") == point:
        print(json.dumps({"stopped": point}), flush=True)
        os._exit(7)


def copy(source, partial, request):
    if os.path.exists(partial):
        os.remove(partial)
    target = sqlite3.connect(partial, isolation_level=None)
    try:
        target.execute("BEGIN")
        schema = "SELECT type,name,sql FROM sqlite_master WHERE sql IS NOT NULL AND type=? ORDER BY rowid"
        for _, name, sql in source.execute(schema, ("table",)).fetchall():
            table = name.decode()
            target.execute(sql.decode())
            columns = [row[1].decode() for row in source.execute(f'PRAGMA table_info("{table}")')]
            select = ",".join(f'typeof("{c}"),"{c}"' for c in columns)
            for row in source.execute(f'SELECT {select} FROM "{table}" ORDER BY rowid'):
                kinds, values = row[::2], row[1::2]
                # Text is read as bytes; the cast keeps its storage class.
                marks = ",".join("CAST(? AS TEXT)" if kind == b"text" else "?" for kind in kinds)
                names = ",".join(f'"{c}"' for c in columns)
                target.execute(f'INSERT INTO "{table}"({names}) VALUES({marks})', values)
                if request.get("stop") == "copying":
                    target.execute("COMMIT")
                    die(request, "copying")
        for _, _, sql in source.execute(schema, ("index",)).fetchall():
            target.execute(sql.decode())
        target.execute("COMMIT")
        target.execute("PRAGMA journal_mode=wal")
    finally:
        target.close()


def migrate(request):
    to = request["to"]
    partial = to + ".partial"
    source = sqlite3.connect(request["from"], isolation_level=None, timeout=0)
    source.text_factory = bytes
    try:
        try:
            # Fails while any other connection has the file open, so there is one writer at a time.
            source.execute("PRAGMA locking_mode=EXCLUSIVE")
            source.execute("BEGIN EXCLUSIVE")
        except sqlite3.OperationalError as e:
            return {"ok": False, "error": "busy", "message": str(e)}
        # How many runs hold a lease in the store as it is moved: the runner checks the steps it marks "leased" by it.
        try:
            leased = source.execute("SELECT count(*) FROM runs WHERE state='leased'").fetchone()[0]
        except sqlite3.OperationalError:
            leased = None
        if leased and os.environ.get("STAND_IN_REFUSES_LEASED"):
            # The behaviour of a migrator that refuses while a lease is recorded: nothing is touched.
            return {"ok": False, "error": "busy", "message": f"{leased} runs are leased"}
        count = "SELECT count(*) FROM sqlite_master WHERE type='trigger' AND instr(name,?)=1"
        fenced = source.execute(count, (FENCE,)).fetchone()[0] > 0
        if os.path.exists(to):
            if not fenced:
                return {"ok": False, "error": "exists", "message": "the target is there and the source is not fenced"}
        else:
            if not fenced:
                copy(source, partial, request)
                tables = source.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()
                for (name,) in tables:
                    table = name.decode()
                    for verb in ("INSERT", "UPDATE", "DELETE"):
                        source.execute(f'CREATE TRIGGER "{FENCE}_{table}_{verb}" BEFORE {verb} ON "{table}" '
                                       "BEGIN SELECT RAISE(ABORT,'the store was migrated away'); END")
            source.execute("COMMIT")
            die(request, "before_handover")
            os.rename(partial, to)
            die(request, "after_handover")
        result = {"records": run.records(to)}
        if leased is not None:
            result["leased_runs"] = leased
        return {"ok": True, "result": result}
    finally:
        source.close()


if __name__ == "__main__":
    print(json.dumps(migrate(json.loads(sys.stdin.readline()))), flush=True)
