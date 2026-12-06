# The store stamp

A file named `STAMP` in a store directory records the store's format and the last writer that knew the stamp. It is
ASCII, four lines, each ended by one line feed, with single spaces:

    DOSTSTAMP 1
    format 1
    writer go 0.4.0
    crc32c 1a2b3c4d

- `format`: a decimal number from 1 to 4294967295 without sign or leading zero.
- `writer`: `go` or `rust`, and that release's version, 1 to 32 bytes of `[0-9A-Za-z.+-]`.
- `crc32c`: eight lower-case hexadecimal digits, the CRC-32C (Castagnoli) of every byte before this line.

A file that differs from this in any byte is a refusal. [`vectors.json`](vectors.json) holds bytes that must be read as
given (and written back the same) and bytes that must be refused; each implementation's tests read it.

When the file is written and what a server does with it are not in this area yet.
