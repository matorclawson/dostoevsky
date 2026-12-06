#!/usr/bin/env python3
"""A stand-in migrator between two SQLite files of the Go engine.

It lets the migration cases and the runner be checked against the reference before any migration into the Dostoevsky
log exists. It is not that migration. Standard library only.
"""
import json
import os
import pathlib
import sqlite3
import subprocess
import sys

# No compiled files beside the sources: the source release copies this directory.
sys.dont_write_bytecode = True
sys.path.insert(0, str(pathlib.Path(__file__).resolve().parent))
import run  # noqa: E402

FENCE = "migrated_away"


def report(db):
    """The records that arrived, as another program reads them if WORKFLOW_RECORDS names one: a second reading of the
    record definition, which the runner then holds against its own."""
    reader = os.environ.get("WORKFLOW_RECORDS")
    if not reader:
        return run.records(db)
    return json.loads(subprocess.run([reader, db], check=True, stdout=subprocess.PIPE).stdout)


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
        return {"ok": True, "result": {"records": report(to)}}
    finally:
        source.close()


if __name__ == "__main__":
    print(json.dumps(migrate(json.loads(sys.stdin.readline()))), flush=True)
