# Gateway contract cases

    python3 contracts/v1/gateway/run.py --gateway rust="PATH/TO/dostoevsky gateway" [--gateway other=COMMAND] [--case NAME]

A gateway is a command that takes the flags of `dostoevsky gateway`, reads the token from `DOSTOEVSKY_TOKEN` and prints
`listening ADDRESS (tls=BOOL)`. The cases cover starting and stopping, and what a gateway does with a listening socket
handed to it, under the rules of the [server area](../server/README.md), with one difference: the gateway serves TCP only, so a unix socket
refuses the start. Refusal cases use `stderr_contains` to require evidence of the named validation branch. These diagnostic fragments are part of those command cases. Its HTTP API has its own tests. A gateway without the feature is declared with `--lacks NAME=inherit`:
its cases print `NOT COVERED` and are never passes.

Steps: `hold`, `start`, `start_fails`, `switch`, `absent` and `make_dir` as in the server area; `stop` sends `signal`
and requires status 0; `served` requires a read to be answered; `queue` connects to a held socket and sends a `read` or
a `publish` whether or not a gateway runs; `answered` requires that connection's answer to have `status` and, if given,
`body`.
