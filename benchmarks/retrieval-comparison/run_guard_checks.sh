#!/bin/bash
# Gate-only diagnostic suite. A pass does not authorize workloads or recovery.
set -euo pipefail
: "${ZEO_STAGE:?gate stage required}" "${ZEO_RESULT:?gate result required}" "${TMPDIR:?gate temporary directory required}"
cd "$ZEO_STAGE/input/benchmarks/retrieval-comparison"
export ZEO_TEST_TMP="$TMPDIR" PYTHONDONTWRITEBYTECODE=1
sha256sum -- *.py run_guard_checks.sh > "$ZEO_RESULT/input-sha256.txt"
python3 -m unittest -v test_copy_baseline test_verify_baseline_inventory test_verify_gate_archive \
    test_guard_observer_probe test_bound_guard_cleanup test_stop_timeout_cleanup test_guard_recovery_record test_guard_recovery_decision \
    test_synthetic_fixture_receipt test_check_synthetic_receipt test_qwen_gate_directories test_persistent_storage_receipt > "$ZEO_RESULT/tests.log" 2>&1
python3 guard_stop_timeout_probe.py > "$ZEO_RESULT/timeout.log" 2>&1
python3 guard_observer_live_probe.py > "$ZEO_RESULT/observer.log" 2>&1
