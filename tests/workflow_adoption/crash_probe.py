#!/usr/bin/env python3
"""Crash probe for an implementation-specific worker; see CRASH-PROBE.md."""
import argparse
import json
from pathlib import Path
import selectors
import signal
import subprocess
import sys
import time


def run_json(command):
    result = subprocess.run(command, check=True, text=True, capture_output=True, timeout=30)
    return json.loads(result.stdout)


def await_barrier(child, expected, seconds):
    selector = selectors.DefaultSelector()
    try:
        selector.register(child.stdout, selectors.EVENT_READ)
        deadline = time.monotonic() + seconds
        while True:
            remaining = deadline - time.monotonic()
            if remaining <= 0 or not selector.select(remaining):
                raise TimeoutError("worker did not reach requested barrier")
            line = child.stdout.readline()
            if not line:
                raise RuntimeError("worker exited before barrier")
            event = json.loads(line)
            if event == {"barrier": expected}:
                return
            raise ValueError("unexpected worker output before barrier")
    finally:
        selector.close()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--worker", required=True)
    parser.add_argument("--store", required=True)
    parser.add_argument("--provider", required=True)
    parser.add_argument("--operation", required=True)
    parser.add_argument("--payload-file", required=True)
    parser.add_argument("--barrier", required=True, choices=["before-intent", "after-intent", "after-dispatch", "after-completion"])
    parser.add_argument("--expected-calls", type=int, required=True, choices=[0, 1])
    parser.add_argument("--expected-state", required=True, choices=["absent", "pending", "complete"])
    parser.add_argument("--reconcile", action="store_true")
    parser.add_argument("--fresh-after-absent", action="store_true")
    parser.add_argument("--reject-inconclusive", action="store_true")
    parser.add_argument("--retry-completion", action="store_true")
    args = parser.parse_args()
    store, provider = Path(args.store), Path(args.provider)
    if not store.is_dir() or not provider.is_dir() or store.resolve() == provider.resolve():
        raise ValueError("store and provider must be distinct existing directories")
    common = ["--store", str(store), "--provider", str(provider), "--operation", args.operation, "--payload-file", args.payload_file]
    worker = [args.worker]
    child = subprocess.Popen(worker + ["run"] + common + ["--pause-at", args.barrier], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, bufsize=1)
    try:
        await_barrier(child, args.barrier, 30)
        if child.poll() is not None:
            raise RuntimeError("worker exited after barrier before crash injection")
        child.kill()
        child.communicate(timeout=10)
        if child.returncode != -signal.SIGKILL:
            raise RuntimeError(f"worker did not die from injected SIGKILL: {child.returncode}")
    finally:
        if child.poll() is None:
            child.kill()
            child.communicate(timeout=10)
    before = run_json(worker + ["inspect"] + common)
    provider_tool = Path(__file__).with_name("fake_provider.py")
    lookup = [sys.executable, str(provider_tool), "--ledger-dir", str(provider), "lookup", "--operation", args.operation]
    def call_count():
        observed = run_json(lookup)
        if observed["total_count"] != observed["count"]:
            raise AssertionError("unexpected operation in isolated provider ledger")
        return observed["count"]
    before_calls = call_count()
    if before != {"state": args.expected_state} or before_calls != args.expected_calls:
        raise AssertionError(f"unexpected reopened state or count: {before}, {before_calls}")
    # Resume is required to terminate while leaving ambiguous intents held.
    run_json(worker + ["resume"] + common)
    after = run_json(worker + ["inspect"] + common)
    after_calls = call_count()
    if after != before or after_calls != before_calls:
        raise AssertionError(f"resume changed state or dispatched again: {after}, {after_calls}")
    if args.reconcile:
        if before != {"state": "pending"} or before_calls != 1:
            raise ValueError("reconciliation case requires one pending provider call")
        run_json(worker + ["reconcile"] + common)
        if run_json(worker + ["inspect"] + common) != {"state": "complete"} or call_count() != 1:
            raise AssertionError("reconciliation failed or dispatched again")
        if run_json(worker + ["verify-completion"] + common) != {"evidence_verified": True}:
            raise AssertionError("reopened completion does not match provider evidence")
    if args.reject_inconclusive:
        if args.barrier != "after-intent" or before != {"state": "pending"} or before_calls != 0:
            raise ValueError("inconclusive case requires a pending intent and no provider call")
        result = subprocess.run(worker + ["reconcile"] + common, text=True, capture_output=True, timeout=30)
        if result.returncode == 0 or "provider evidence unavailable or inconclusive" not in result.stderr:
            raise AssertionError("reconciliation did not report inconclusive provider evidence")
        if run_json(worker + ["inspect"] + common) != before or call_count() != 0:
            raise AssertionError("inconclusive reconciliation changed the effect or dispatched")
    if args.retry_completion:
        if args.barrier != "after-completion" or before != {"state": "complete"} or before_calls != 1:
            raise ValueError("completion retry requires a completed effect and one provider call")
        if run_json(worker + ["retry-completion"] + common) != {"retry_checked": True}:
            raise AssertionError("completion retry was not checked")
        if run_json(worker + ["inspect"] + common) != before or call_count() != 1:
            raise AssertionError("completion retry changed state or dispatched")
    if args.fresh_after_absent:
        if args.barrier != "before-intent" or before != {"state": "absent"} or before_calls != 0:
            raise ValueError("fresh case requires the absent pre-intent state")
        if run_json(worker + ["fresh"] + common) != {"fresh_completed": True}:
            raise AssertionError("fresh attempt did not complete")
        if run_json(worker + ["inspect"] + common) != {"state": "complete"} or call_count() != 1:
            raise AssertionError("fresh attempt did not produce exactly one provider call")
    final = run_json(worker + ["inspect"] + common)
    final_calls = call_count()
    print(json.dumps({"barrier": args.barrier, "termination": "SIGKILL",
                      "after_crash": {"state": before["state"], "provider_calls": before_calls},
                      "after_resume": {"state": after["state"], "provider_calls": after_calls},
                      "final": {"state": final["state"], "provider_calls": final_calls},
                      "reconciled": args.reconcile, "fresh_after_absent": args.fresh_after_absent,
                      "inconclusive_rejected": args.reject_inconclusive, "completion_retry_checked": args.retry_completion}, sort_keys=True))


if __name__ == "__main__":
    main()
