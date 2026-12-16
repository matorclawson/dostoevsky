# Server contract cases

    python3 contracts/v1/server/run.py --server go=PATH/TO/dostoevsky-server [--server other="PATH serve"] [--case NAME]

A server is a command that takes the flags of `dostoevsky-server` (`-listen`, `-unix`, `-data`, `-segmented`,
`-partitions`, `-tls-cert`, `-tls-key`, `-journal-cap`, `-read-tasks`), reads the token from `DOSTOEVSKY_TOKEN` and
prints `listening ADDRESS (tls=BOOL)` once it accepts connections. Every run uses a new temporary directory. The cases
need loopback and unix-domain sockets; `start-refusals-tls` also binds every address for a moment.

A case that uses TLS lists `"needs": ["tls"]`. A server that does not have it yet is declared with
`--lacks NAME=tls`: every such case it would take part in prints `NOT COVERED`, is counted apart and is never a pass.
Without the declaration the cases run and fail. `make contracts` declares the Rust server lacks `inherit`.

Several cases assert the command's defaults, which a server that takes its place has to keep: 4,096 waiting reads, 64
connections not yet authenticated, 5 s to authenticate, 40 s for one frame. The window sizes a server advertises are not
among them: any the specification allows is accepted, and `fill_waits` stays within it. It opens at most 1,000
connections, so the waiting-read case needs a window of at least 6 requests.

The protocol cannot show that a read has begun to wait. The waiting-read case therefore shows that 4,096 reads were
taken in, that one more waiting read was then refused, and that a publish answered each of the 4,096; it does not prove
that all of them were waiting at the instant of the refusal.

A server may be handed its listening socket: descriptor 3, `LISTEN_PID` equal to its own process id and
`LISTEN_FDS=1`. Cases that do this list `"needs": ["inherit"]`. The server then serves that socket instead of binding
one, names its address in the listening line, and on stopping closes only its own copy: a unix socket's path stays.
Any other `LISTEN_FDS`, or a descriptor that is not a listening TCP or unix stream socket, refuses the start before the
store is opened; plaintext needs a loopback address or a unix socket, whose directory is checked as for `-unix`; a
`-listen` or `-unix` that was given must name the socket's address. With another process's `LISTEN_PID` the socket is
ignored. That a server also removes the `LISTEN_` variables from its environment cannot be seen from outside.

A refusal at start must exit non-zero. In inherited-socket cases, `stderr_contains` additionally requires a diagnostic fragment identifying the validation branch; this prevents unrelated startup failures from passing. These fragments are part of those command cases. Other cases do not compare message text. So that it cannot
pass for another reason, every `start_fails` stands beside a `start` that differs only in what is refused, and each such
`start` is followed by `served`; keep it so.

A case with a `switch` step runs for every ordered pair of the servers given, on one store: that is the check that one
implementation can take over another's store and hand it back.

## Case files

`covers`, `formats` (`legacy`, `segmented`) and `steps`. Each step has `do`:

| do | what happens |
|---|---|
| `start` | start the server and wait for its listening line; `args`, `listen` (`as held`: the inherited socket's address), `unix` (socket path), `tls`, `token`, `inherit` (a held socket), `fds`, `pid` (`other`: the socket is meant for another process) |
| `start_fails` | a start that must end with a non-zero status; also `token`, `name`, `skip_on` (platform names, such as `darwin`, on which the step is skipped because the platform cannot tell), and `tls` as `certificate only` or `key only` |
| `hold` | the runner opens descriptor `held` of `kind` (`tcp`, `tcp every address`, `tcp not listening`, `udp`, `file`, or `unix` at `path`) and keeps it for the whole case |
| `queue` | connect to a held socket and send HELLO, whether or not a server runs |
| `welcomed` | the WELCOME of a queued connection arrives and accepts it |
| `absent` | nothing exists at `path` |
| `served` | on a connection of its own, with the token of the last `start` and its transport: handshake and ping |
| `stop` | the server must still be running; send `signal` (`TERM`, `INT`, `KILL`) and require the end, with status 0 unless killed |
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
| `release_waits` | after a publish to that topic: every one of those reads is answered with the record at offset 0, with `value` |
| `plaintext_refused` | a plaintext HELLO to a TLS server: the connection closes `within_ms` and no WELCOME comes |
| `make_dir`, `make_file`, `set_mode`, `remove`, `is` | prepare, change or check a `path` below the case's directory |

An unknown action or key is an error.
