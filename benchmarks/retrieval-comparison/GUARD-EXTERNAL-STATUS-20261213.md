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

### Recovery lock replacement observation

A local diagnostic on 14 December 2026 acquired `recovery.lock`, unlinked and
recreated that file, and acquired a second lock on the replacement while the
first remained held. Advisory locks attach to the opened file, so the two
holders no longer serialize. The directory-descriptor change in revision gz
prevents a reopened job path from redirecting a record write, but it does not
protect the lock entry from replacement or detect a renamed job directory.
The future controller must establish and test a protected recovery namespace
and lock lifecycle outside workload control; checking an inode once is not an
atomic guarantee against a later replacement. This local experiment is not a
Linux gate result and does not authorize cleanup or reuse.

On 14 December 2026 a read-only tests-04 SSH check reported account UID 999
and group 984; `/srv/zeo-gates`, its `jobs` and `tmp` directories, and
`bin/zeo-gate-run` were all owned by UID 999, group 984, mode 0755. These
are point-in-time path metadata, not an ACL audit or evidence of the actual
credentials of a launched workload. They do not provide ownership separation
from a workload running as that same UID: owner-controlled directory entries
and runner files cannot be treated as a protected controller namespace on that
assumption. Establish and test a real credential and access boundary before
using that namespace for trusted lock, record or launch authority.

Read-only inspection of tests-04's installed runner on 14 December found its
launch line executes the submitted command using `setsid`, closes lock fd 9
for the child and exports stage paths; the line contains no credential-change
operation. The inspected runner file SHA-256 was
`e00d09e0d9892881e09afe8de632e4cca20ef32ec99c33f26364d9e8d22ebaaa`.
This supports the concern about same-UID execution, but source inspection and a
path hash do not establish the running runner's or child's credentials, prevent
replacement, or prove an access-control boundary. Independently observe the
actual launch identity and test separation before treating it as trusted.

### Recheck-to-stop race

An observer can read invocation A, then another actor can stop A and start B
under the same unit name before the observer sends `stop` by name. The latter
operation can affect B even if the preceding identity comparison succeeded.
The job-local recovery lock excludes only cooperating recovery processes; it
does not constrain the systemd manager or another process with the same user
credentials. Checking again after stopping cannot undo a stop of B.

An acceptable controller needs either a verified manager operation that binds
the stop to the expected invocation, or a tested exclusive authority that
prevents all other actors from replacing that name from launch through cleanup.
An unpredictable, never-reused name can reduce accidental collisions, but
does not itself establish that authority against a same-credential actor. A
post-stop observation must separately establish the relevant termination and
cgroup state; timeout, missing identity or ambiguous removal remains unknown.
Neither alternative has been implemented or validated here. Until one is,
`recheck_unit` is diagnostic only and must not be connected to a stop path.

### Tests-04 manager API observation

Read-only user-bus introspection on tests-04 on 14 December 2026 reported
systemd `259 (259.9-0ubuntu0.1)`. The manager exposed `StopUnit` with input
signature `ss` (unit name and mode), and `KillUnit` with `ssi`; neither has an
invocation-ID argument. This is consistent with the recheck-to-stop race above:
a separate identity read cannot make a later name-based stop atomic. This
observation covers that user-manager interface on this host at that time, not
all possible interfaces or an access-control proof. It does not authorize a
stop or establish exclusive authority. A viable controller still needs a
verified invocation-bound operation or independently tested exclusive authority.

A subsequent read-only `GetUnit` for the already loaded `basic.target` on
that user manager returned `/org/freedesktop/systemd1/unit/basic_2etarget`;
introspection of its `org.freedesktop.systemd1.Unit` interface reported `Stop`
with input signature `s` (mode) and `Kill` with `si`. No method was invoked.
The object method supplies no explicit invocation ID either. Whether an
object reference has any invocation-specific guarantee across unit reuse has
not been established by this observation; its name-derived path is not proof of
such a guarantee. Do not connect it to cleanup without verifying that property
or an alternative exclusive-authority mechanism.

### Tests-04 user-bus credential observation

Read-only checks on 14 December 2026 found the authenticated tests-04 SSH
account has UID 999; its `XDG_RUNTIME_DIR` was `/run/user/999`, owned by UID
999 with mode 0700, and its bus socket was owned by UID 999 with mode 0666.
These observations do not test D-Bus authorization or prove that a particular
workload can perform a manager operation. They do mean that a workload running
with the same UID must not be assumed isolated from that account's user-bus
path by Unix directory permissions. Trusted controller credentials and an
actual workload/controller separation mechanism remain to be designed and tested.
