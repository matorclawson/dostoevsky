#!/usr/bin/env python3
"""Experimental pure recovery decision; not a controller or admission check.

Inputs must be independently observed by a future controller. Recovery never
promotes a job to passed, even if the workload appears to have succeeded.
"""

REQUIRED_OBSERVATIONS = (
    'exclusive_owner', 'host_identity_matches', 'job_identity_matches',
    'unit_identity_matches', 'cleanup_requested', 'cleanup_succeeded',
    'service_terminated', 'scope_terminated', 'cgroup_empty',
)


def decide_recovery(observations):
    """Return unknown unless every required observation is literally True."""
    if not isinstance(observations, dict):
        return 'unknown'
    if set(observations) != set(REQUIRED_OBSERVATIONS):
        return 'unknown'
    if any(observations[name] is not True for name in REQUIRED_OBSERVATIONS):
        return 'unknown'
    return 'failed'
