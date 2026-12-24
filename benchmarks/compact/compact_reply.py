"""A smaller reply for a model, built from a compartment's ranked reply. The engine and its storage are untouched.

    session = Session()                    # one per task context and compartment; a new one after a context reset
    reply = session.compact(vault.search_many(queries, limit=8))

A hit whose bytes were all delivered before, under the same (id, version), comes back as a reference without its
text. Anything with a new byte is sent in full. The unit is the byte span, never the document id alone. No hit is
dropped, and the note after repeated searches is advice: nothing is refused.

A span counts as delivered when `compact` returns (a call that raises records nothing), so a caller that can fail to hand the reply to the model must
discard the session.
"""
from bisect import bisect_right
import json

KEPT = ("id", "version", "byte_start", "byte_end", "date", "session", "text")
STALE_NOTE = (
    "The last {n} searches returned mostly already-seen text ({fresh_b} new bytes this call). "
    "Proceed with the evidence gathered so far, or switch strategy (e.g. search_exact with 1-3 rare terms, or next_cursor)."
)
_INF = 1 << 62


def _is_covered(intervals: list, start: int, end: int) -> bool:
    """Logarithmic exact check: True iff `[start, end)` lies inside a single coalesced interval `[a_i, b_i)`."""
    if not intervals or end <= start:
        return False
    idx = bisect_right(intervals, (start, _INF)) - 1
    return idx >= 0 and intervals[idx][0] <= start and intervals[idx][1] >= end


def _add_interval(intervals: list, start: int, end: int) -> int:
    """Coalesce `[start, end)` into disjoint sorted `intervals` in place and return newly uncovered bytes added."""
    if end <= start:
        return 0
    merged = []
    new_s, new_e = start, end
    overlap_bytes = 0
    inserted = False
    for a, b in intervals:
        if b < new_s:
            merged.append((a, b))
        elif a > new_e:
            if not inserted:
                merged.append((new_s, new_e))
                inserted = True
            merged.append((a, b))
        else:
            # Overlaps or touches `[start, end)`: count overlap strictly against original `[start, end)`
            ov_lo = max(start, a)
            ov_hi = min(end, b)
            if ov_hi > ov_lo:
                overlap_bytes += (ov_hi - ov_lo)
            new_s = min(new_s, a)
            new_e = max(new_e, b)
    if not inserted:
        merged.append((new_s, new_e))
    intervals[:] = merged
    return max(0, (end - start) - overlap_bytes)


class Session:
    def __init__(self, patience: int = 2, low_yield_ratio: float = 0.25, min_fresh_bytes: int = 400):
        self.patience = patience
        self.low_yield_ratio = low_yield_ratio
        self.min_fresh_bytes = min_fresh_bytes
        self.stale = 0
        self._spans = {}  # (id, version) -> coalesced disjoint [(start, end), ...]

    @staticmethod
    def _check(hit: dict):
        """Raise ValueError unless the hit names its version and its offsets match its UTF-8 text."""
        doc_key = (hit["id"], hit["version"])
        if not all(isinstance(x,str) and x for x in doc_key):
            raise ValueError("missing immutable identity")
        if type(hit["byte_start"]) != int or type(hit["byte_end"]) != int:
            raise ValueError("invalid byte offsets")
        start, end = int(hit["byte_start"]), int(hit["byte_end"])
        if start < 0 or end < start or len(hit.get("text","").encode()) != end-start:
            raise ValueError("invalid UTF-8 byte span")

    def _hit(self, hit: dict):
        """Return `(compact_hit, is_fresh_hit, fresh_utf8_bytes)` for a checked hit."""
        doc_key = (hit["id"], hit["version"])
        start, end = hit["byte_start"], hit["byte_end"]
        spans = self._spans.setdefault(doc_key, [])

        # Any non-empty span already 100% covered by previously delivered spans of (id, version) becomes a compact stub
        if end > start and _is_covered(spans, start, end):
            return dict(id=hit["id"], version=hit["version"], byte_start=start, byte_end=end, seen=True, has_more=bool(hit.get("has_more"))), False, 0

        out = {k: hit[k] for k in KEPT if k in hit and hit[k] != ""}
        cov = hit.get("coverage_ratio", hit.get("coverage"))
        if cov is not None:
            out["cov"] = round(float(cov), 2)
        if hit.get("has_more"):
            out["has_more"] = True

        # An empty 0-byte snippet delivered nothing: never mark as seen
        if end <= start or not out.get("text"):
            return out, False, 0

        added_bytes = _add_interval(spans, start, end)
        return out, (added_bytes > 0), added_bytes

    def compact(self, reply: dict) -> dict:
        """Build a compact model reply without mutating `reply`. Handles ranked hit pages, zero_hit replies, and range reads.

        If this raises, the session is as it was: the model got nothing, so nothing counts as delivered."""
        before = {k: list(v) for k, v in self._spans.items()}, self.stale
        try:
            return self._compact(reply)
        except BaseException:
            self._spans, self.stale = before
            raise

    def _compact(self, reply: dict) -> dict:
        if not isinstance(reply, dict) or "error" in reply:
            return dict(reply) if isinstance(reply, dict) else reply

        single = "hits" not in reply
        raw_hits = [reply] if single else reply["hits"]
        for h in raw_hits:
            self._check(h)
        done = [self._hit(h) for h in raw_hits]

        fresh_hits = sum(1 for _, is_fresh, _ in done if is_fresh)
        fresh_bytes = sum(nb for _, _, nb in done)
        n_hits = len(done)

        is_low_yield = (
            fresh_hits == 0
            or (n_hits >= 4 and (fresh_hits / n_hits) <= self.low_yield_ratio and fresh_bytes < self.min_fresh_bytes)
        )
        self.stale = (self.stale + 1) if is_low_yield and not single and n_hits and fresh_hits < n_hits else 0
        self.fresh_bytes = fresh_bytes
        self.fresh_hits = fresh_hits

        out = {"hits": [h for h, _, _ in done]}
        for key in ("strategy_hint","empty_analysis","depth_truncated","has_more"):
            if reply.get(key):out[key]=reply[key]
        if reply.get("mode"):
            out["mode"] = reply["mode"]
        if reply.get("zero_hit"):
            out["zero_hit"] = True
        if reply.get("next_cursor"):
            out["next_cursor"] = reply["next_cursor"]

        notes = []
        if reply.get("note"):
            notes.append(str(reply["note"]))
        if self.stale >= self.patience:
            notes.append(STALE_NOTE.format(n=self.stale, fresh_b=fresh_bytes))
        if notes:
            out["note"] = " ".join(notes)
        return out


def wire(reply: dict) -> int:
    """UTF-8 byte cost of `reply` serialized as compact JSON."""
    return len(json.dumps(reply, separators=(",", ":"), ensure_ascii=False).encode("utf-8"))
