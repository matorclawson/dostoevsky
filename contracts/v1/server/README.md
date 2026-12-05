# Server contract cases

    python3 contracts/v1/server/run.py --server go=PATH/TO/dostoevsky-server [--server other="PATH serve"] [--case NAME]

A server is a command that takes the flags of `dostoevsky-server` (`-listen`, `-unix`, `-data`, `-segmented`,
`-partitions`, `-tls-cert`, `-tls-key`, `-journal-cap`, `-read-tasks`), reads the token from `DOSTOEVSKY_TOKEN` and
prints `listening ADDRESS (tls=BOOL)` once it accepts connections. Every run uses a new temporary directory. The cases
need loopback and unix-domain sockets; `start-refusals` also binds every address for a moment.

A case with a `switch` step runs for every ordered pair of the servers given, on one store: that is the check that one
implementation can take over another's store and hand it back.

## Case files

`covers`, `formats` (`legacy`, `segmented`) and `steps`. Each step has `do`:

| do | what happens |
|---|---|
| `start` | start the server and wait for its listening line; `args`, `listen`, `unix` (socket path), `tls` |
| `start_fails` | a start that must end with a non-zero status; also `token`, `name` |
| `stop` | send `signal` (`TERM`, `INT`, `KILL`) and require the end, with status 0 unless killed |
| `switch` | the next `start` uses the other server of the pair |
| `dial` / `connect` | open connection `conn`, with or without the usual handshake |
| `connect_many` | `count` connections named `prefix`0, `prefix`1, ... without a handshake |
| `hello` | send HELLO with `version` and `token`, require `welcome`; a refusal carries nothing else |
| `send` | write `frames` in one piece; a frame is its fields, or `hex` |
| `expect` | require `replies`, in order unless `any_order`; replies matching `ignore` are passed over |
| `call` | send `frame`, require `reply` under its id |
| `until` | repeat `call` while the answer is `refused`, for at most `within_ms` |
| `closed` | the server closes without sending more, not before `after_ms`, within `within_ms` |
| `quiet` | nothing arrives for `ms` |
| `close`, `sleep_ms` | close `conn`; wait `ms` |
| `fill_waits` | `count` reads waiting on the empty `topic`, `per_connection` on each connection |
| `make_dir`, `make_file`, `is` | prepare or check a `path` below the case's directory |

An unknown action or key is an error.
