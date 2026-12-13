# Client release artifact handoff (proposal)

Status: unapproved design, not a publishing authorization. Registry identity,
release-owner authentication method, final source and artifacts are unresolved.
Do not configure a publisher or upload from this document.

## Trust boundary

A wheel and an adjacent checksum do not authenticate one another. The release
owner must approve a handoff through an independently authenticated channel;
the actual channel and verification mechanism are not yet specified. Until the
owner and security reviewers agree on those details, a workflow must fail closed.
A workflow dispatch input, a mutable artifact name, a tag name alone, or a hash
provided beside the download is not sufficient authority for publication.

## Proposed handoff contents

- Exact registry URL and protected environment, to prevent cross-registry replay.
- Repository identity, immutable release commit and tree, tag and version, source
  archive and Cargo.lock SHA-256; the tag must resolve to the approved commit.
- For each wheel: exact filename, SHA-256, platform and Python tags, builder and
  toolchain identity, and a reference to the matching exact-source build and
  offline-install receipts. The approved target set must be explicit and complete.
- For the npm tarball: exact filename, SHA-256 and npm integrity, package name,
  version, included platforms, and references to matching build and offline
  install receipts for every target.
- References to the release owner's acceptance of platform floors, provenance,
  publisher identity and protected environment. No credentials belong in it.

## Proposed promotion sequence

1. Authenticate the handoff against a release-owner-approved trust root and
   verify that its source, target set, receipts and approvals are complete. Fail
   for absent, ambiguous, stale or conflicting evidence. The verifier and trust
   root must be independently reviewed and pinned; do not infer trust from a
   successful checksum comparison.
2. Fetch artifacts by immutable identity into a new isolated directory; verify
   exact names, hashes and metadata against that authenticated handoff. Reject
   extra files, symlinks, missing artifacts and unexpected source distributions.
   The current `scripts/verify_publish_wheels.py` checks only a subset of these
   conditions and does not authenticate its manifest or verify receipts.
3. In a separately protected job, run the independently reviewed verifier pinned
   to its immutable commit, recheck the exact artifacts immediately before the
   registry action, and pass precisely those verified bytes (not a mutable glob). Limit OIDC permission to that job and use an approved,
   pinned publisher action and exact workflow/environment identity. Do not
   substitute a token if trusted publishing is unavailable.
4. Retain the authenticated handoff, verification output, job identity and
   registry result as the release receipt. A dry run must stop before promotion
   and cannot prove account ownership or publishing authority.

## Decisions required before implementation can publish

The release owner and security reviewers must choose the authenticated handoff
mechanism, trust root, protected environment, accepted receipt format, artifact
retention and revocation procedure, and clarify how the verifier receives the
approved target set. The operator establishes registry accounts and merges any
workflow-file PR. These decisions remain under the current hold; this proposal
does not request accounts, name reservations or publication.
