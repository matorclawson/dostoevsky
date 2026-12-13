# Category C blind screening packet — draft, 13 December 2026

Status: **frozen screening instructions**, 13 December 2026, per Architect mail `5412cff0-6540-4d3d-bc2a-b1f4027094aa`. This freeze covers this instruction document only; no dataset is released or frozen. Do not screen FiQA until its source rights and distribution terms are resolved and a separately frozen source manifest and final selection protocol are supplied. This packet contains no system rankings or results. The final source, sample size, decision bounds and evaluation protocol remain open. Any later instruction change requires a new version and notice to both assessors.

## Assignment

`org-reviewer-cc` and `org-reviewer-cx` independently screen the same complete, frozen list of candidate query/positive-qrel pairs, without consulting each other, implementation staff, system outputs or rankings. The Architect adjudicates disagreements after both independent submissions and before any holdout system run. Record assessor identity, date, packet and source hashes, and any access or protocol deviations. Do not disclose candidate holdout queries or judgments to the implementation owner.

## Instructions

For each query and each passage marked positive in the source qrels, read the query and passage in their source context. Record the query ID and passage ID, then separately label:

1. **Relevance:** `relevant` if the passage supplies information that would help answer the query; `not-relevant` if it does not; `uncertain` if context or expertise is insufficient. Do not treat absent qrels as negative judgments.
2. **Semantic relation:** `paraphrase/synonym` if a relevant passage expresses a material part of the information need in different words or an equivalent phrase; `literal` if correspondence is predominantly the same wording; `uncertain` if the distinction is unclear. Shared words alone do not decide the label. A broad topic association or a contradiction is not an equivalent expression.
3. **Reason:** a brief explanation grounded in the query and passage, without engine-specific speculation. Flag ambiguity, duplicates, missing context and sensitive or unusable content.

## Submission format

Return UTF-8 JSON Lines: one JSON object per supplied pair, with no header, duplicate pairs or extra rows. Each object has exactly these fields:

- `query_id` and `passage_id`: nonempty strings copied exactly from the supplied manifest, including leading zeroes.
- `relevance`: one of `relevant`, `not-relevant`, `uncertain`.
- `semantic_relation`: one of `paraphrase/synonym`, `literal`, `uncertain`, `n/a`. Use `n/a` when relevance is `not-relevant` or `uncertain`; use one of the other three only when relevance is `relevant`.
- `flags`: an array containing zero or more distinct values from `duplicate`, `ambiguous`, `missing-context`, `unusable`. Use `[]` when none applies. A flag does not automatically exclude a row; explain it in `reason` and leave adjudication to the Architect. Mark sensitive content `unusable` without reproducing it in the reason.
- `reason`: a nonempty string explaining the labels and any flags without reproducing sensitive content or citing system results.

Return a separate cover note with assessor identity, submission date, packet and source manifest SHA-256 hashes, and deviations. Keep both the JSONL and note unchanged for adjudication. Example using invented IDs and no source text:

```json
{"query_id":"q01","passage_id":"d02","relevance":"uncertain","semantic_relation":"n/a","flags":["missing-context"],"reason":"The passage lacks the context needed to judge the answer."}
```

Submit one row per supplied pair, including uncertain and excluded cases; do not replace, sample or add pairs. A query is provisionally eligible if at least one independently confirmed relevant pair is judged paraphrase/synonym after adjudication. Conflicting, uncertain and excluded pairs must be retained with reasons; the final adjudication and query-level inclusion list are frozen and hashed before evaluation. Existing source qrels are retained separately; this screening is not an exhaustive assessment of all corpus documents and does not turn unjudged documents into negatives. Confirm the final selection and adjudication rules before screening begins.

## Handoff and blind boundary

Each assessor returns their own completed table directly to the Architect, without seeing the other's labels. The Architect records both original submissions, decisions and reasons for disagreements, and returns a frozen adjudicated manifest to the benchmark owner. Benchmark owner records provenance, hashes, rights and deviations before running anything. The screening packet and selected data must be distributed only when their rights permit it; no query text or passages are included here.
