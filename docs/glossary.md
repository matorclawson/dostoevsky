# Glossary

One name for each thing. The documentation uses these words. Some identifiers and error texts in the code still use older names.

| Word | Meaning |
|---|---|
| producer | Whatever publishes records. |
| record | One published message, with its key and bytes. |
| topic | The named stream a record is published to. |
| partition | The part of a topic a record's key selects. Offsets are ordered within it. |
| offset | A record's place in its partition. |
| producer ID | The ID a producer gives a record so that a retry returns the original offset. Scoped to a partition; it expires when retention removes the record. |
| acknowledgment | The answer to a publish or commit, sent after the disk sync that covers the write. |
| consumer group | A named reader with its own checkpoint for each partition. |
| checkpoint | A group's cursor (the next offset to read) and its optional processor state. `POSITION` reads it. |
| commit | The step that compares the expected cursor, advances it by one and stores the state. |
| retention floor | The offset below which records are removed. |
| journal | The append-only file that holds a node's records and checkpoints. |
| token | The bearer token. It grants access to every topic and operation. |
| server | `dostoevsky-server`, which serves the [native wire protocol](wire-v1.md). |
| gateway | `dostoevsky-gateway`, which serves the HTTP API of the [client guide](clients.md). |
