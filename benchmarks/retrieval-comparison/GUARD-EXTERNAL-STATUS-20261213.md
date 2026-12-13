# Proposed external guard status

The bound guard is experimental and is not approved for measured workloads. A
guard cannot attest its own SIGKILL or host loss. An independent gate-side
controller must default the job to failed or unknown before starting the
supervisor and promote it to passed only after all evidence is present and
consistent: the expected supervisor exited successfully, the guard receipt says
`passed` and `completed`, the workload exit is zero, the expected scope has
stopped, and the sealed result is complete and bound to the intended job,
inputs and host. Missing, malformed, stale, conflicting or unwritable evidence,
timeout, connection loss, failed cleanup and supervisor death must never become
success. A missing final status is itself non-success to consumers.

The controller must use a unique job identity and exclusive result paths, observe
the service and scope independently, request and verify cleanup, and persist its
decision outside the guard process. Recovery after controller or host loss needs
an independent reconciliation mechanism; failure to establish scope termination
must remain unknown and block reuse. Archive hashes alone establish copy integrity,
not job, host or input authenticity. These are design requirements, not an
implemented or validated safety mechanism. Test startup and receipt errors,
controller death, actual stop failure, descendants and host/session loss before
considering this design for workload admission.
