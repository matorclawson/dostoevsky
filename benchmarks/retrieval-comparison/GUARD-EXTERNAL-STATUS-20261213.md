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

## Proposed reconciliation state machine

Persist a unique job record in an exclusively created directory before launching
anything, with the intended host, input digest, service and scope identity, and
an initial `unknown` decision. A live controller may record `failed` for a known
failure, but neither a controller exit code nor an absent status is a pass.
After any interruption, a separate recovery process takes exclusive ownership of
that record and confirms that the observed host and unit identities are the ones
recorded. It requests cleanup for the recorded units and independently checks
their terminal state and cgroup emptiness. A timeout, missing identity, failed
query, ambiguous unit reuse, failed cleanup or incomplete check leaves the job
`unknown` and prevents reuse. Once termination is established, recovery can
mark an interrupted job `failed`; it must not infer success from cleanup.

Only the uninterrupted controller may consider `passed`, after independently
checking the expected supervisor exit, successful guard receipt and workload
exit, stopped scope, and complete sealed evidence bound to the recorded host,
job and inputs. The record and decision must survive a crash atomically, and
consumers must treat missing, malformed, stale or inconsistent records as
non-success. A crash during any transition must never expose a partial pass.
This is a proposed contract: trusted identity binding, durable storage,
exclusive recovery, implementation and failure-injection tests remain open.

## Identity boundary to implement

The record's host string and deterministic unit names are caller-supplied
labels, not authentication. A sealed archive hash authenticates neither its
origin nor its inputs. The controller needs a trusted host-side launch and
observation boundary: bind the expected input digest and unique job ID before
launch; record the host identity and boot ID observed on that host; and capture
the actual systemd invocation ID for each launched unit from the manager, not
from the workload. The recovery process must compare those independently read
identities under its lock before issuing any stop. A missing unit, changed boot
ID, missing or changed invocation ID, or ambiguous unit reuse is unknown; it
must not stop a newly reused unit or authorize reuse of the old job.

The launcher and recovery observer must be protected from the workload's
credentials and writes. A shared OS account or a caller-provided JSON object
does not provide that boundary. Define and test the actual host trust and
access-control mechanism before calling the binding authenticated. Manager
state and cgroup observations must be tied to the same invocation; a successful
stop request alone does not prove an empty cgroup. Host reboot and missing
manager history need an explicit conservative reconciliation path. The current
record writer implements none of these checks and must not authorize reuse.
