"""A smaller reply for a model, built from a compartment's ranked reply. The engine and its storage are untouched.

    session = Session()                    # one per task
    reply = session.compact(vault.search_many(queries, limit=8))

A hit keeps `id`, `version`, `byte_start`, `byte_end`, `date`, `session` and `text`, and `has_more` when the
document goes on. A span this task was already given, the same (id, version, byte_start, byte_end), comes back as a
reference without its text. The unit is the span and never the document id alone: a new span of a known document is
sent in full.

After `patience` calls in a row that brought no byte the task had not seen, the reply carries a note saying so. It
is advice: nothing is refused, and the next call with something new clears the count.

A hit dropped from the reply would lose evidence, so none is.
"""
import json

KEPT = ("id", "version", "byte_start", "byte_end", "date", "session", "text")
NOTE = "The last {n} calls returned no text you had not already seen. Answer from what you have, or ask differently."


def _covered(spans, start, end):
    """Whether [start, end) lies inside the union of `spans`."""
    for a, b in sorted(spans):
        if a > start:
            break
        start = max(start, b)
    return start >= end


class Session:
    def __init__(self, patience=2):
        self.patience = patience
        self.stale = 0
        self._sent = set()  # exact spans given with their text
        self._spans = {}  # (id, version) -> spans given with their text

    def _hit(self, hit):
        """The compact form of one hit, and whether it brought bytes not seen before."""
        document = (hit["id"], hit["version"])
        start, end = hit["byte_start"], hit["byte_end"]
        exact = (*document, start, end)
        if exact in self._sent:
            return dict(id=hit["id"], version=hit["version"], byte_start=start, byte_end=end, seen=True), False
        out = {k: hit[k] for k in KEPT if k in hit and hit[k] != ""}
        if hit.get("has_more"):
            out["has_more"] = True
        if end <= start:  # an empty snippet gave the task nothing: it is not marked as seen
            return out, False
        spans = self._spans.setdefault(document, [])
        fresh = not _covered(spans, start, end)
        spans.append((start, end))
        self._sent.add(exact)
        return out, fresh

    def compact(self, reply):
        """A new reply; `reply` is not changed. Takes a page of hits, or the single hit of a range read."""
        single = "hits" not in reply
        done = [self._hit(h) for h in ([reply] if single else reply["hits"])]
        self.stale = 0 if any(fresh for _, fresh in done) else self.stale + 1
        out = {"hits": [h for h, _ in done]}
        # What the reply says about itself stays when set: a cursor to go on, that the depth limit left matches out
        # (there may be no cursor then), that the query had no searchable term, and the advice for an empty result.
        for key in ("next_cursor", "depth_truncated", "empty_analysis", "zero_hit", "note"):
            if reply.get(key):
                out[key] = reply[key]
        if self.stale >= self.patience:
            out["note"] = " ".join(filter(None, [out.get("note"), NOTE.format(n=self.stale)]))
        return out


def wire(reply):
    """The bytes a reply costs as compact JSON."""
    return len(json.dumps(reply, separators=(",", ":"), ensure_ascii=False).encode())
