bump: patch
The Rust and Python native clients have `read_batch`: up to 1000 consecutive records, read by pipelining. The wire protocol is unchanged.
The server sends replies on native TCP connections without delay (TCP_NODELAY), so pipelined requests no longer stall on Linux. Batched publishing over native TCP is faster there too.
