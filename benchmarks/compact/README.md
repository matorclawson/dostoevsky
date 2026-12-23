# Compact replies

`compact_reply.py` shrinks a compartment's ranked reply before a model reads it: it keeps the fields needed to cite and read on, sends a span already delivered as a reference, and notes when calls stop bringing new text. Standard library only; the engine and its storage are unchanged.

```sh
python3 -m unittest discover -s benchmarks/compact
```

On a synthetic corpus of 200 documents (build of main, macOS, 2026-12-23), dropping the unused fields took about a fifth off a `search_many` reply of 8 hits. That is not the canary's traces, nothing has been replayed through this module yet, and no run has shown whether a model behaves the same without the dropped fields.
