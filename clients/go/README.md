# Go client

The root package and `sketch` package are pure Go. The `engine` package wraps the in-process Rust engine through cgo and requires `CGO_ENABLED=1`, the `dost_native` build tag, a C compiler and a compatible `dostoevsky-capi` static library. The engine package is not available in pure Go builds.

Run the pure Go tests from the repository root without cgo or a native library:

```sh
(cd clients/go && CGO_ENABLED=0 go test ./...)
```

For development from this repository, build the library with `cargo build --locked -p dostoevsky-capi` in `rust/`, then point the linker at its output. For example, on macOS:

```sh
export CGO_ENABLED=1
export CGO_LDFLAGS="-L$(pwd)/.dev/rust-target/debug -ldostoevsky_capi -framework Security -framework CoreFoundation -liconv"
(cd clients/go && go test -tags dost_native ./...)
```

The path is relative to the repository root when setting the variable. Linux needs the platform's native link dependencies; distributable, pinned libraries and hashes are being prepared separately. An application using the engine must build with the same tag and link a compatible library. Single-node configurations must include the local node in `Nodes`.
