.DEFAULT_GOAL := help
GO ?= go
GOFMT ?= gofmt
WORDS ?=
APP_DIR ?=
APP_PACKAGE ?= .
APP_NAME ?=
DESTDIR ?=
ARCH ?= $(shell uname -m | sed -e 's/^x86_64$$/amd64/' -e 's/^aarch64$$/arm64/')
export GO WORDS APP_DIR APP_PACKAGE APP_NAME DESTDIR ARCH
export GOWORK := off
VERSION := $(shell cat VERSION)

.PHONY: help verify terms build test dev dev-fmt dev-fmt-check dev-vet dev-test dev-race dev-build dev-wordcount dev-mesh-a dev-mesh-b release release-check deploy-build deploy

help: ## List development, release and deployment commands
	@awk 'BEGIN {FS=":.*## "} /^[a-z][a-z-]*:.*## / {printf "  %-18s %s\n", $$1, $$2}' Makefile

# The differential test runs on Linux only (rust/differential/README.md).
RUST_DIFFERENTIAL = $(if $(filter Linux,$(shell uname -s)),differential)

verify: dev terms syncproof-test rust-install-test contracts rust-verify ## Run every check, Go and Rust (needs Go, cargo and Python 3)

.PHONY: rust-verify
rust-verify: rust-check conformance-rust tools-compare server-compare gateway-compare $(RUST_DIFFERENTIAL) ## Rust tests and every comparison with Go (the differential on Linux)

terms: ## Fail on retired names in user documentation (Python 3)
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/retired_terms.py

.PHONY: syncproof-test
syncproof-test: ## Test the tool that reads a server's system-call trace, on traces the test writes (Python 3, standard library)
	@cd benchmarks/syncproof && PYTHONDONTWRITEBYTECODE=1 python3 -m unittest -q test_sync_proof.py

build: dev-build ## Build the examples under .dev/bin

test: dev-test ## Run the tests

dev: dev-fmt-check dev-vet dev-test dev-race dev-build ## Run the complete development checks

dev-fmt: ## Format the Go source
	@"$(GOFMT)" -w *.go examples/*/*.go examples/workflows/*/*.go workflow/*.go sketch/*.go clienthttp/*.go cmd/dostoevsky-gateway/*.go wire/*.go wireserver/*.go cmd/dostoevsky-server/*.go cmd/dost-conform/*.go internal/seam/*.go

dev-fmt-check: ## Check formatting without changing files
	@files=$$("$(GOFMT)" -l *.go examples/*/*.go examples/workflows/*/*.go workflow/*.go sketch/*.go clienthttp/*.go cmd/dostoevsky-gateway/*.go wire/*.go wireserver/*.go cmd/dostoevsky-server/*.go cmd/dost-conform/*.go internal/seam/*.go) && { test -z "$$files" || { echo "$$files"; exit 1; }; }

dev-vet: ## Run Go static analysis
	@"$(GO)" vet ./...

dev-test: ## Run tests with external module access and cgo disabled
	@CGO_ENABLED=0 GOPROXY=off "$(GO)" test ./...

dev-race: ## Run tests with the race detector (requires a C compiler)
	@CGO_ENABLED=1 "$(GO)" test -race ./...

dev-build: ## Build both examples under .dev/bin
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/ ./examples/...

dev-wordcount: ## Run the word-count example with WORDS='blue red blue'
	@set -f; "$(GO)" run ./examples/wordcount .dev/data/counts $$WORDS

dev-mesh-a: ## Start loopback demo node a
dev-mesh-b: ## Start loopback demo node b
dev-mesh-a dev-mesh-b:
	@DOST_TOKEN="$${DOST_TOKEN:-local-example-only}" "$(GO)" run ./examples/mesh -node "$(@:dev-mesh-%=%)" -dir ".dev/data/$(@:dev-mesh-%=%)"

release: dev ## Build a checked, versioned source tarball under dist/
	@sh scripts/release.sh "$(VERSION)"

release-check: ## Verify the current source tarball: run its Go tests and build its Rust binaries
	@sh scripts/release.sh "$(VERSION)" verify

deploy-build: ## Build a Linux host executable (APP_DIR, APP_PACKAGE, APP_NAME, ARCH)
	@sh scripts/deploy.sh build

deploy: ## Build and atomically install the host executable into an explicit DESTDIR
	@sh scripts/deploy.sh install

.PHONY: dev-bench-notify
dev-bench-notify: ## Measure repeated signals with eight already-notified readers
	@"$(GO)" test -run '^$$' -bench '^BenchmarkPendingSignal8$$' -benchmem .

RUN_DIR ?= .dev/data/openai
export RUN_DIR
.PHONY: dev-openai-text dev-openai-agent dev-openai-replay
dev-openai-text: ## Record live LLM output events in RUN_DIR
dev-openai-agent: ## Record a hosted agent task in RUN_DIR
dev-openai-replay: ## Replay recorded events offline
dev-openai-text dev-openai-agent dev-openai-replay:
	@"$(GO)" run ./examples/openai "$(@:dev-openai-%=%)" "$$RUN_DIR"

QUEUE_DIR ?= .dev/data/taskqueue
JOB_ID ?= example-1
TASK ?= sha256
INPUT ?= hello
export QUEUE_DIR JOB_ID TASK INPUT
.PHONY: dev-task-enqueue dev-task-drain dev-task-inspect
dev-task-enqueue: ## Submit a durable job using JOB_ID, TASK and INPUT
	@"$(GO)" run ./examples/taskqueue "$$QUEUE_DIR" enqueue "$$JOB_ID" "$$TASK" "$$INPUT"
dev-task-drain: ## Run one worker per partition until the queue drains
	@"$(GO)" run ./examples/taskqueue "$$QUEUE_DIR" drain
dev-task-inspect: ## Print completed jobs and dead letters
	@"$(GO)" run ./examples/taskqueue "$$QUEUE_DIR" inspect

BURST_GROUPS ?= 0
BURST_DURATION ?= 0s
BURST_RECORDS ?= 100000
BURST_TOPICS ?= 100000
BURST_BATCH ?= 128
BURST_WORKERS ?= 4
.PHONY: dev-burst
dev-burst: ## Benchmark durable ingest and verify all record IDs after restart
	@"$(GO)" run ./examples/burst -count "$(BURST_RECORDS)" -topics "$(BURST_TOPICS)" -batch "$(BURST_BATCH)" -workers "$(BURST_WORKERS)" -duration "$(BURST_DURATION)" -groups "$(BURST_GROUPS)"

.PHONY: dev-bench-embedded
dev-bench-embedded: ## Compare synced single-record publishes with embedded JetStream on Linux
	@sh benchmarks/embedded/run.sh

.PHONY: dev-bench-publish
dev-bench-publish: ## Measure concurrent durable publication against embedded JetStream on Linux
	@BENCH_SUITE=concurrent sh benchmarks/embedded/run.sh

.PHONY: dev-bench-publish-gate
dev-bench-publish-gate: ## Compare median throughput and peak RSS with JetStream at 1, 8 and 32 producers
	@BENCH_SUITE=gate sh benchmarks/embedded/run.sh

.PHONY: plots
plots: ## Regenerate docs/img/*.svg from the raw receipts (standard library only)
	@"$(GO)" run ./cmd/plots
	@"$(GO)" run ./cmd/plots -receipt docs/receipts/production-03/explicit-2.log -section '*' -meta docs/receipts/production-03/meta.txt -sketch /nonexistent -architecture=false -out docs/img/production-03

.PHONY: sketch-report
sketch-report: ## Measure sketch accuracy against exact values and write docs/sketch-accuracy-results.txt
	@"$(GO)" run ./cmd/sketchreport > docs/sketch-accuracy-results.txt
	@echo wrote docs/sketch-accuracy-results.txt

.PHONY: result
result: ## Validate a comparison log and print medians: make result LOG=comparison.log ENGINES=a,b,c [TRIALS=5]
	@test -n "$(LOG)" -a -n "$(ENGINES)" || { echo "usage: make result LOG=comparison.log ENGINES=dostoevsky,jetstream,..." >&2; exit 2; }
	@"$(GO)" run ./cmd/plots -summary -receipt "$(LOG)" -expect-engines "$(ENGINES)" -trials "$(or $(TRIALS),5)"

.PHONY: conformance
conformance: ## Run the conformance cases against this engine (Linux, Python 3.10+)
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/conformance.py --engine go=.dev/bin/dost-conform

# What every implementation must do, from outside (contracts/v1/README.md). Add an implementation by extending these.
# Both engines are given, so every case runs against each, and a case with a switch runs both ways between them.
CONTRACT_ENGINES ?= --engine go=.dev/bin/dost-conform --engine rust=$(RUST_DRIVER)
CONTRACT_SERVERS ?= --server go=.dev/bin/dostoevsky-server --server rust=.dev/bin/dostoevsky-server-rust
# Features a server under test does not have yet, as --lacks NAME=FEATURE. Their cases print NOT COVERED.
# The Rust server has TLS from this row on, so nothing is declared and every case is asked of both servers.
CONTRACT_LACKS ?=

.PHONY: contracts
contracts: rust-driver ## Run the contracts/v1 cases of every area against both engines (Linux, Python 3.10+, openssl, cargo)
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 python3 contracts/v1/engine/run.py $(CONTRACT_ENGINES)
	@PYTHONDONTWRITEBYTECODE=1 python3 contracts/v1/wire/run.py $(CONTRACT_SERVERS)
	@PYTHONDONTWRITEBYTECODE=1 python3 contracts/v1/server/run.py $(CONTRACT_SERVERS) $(CONTRACT_LACKS)

# The Rust engine (rust/README.md). Its build output goes to .dev/rust-target.
CARGO ?= cargo
PYTHON ?= python3
RUST_DRIVER = .dev/rust-target/release/dost-conform

.PHONY: rust-check rust-driver conformance-rust differential tools-compare server-compare server-load gateway-compare gateway-clients
.PHONY: rust-install rust-install-test rust-build rust-gateway
rust-build: ## Build the Rust gateway and server into .dev/bin
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-gateway dostoevsky-server

rust-gateway: rust-build ## Run the Rust gateway on loopback (needs DOSTOEVSKY_TOKEN; make one with: .dev/bin/dostoevsky-gateway-rust -gen-token)
	@exec .dev/bin/dostoevsky-gateway-rust

SHA256 = $$(command -v sha256sum >/dev/null && echo sha256sum || echo shasum -a 256)
# The new files are prepared in a private directory inside DESTDIR, under a lock, and only then renamed into place.
rust-install: ## Build the Rust dostoevsky command (or take BINARY=FILE) and install it into DESTDIR (macOS, Linux)
	@test -n "$$DESTDIR" || { echo "set DESTDIR to the binary installation directory" >&2; exit 2; }
	@if [ -n "$$BINARY" ]; then \
		test -f "$$BINARY" || { echo "BINARY is not a file: $$BINARY" >&2; exit 2; }; \
		test -f "$$BINARY.sha256" || { echo "no checksum file: $$BINARY.sha256" >&2; exit 2; }; \
	else \
		PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky; \
	fi
	@set -e; umask 022; mkdir -p "$$DESTDIR"; d=$$(cd "$$DESTDIR" && pwd); \
	test -z "$$(find "$$d" -prune \( -perm -020 -o -perm -002 \))" || { echo "not installed: others can write to $$d" >&2; exit 2; }; \
	for f in "$$d/dostoevsky" "$$d/dostoevsky.sha256"; do \
		if [ -L "$$f" ] || { [ -e "$$f" ] && [ ! -f "$$f" ]; }; then echo "not installed: $$f is not a regular file" >&2; exit 2; fi; \
	done; \
	mkdir "$$d/.dostoevsky.lock" 2>/dev/null || { echo "not installed: cannot take $$d/.dostoevsky.lock; remove it if no install is running" >&2; exit 2; }; \
	stage=; \
	trap 'if [ -n "$$stage" ]; then rm -f "$$stage/dostoevsky" "$$stage/dostoevsky.sha256"; rmdir "$$stage"; fi; rmdir "$$d/.dostoevsky.lock"' EXIT; \
	trap 'exit 2' HUP INT TERM; \
	stage=$$(mktemp -d "$$d/.dostoevsky.XXXXXX"); \
	install -m 0755 "$${BINARY:-.dev/bin/dostoevsky-rust}" "$$stage/dostoevsky"; \
	if [ -n "$$BINARY" ]; then \
		got=$$($(SHA256) < "$$stage/dostoevsky" | cut -c1-64); want=$$(cut -c1-64 < "$$BINARY.sha256"); \
		test "$$got" = "$$want" || { echo "not installed: checksum of $$BINARY is $$got, $$BINARY.sha256 says $$want" >&2; exit 2; }; \
	fi; \
	rc=0; "$$stage/dostoevsky" mem >/dev/null 2>&1 || rc=$$?; \
	test "$$rc" = 64 || { echo "not installed: the command does not run here (exit $$rc, expected the usage exit 64)" >&2; exit 2; }; \
	(cd "$$stage" && $(SHA256) dostoevsky > dostoevsky.sha256); chmod 0644 "$$stage/dostoevsky.sha256"; \
	mv -f "$$stage/dostoevsky" "$$d/dostoevsky"; \
	mv -f "$$stage/dostoevsky.sha256" "$$d/dostoevsky.sha256"; \
	echo "Installed $$d/dostoevsky"

rust-install-test: ## Check that rust-install refuses unsafe or failed installs and keeps the old files (stand-in commands)
	@sh scripts/rust_install_test.sh

.PHONY: go-native-header-check
go-native-header-check: ## Check that the Go module bundles the current C ABI header
	@cmp rust/crates/dostoevsky-capi/include/dostoevsky.h clients/go/engine/include/dostoevsky.h || { echo "Go native header differs from the C ABI header" >&2; exit 1; }

rust-check: go-native-header-check ## Check the Rust workspace: format, lints as errors, tests
	@cd rust && "$(CARGO)" fmt --check && "$(CARGO)" clippy --all-targets -- -D warnings && "$(CARGO)" test

rust-driver:
	@cd rust && "$(CARGO)" build --release --bin dost-conform

conformance-rust: rust-driver ## Run the conformance cases against both engines, each opening the other's stores
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/conformance.py --engine go=.dev/bin/dost-conform --engine rust=$(RUST_DRIVER)

differential: rust-driver ## Compare the bytes both engines write for the same requests (needs the test seam in both)
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/differential_selftest.py
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/differential.py --engine go=.dev/bin/dost-conform --engine rust=$(RUST_DRIVER)

.PHONY: capi-differential
capi-differential: ## Compare the C ABI against Go on a deterministic legacy trace (Linux)
	@mkdir -p .dev/bin
	@cd rust && "$(CARGO)" build --locked --offline --profile addon -p dostoevsky-capi --features test-seam
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@DOST_CAPI_LIBRARY="$(CURDIR)/.dev/rust-target/addon/libdostoevsky_capi.so" PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/differential.py --traces rust/crates/dostoevsky-node/traces --trace binding-surface --format legacy --engine go=.dev/bin/dost-conform --engine c=rust/crates/dostoevsky-capi/tests/driver.py
	@DOST_CAPI_LIBRARY="$(CURDIR)/.dev/rust-target/addon/libdostoevsky_capi.so" PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/differential.py --traces rust/crates/dostoevsky-capi/traces --format legacy --engine go=.dev/bin/dost-conform --engine c=rust/crates/dostoevsky-capi/tests/driver.py

.PHONY: capi-interop-test
capi-interop-test: ## Build the C ABI and verify a Go -> C -> Go store round trip
	@mkdir -p .dev/bin
	@cd rust && "$(CARGO)" build --locked --offline -p dostoevsky-capi
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@$(CC) -std=c11 -Wall -Wextra -Werror -I rust/crates/dostoevsky-capi/include rust/crates/dostoevsky-capi/tests/interop.c .dev/rust-target/debug/libdostoevsky_capi.a -lm -o .dev/bin/dost-capi-interop
	@PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/capi_interop.py .dev/bin/dost-conform .dev/bin/dost-capi-interop
	@CGO_ENABLED=0 "$(GO)" run rust/crates/dostoevsky-capi/tests/invalid_key.go

.PHONY: python-binding-test
python-binding-test: ## Build the Python binding of the Rust engine, run its tests (Python 3.10+), and on Linux compare it with the Go engine
	@PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/python_binding_test.py --cargo "$(CARGO)" --go "$(GO)"

# The package of that module (install name dostoevsky-engine): nothing here uploads anything.
.PHONY: python-wheel python-wheel-test
python-wheel: ## Build the Python wheel into dist/python
	@PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/python_wheel.py --cargo "$(CARGO)" wheel
python-wheel-test: ## Install what python-wheel built into fresh virtual environments and run the module's tests there
	@PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" -m unittest discover -s scripts -p test_python_wheel.py
	@PYTHONDONTWRITEBYTECODE=1 "$(PYTHON)" scripts/python_wheel.py test

# The Node addon (rust/crates/dostoevsky-node/README.md), built with its test seam into .dev/node.
.PHONY: node-binding-test
NODE ?= node
NODE_BINDING = rust/crates/dostoevsky-node
NODE_BINDING_ENV = DOSTOEVSKY_NODE_ADDON="$(CURDIR)/.dev/node/dostoevsky.node" DOSTOEVSKY_GO_DRIVER="$(CURDIR)/.dev/bin/dost-conform"
node-binding-test: rust-driver ## Test the Node addon: its calls, each engine opening the other's stores and, on Linux, the bytes both write (Node 18+)
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/node_addon_built.py --cargo "$(CARGO)" --features test-seam --into .dev/node
	@$(NODE_BINDING_ENV) DOSTOEVSKY_GO_DRIVER_REQUIRED=1 "$(NODE)" --test $(NODE_BINDING)/test/binding.test.js $(NODE_BINDING)/test/cross.test.js $(NODE_BINDING)/test/example.test.js
	@if [ "$$(uname -s)" = Linux ]; then \
		$(NODE_BINDING_ENV) PYTHONDONTWRITEBYTECODE=1 python3 scripts/differential.py --traces $(NODE_BINDING)/traces \
			--engine go=.dev/bin/dost-conform --engine node=$(NODE_BINDING)/test/driver.js --engine rust=$(RUST_DRIVER); \
	else echo "node-binding-test: the comparison of bytes with the Go engine runs on Linux only"; fi

# The npm package of the Node addon: its library built without the test seam into .dev/node-package, then laid
# out, packed and installed from the tarball with no network. Nothing is published and no registry is asked.
.PHONY: node-package-test
NPM ?= npm
node-package-test: ## Pack the npm package of the Node addon, install the tarball offline into an empty directory and run the quickstart from it (Node 18+, npm)
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/node_addon_built.py --cargo "$(CARGO)" --into .dev/node-package
	@DOSTOEVSKY_NODE_PACKAGE_ADDON="$(CURDIR)/.dev/node-package/dostoevsky.node" DOSTOEVSKY_NODE_PACKAGE_REQUIRED=1 NPM="$(NPM)" \
		"$(NODE)" --test $(NODE_BINDING)/test/package.test.js

# The WebAssembly module (rust/crates/dostoevsky-wasm/README.md). The target is added once with
# `rustup target add wasm32-unknown-unknown`.
.PHONY: wasm-test
WASM_TARGET = wasm32-unknown-unknown
WASM_BUILT = $(CURDIR)/.dev/rust-target/$(WASM_TARGET)/release/dostoevsky_wasm.wasm
wasm-test: ## Build the WebAssembly module of the codec and the frame format, and replay the Go-written vectors through it in Node
	@cd rust && "$(CARGO)" build --release --target $(WASM_TARGET) --package dostoevsky-wasm
	@DOSTOEVSKY_WASM="$(WASM_BUILT)" "$(NODE)" --test rust/crates/dostoevsky-wasm/test/vectors.test.js rust/crates/dostoevsky-wasm/test/wrapper.test.mjs

# The npm package of the WebAssembly module: laid out, packed and installed from the tarball with no network.
# Nothing is published and no registry is asked.
.PHONY: wasm-package-test
wasm-package-test: ## Pack the npm package of the WebAssembly module, install the tarball offline into an empty directory and use it from there (Node 18+, npm)
	@cd rust && "$(CARGO)" build --release --target $(WASM_TARGET) --package dostoevsky-wasm
	@DOSTOEVSKY_WASM_PACKAGE_MODULE="$(WASM_BUILT)" DOSTOEVSKY_WASM_PACKAGE_REQUIRED=1 NPM="$(NPM)" \
		"$(NODE)" --test rust/crates/dostoevsky-wasm/test/package.test.mjs

# Both npm tarballs, packed from the libraries built here, each installed offline and used once, and written down
# in .dev/npm/out/TARBALLS.txt with their SHA-256 and every file they hold. Nothing is published, no registry is
# asked and no token is read. NPM_NAMES="--addon-name A --wasm-name B" puts those names into the tarballs' own
# manifests and leaves out their private mark; without it they carry the repository's placeholders and npm
# refuses to publish them.
.PHONY: npm-tarballs
NPM_NAMES ?=
npm-tarballs: ## Pack the two npm tarballs (Node addon, WebAssembly module) into .dev/npm/out with their checksums and contents; publishes nothing (cargo, Node 18+, npm)
	@rm -rf .dev/npm/out
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/node_addon_built.py --cargo "$(CARGO)" --into .dev/npm/addon
	@cd rust && "$(CARGO)" build --release --target $(WASM_TARGET) --package dostoevsky-wasm
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/npm_tarballs_built.py --into .dev/npm/out --npm "$(NPM)" --node "$(NODE)" \
		--addon "$$("$(NODE)" -p 'process.platform + "-" + process.arch')=.dev/npm/addon/dostoevsky.node" \
		--module "$(WASM_BUILT)" $(NPM_NAMES)

# What scripts/npm_tarballs_built.py writes down, with names and without, and each thing it refuses. make verify
# does not reach this (it needs Node and npm): the Linux gate of a change to the script runs it by name.
.PHONY: npm-tarballs-test
npm-tarballs-test: ## Test the script behind npm-tarballs: its record with names and without, and every refusal (cargo, Node 18+, npm)
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/node_addon_built.py --cargo "$(CARGO)" --into .dev/npm/addon
	@cd rust && "$(CARGO)" build --release --target $(WASM_TARGET) --package dostoevsky-wasm
	@DOSTOEVSKY_NPM_TARBALLS_ADDON="$(CURDIR)/.dev/npm/addon/dostoevsky.node" DOSTOEVSKY_NPM_TARBALLS_MODULE="$(WASM_BUILT)" \
		DOSTOEVSKY_NPM_TARBALLS_REQUIRED=1 NPM="$(NPM)" "$(NODE)" --test $(NODE_BINDING)/test/tarballs.test.js

tools-compare: ## Compare dost-repair and dost-storage of both engines: status, output and files, case by case
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dost-repair dost-storage
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-conform ./cmd/dost-conform
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-repair ./cmd/dost-repair
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dost-storage ./cmd/dost-storage
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cli_compare.py --go-driver .dev/bin/dost-conform \
		--go-repair .dev/bin/dost-repair --rust-repair .dev/bin/dost-repair-rust \
		--go-storage .dev/bin/dost-storage --rust-storage .dev/bin/dost-storage-rust

server-compare: ## Compare dostoevsky-server of both engines: the same bytes sent, the replies and what is read back
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-server
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_server_compare_key.py
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/server_compare.py --go .dev/bin/dostoevsky-server --rust .dev/bin/dostoevsky-server-rust

server-load: ## Load dostoevsky-server of both engines at the default limits; report peak threads and resident memory
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-server
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/server_load.py --go .dev/bin/dostoevsky-server --rust .dev/bin/dostoevsky-server-rust

.PHONY: cutover-measure
cutover-measure: ## Measure dostoevsky-server of both engines by benchmarks/cutover/RULES.md (Linux, ext4; TMPDIR on the disk to measure)
	@mkdir -p .dev/bin .dev/cutover
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-server
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@cd benchmarks/embedded && CGO_ENABLED=0 "$(GO)" build -mod=readonly -o ../../.dev/bin/bench-serve ./cmd/serve
	@sh benchmarks/cutover/run.sh "$(CURDIR)/.dev/bin/dostoevsky-server" "$(CURDIR)/.dev/bin/dostoevsky-server-rust" "$(CURDIR)/.dev/bin/bench-serve" > .dev/cutover/cutover.log; rc=$$?; cat .dev/cutover/cutover.log; exit $$rc

gateway-compare: ## Compare dostoevsky-gateway of both engines: the same HTTP requests sent, the answers and what is read back
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/gateway_compare.py --selftest
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-gateway
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-gateway ./cmd/dostoevsky-gateway
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/gateway_compare.py --go .dev/bin/dostoevsky-gateway --rust .dev/bin/dostoevsky-gateway-rust

gateway-clients: ## The clients of every language against the Rust engine's gateway: CLIENT_LANGUAGES="python java" for a subset
	@mkdir -p .dev/bin
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/cargo_built.py --cargo "$(CARGO)" --into .dev/bin dostoevsky-gateway
	@DOSTOEVSKY_TEST_GATEWAY=.dev/bin/dostoevsky-gateway-rust PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 scripts/client_interop.py $(CLIENT_LANGUAGES)

# Clients in other languages (see docs/clients.md). Each target needs only its own toolchain.
JAVAC ?= javac
CLIENT_LANGUAGES ?= python javascript typescript java rust

.PHONY: dev-gateway dev-client-python dev-client-javascript dev-client-typescript dev-client-java dev-client-rust dev-client-interop
dev-gateway: ## Run the client gateway on loopback (needs DOSTOEVSKY_TOKEN; make one with: go run ./cmd/dostoevsky-gateway -gen-token)
	@"$(GO)" run ./cmd/dostoevsky-gateway

dev-client-python: ## Run the Python publisher and consumer (Python 3.10+)
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 examples/clients/python/worker.py

dev-client-javascript: ## Run the JavaScript publisher and consumer (Node 18+)
	@node examples/clients/javascript/worker.mjs

dev-client-typescript: ## Run the TypeScript publisher and consumer (Node 22.18+ strips types; no compiler needed)
	@node examples/clients/typescript/worker.mts

dev-client-java: ## Compile and run the Java publisher and consumer (JDK 17+)
	@mkdir -p .dev/clients/java
	@"$(JAVAC)" --release 17 -encoding UTF-8 -d .dev/clients/java clients/java/src/main/java/io/github/rodriveracom/dostoevsky/Client.java examples/clients/java/Worker.java
	@java -cp .dev/clients/java Worker

dev-client-rust: ## Build and run the Rust publisher and consumer (no crates; builds offline)
	@CARGO_TARGET_DIR="$(CURDIR)/.dev/clients/rust" cargo run --offline --quiet --manifest-path examples/clients/rust/Cargo.toml

dev-client-interop: ## All clients against one gateway across a restart, disposable directory: CLIENT_LANGUAGES="python java" for a subset
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-gateway ./cmd/dostoevsky-gateway
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 scripts/client_interop.py $(CLIENT_LANGUAGES)

.PHONY: test-scripts
test-scripts: ## Test the scripts' own plumbing (the interop startup deadline, the key forms of the server comparison); stdlib Python only, no gateway needed
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 scripts/test_client_interop.py
	@PYTHONDONTWRITEBYTECODE=1 python3 scripts/test_server_compare_key.py

HISTORY_COUNT ?= 16000
HISTORY_MODE ?= open
HISTORY_ID_FLAGS ?=
.PHONY: dev-history bench-clients
dev-history: ## Measure seed, open or verify in a disposable HISTORY_DIR on Linux
	@test -n "$(HISTORY_DIR)" || { echo "set HISTORY_DIR to a disposable benchmark directory" >&2; exit 2; }
	@"$(GO)" run ./benchmarks/history -dir "$(HISTORY_DIR)" -mode "$(HISTORY_MODE)" -n "$(HISTORY_COUNT)" $(HISTORY_ID_FLAGS)

bench-clients: ## Run the language comparison with CLIENT_LANGS, CLIENT_ENGINES and BENCH_* settings
	@sh benchmarks/clients/run.sh

.PHONY: dev-native-kill
dev-native-kill: ## Verify durable receipts and exact retries across SIGKILL on Linux
	@mkdir -p .dev/bin
	@CGO_ENABLED=0 "$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 benchmarks/recovery/kill_native.py .dev/bin/dostoevsky-server

.PHONY: dev-peer-kill
dev-peer-kill: ## Verify peer receipts after forced restarts using the configured benchmark binaries and venv
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python .dev/bench-venv/bin/python benchmarks/recovery/kill_peers.py

.PHONY: dev-storage dev-storage-recovery dev-storage-crash dev-storage-scale
dev-storage: ## Build offline storage verification, migration and backup tool
	@mkdir -p .dev/bin
	@"$(GO)" build -o .dev/bin/dost-storage ./cmd/dost-storage

dev-storage-recovery: ## Test segmented recovery, cross-format restoration and loss detection
	@"$(GO)" test -race -count=1 -run 'Segment|Frame3|Checkpoint3' .

dev-storage-crash: ## Kill the native segmented server and verify 20,000 receipts and retries
	@mkdir -p .dev/bin
	@"$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python python3 benchmarks/recovery/kill_native.py .dev/bin/dostoevsky-server --segmented --count 20000

RECOVERY_RECORDS ?= 1000000
RECOVERY_BYTES ?= 512
RECOVERY_PARENT ?= .dev
dev-storage-scale: ## Measure five fresh opens, integrity scan and exact paged readback on Linux
	@mkdir -p .dev/bin "$(RECOVERY_PARENT)"
	@"$(GO)" build -o .dev/bin/history ./benchmarks/history
	@python3 benchmarks/recovery/scale.py .dev/bin/history "$(RECOVERY_PARENT)" "$(RECOVERY_RECORDS)" "$(RECOVERY_BYTES)"

RECOVERY_TOPICS ?= 100000
.PHONY: dev-storage-catalog
dev-storage-catalog: ## Measure recovery with many one-record topics and consumer checkpoints
	@mkdir -p .dev/bin "$(RECOVERY_PARENT)"
	@"$(GO)" build -o .dev/bin/catalog ./benchmarks/catalog
	@set -eu; d=$$(mktemp -d "$(RECOVERY_PARENT)/catalog-XXXXXX"); trap 'rm -rf "$$d"' EXIT; .dev/bin/catalog -seed -dir "$$d" -topics "$(RECOVERY_TOPICS)"; .dev/bin/catalog -dir "$$d" -topics "$(RECOVERY_TOPICS)"

ID_HISTORY ?= 1000000
ID_ROUNDS ?= 3
ID_PYTHON ?= python3
.PHONY: dev-id-publish dev-id-peers dev-id-eventloop
dev-id-publish: ## Compare identified publishes with 1 and 32 workers on a disposable Linux volume
	@mkdir -p .dev/bin "$(RECOVERY_PARENT)"
	@"$(GO)" build -o .dev/bin/id-fixture ./benchmarks/idpublish
	@"$(GO)" test -c -o .dev/bin/id-workload .
	@python3 benchmarks/idpublish/local.py .dev/bin/id-fixture .dev/bin/id-workload "$(RECOVERY_PARENT)" "$(ID_HISTORY)" --rounds "$(ID_ROUNDS)"

dev-id-peers: ## Compare loopback native clients and verify receipts after SIGKILL (Linux)
	@mkdir -p .dev/bin
	@"$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@ID_NATIVE_BIN="$(CURDIR)/.dev/bin/dostoevsky-server" BENCH_NATIVE_SERVER="$(CURDIR)/benchmarks/idpublish/segmented-server.sh" PYTHONDONTWRITEBYTECODE=1 PYTHONPATH=clients/python "$(ID_PYTHON)" benchmarks/idpublish/peers.py --rounds "$(ID_ROUNDS)"

dev-id-eventloop: ## Cross-check identified publish throughput with JavaScript native and JetStream clients
	@mkdir -p .dev/bin
	@"$(GO)" build -o .dev/bin/dostoevsky-server ./cmd/dostoevsky-server
	@ID_NATIVE_BIN="$(CURDIR)/.dev/bin/dostoevsky-server" BENCH_NATIVE_SERVER="$(CURDIR)/benchmarks/idpublish/segmented-server.sh" node benchmarks/idpublish/eventloop.mjs

.PHONY: dev-bench-admission dev-bench-hot-topics
dev-bench-admission: ## Compare the original and candidate index policies on the same traces
	@sh scripts/admission-bench.sh

dev-bench-hot-topics: ## Measure topic tracker accuracy, memory and observation cost
	@"$(GO)" test -run HotTopic -v -bench HotTopics -benchmem -count=3 ./sketch

.PHONY: dev-bench-fresh
dev-bench-fresh: ## Compare fresh segmented durable publishes against 93acac3
	@sh scripts/fresh-publish-bench.sh

.PHONY: dev-profile-fresh dev-test-sync-modes dev-test-sockets
dev-profile-fresh: ## Time single-publisher writes and syncs on a disposable segmented fixture
	@test -n "$(DOST_FRESH_PROFILE_DIR)" || { echo "Set DOST_FRESH_PROFILE_DIR to a disposable data directory"; exit 2; }
	@"$(GO)" test -v -count=1 -run '^TestFreshDurableStages$$' .

dev-test-sync-modes: ## Compare Linux synchronous write modes on the target volume
	@test -d "$(DOST_SYNC_MODE_DIR)" || { echo "Set DOST_SYNC_MODE_DIR to an existing directory"; exit 2; }
	@"$(GO)" test -v -count=1 -run '^TestFreshSyncModes$$' .

dev-test-sockets: ## Exercise Unix socket permissions and stale and active listeners
	@"$(GO)" test -v -count=1 -run '^(TestUnixSocketIsPrivate|TestAStaleSocketOfOursIsReplaced|TestALiveSocketIsNotDisplaced)$$' ./cmd/dostoevsky-server

.PHONY: dev-test-workflows dev-bench-workflows dev-test-ephemeral
dev-test-workflows: ## Check workflow conformance, crash recovery and competing leases
	@"$(GO)" test -race -count=1 ./workflow

dev-bench-workflows: ## Measure complete three-activity workflows on a disposable volume
	@test -d "$(DOST_WORKFLOW_BENCH_DIR)" || { echo "Set DOST_WORKFLOW_BENCH_DIR to a disposable directory"; exit 2; }
	@"$(GO)" test -count=3 -v -run '^TestWorkflowCost$$' ./workflow

dev-test-ephemeral: ## Run the same public-API scenarios against a vendored SQLite reference
	@sh scripts/workflow-conformance.sh

.PHONY: dev-bench-workflow-reopen
dev-bench-workflow-reopen: ## Measure fresh-process reopen memory versus retained closed runs
	@test -d "$(DOST_WORKFLOW_BENCH_DIR)" || { echo "Set DOST_WORKFLOW_BENCH_DIR to a disposable directory"; exit 2; }
	@"$(GO)" test -count=1 -v -run '^TestWorkflowReopenFootprint$$' ./workflow

.PHONY: dev-test-workflow-boundary dev-bench-workflow-boundary
dev-test-workflow-boundary: ## Exercise workflow commit witnesses, corruption and rollover kills
	@"$(GO)" test -race -count=1 -v -run 'WorkflowBoundary|WorkflowWitness|WorkflowGroupCrashImages|AbruptExit|MissingUncommittedSuccessor' . ./workflow

dev-bench-workflow-boundary: ## Compare workflow durability costs against bcc0238 on a disposable disk
	@sh scripts/workflow-boundary-bench.sh

.PHONY: dev-bench-workflow-scale
dev-bench-workflow-scale: ## Measure 3 and 30 activities and 100,000 durable signal waits on Linux
	@test -n "$(DOST_WORKFLOW_BENCH_DIR)" || (echo "Set DOST_WORKFLOW_BENCH_DIR to a disposable disk directory"; exit 1)
	DOST_WORKFLOW_BENCH_DIR="$(DOST_WORKFLOW_BENCH_DIR)" GOMAXPROCS=4 $(GO) test -count=1 -timeout 30m -v ./workflow -run '^TestWorkflow(Cost|LongCost)$$'
	@for workers in 1 32; do DOST_WAIT_READERS=$$workers DOST_WORKFLOW_BENCH_DIR="$(DOST_WORKFLOW_BENCH_DIR)" GOMAXPROCS=4 $(GO) test -count=1 -timeout 30m -v ./workflow -run '^TestWorkflowWaitingScale$$' || exit 1; done

# Workflow contract cases against the Go reference, with each SQLite backend opening the other's stores. The reference
# lacks StartOnceAt in any published version (see the cases' README).
# On Linux the system-SQLite build links a library by file name, which cgo refuses unless it is allowed.
REFERENCE := contracts/v1/workflows/reference-go
contracts-workflows: ## Run the workflow contract cases against the Go reference
	PYTHONDONTWRITEBYTECODE=1 python3 contracts/v1/workflows/test_run.py
	@mkdir -p .dev/contracts
	cd $(REFERENCE) && GOPROXY=$${REFERENCE_GOPROXY:-https://proxy.golang.org} CGO_ENABLED=1 CGO_LDFLAGS_ALLOW="$${CGO_LDFLAGS_ALLOW:--l:libsqlite3\.so\.0}" "$(GO)" build -o $(CURDIR)/.dev/contracts/system .
	cd $(REFERENCE) && GOPROXY=$${REFERENCE_GOPROXY:-https://proxy.golang.org} CGO_ENABLED=0 "$(GO)" build -o $(CURDIR)/.dev/contracts/portable .
	PYTHONDONTWRITEBYTECODE=1 python3 contracts/v1/workflows/run.py --engine system=.dev/contracts/system --engine portable=.dev/contracts/portable \
		--sqlite system --sqlite portable --migrator contracts/v1/workflows/stand_in_migrator.py \
		--lacks system=start_once_at --lacks portable=start_once_at
.PHONY: contracts-workflows
