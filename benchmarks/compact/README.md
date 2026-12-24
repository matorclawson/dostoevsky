# Compact replies

`compact_reply.py` shrinks a compartment's ranked reply before a model reads it: it keeps the fields needed to cite and read on, sends bytes already delivered as a reference, and notes when searches mostly repeat. Standard library only; the engine and its storage are unchanged. `oracle.py` checks offline that each reference can be rebuilt from earlier text.

```sh
python3 -m unittest discover -s benchmarks/compact
```

The rules are the External Council's v2.1 candidate (2026-12-24), with one change: a reply with an invalid hit is refused before any of it is recorded as delivered. Byte counts measured for the earlier form of this file do not apply to it, and no replay or model run of this form is recorded here.
