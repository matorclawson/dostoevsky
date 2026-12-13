# Synthetic cell measurement boundary

Status: requirement for a future harness, not permission to run a cell. The
independent guard, launch binding and fail-closed controls remain unapproved.

At driver commit `4a0e6e18`, `cell` retains the multi-query diagnostics while
`receipt_bytes` constructs a complete byte vector and the driver hashes it before
printing the receipt. The peak can therefore occur after retrieval, including
during serialization, hashing, store close or output. This is source analysis,
not a measured peak and not a bound on allocation.

A whole-cell measurement must start before launching the cell process and end
only after it and its descendants have terminated and their exit and receipt
have been checked. Include the entire driver lifetime, including store open,
retrieval, receipt serialization and hashing, close and output. Capture a fresh,
independently observed cgroup peak for each cell, with the cgroup identity and
resource limits tied to the trusted invocation; retain the raw reading, units,
collection method and interval and disclose any harness overhead included in the
scope. A periodic sample alone is not proof of the peak. Missing, stale,
ambiguous or unreadable peak evidence makes the cell invalid, never zero.
Do not call this a retrieval-only or index-only peak.

Before any setup or cell, independently establish and test launch identity,
resource limits, disk-floor enforcement, failure handling, process-tree cleanup,
receipt validation and sealed evidence binding. A syntactically valid receipt
or successful process exit alone does not authorize or validate a measurement.
