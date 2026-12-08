#!/bin/sh
# Compiles the client and runs its tests with only a JDK (17 or newer): no Maven, no downloads.
set -eu
cd "$(dirname "$0")"
# under $ZEO_ROOT/tmp where a host sets ZEO_ROOT, else $TMPDIR (a bare `mktemp -d` on macOS ignores TMPDIR)
parent=${ZEO_ROOT:+$ZEO_ROOT/tmp}
out=$(mktemp -d "${parent:-${TMPDIR:-/tmp}}/dost-java-client.XXXXXX")
trap 'rm -rf "$out"' EXIT
javac --release 17 -encoding UTF-8 -d "$out" src/main/java/io/github/rodriveracom/dostoevsky/Client.java src/main/java/io/github/rodriveracom/dostoevsky/NativeClient.java \
  src/test/java/io/github/rodriveracom/dostoevsky/ClientTest.java src/test/java/io/github/rodriveracom/dostoevsky/NativeClientTest.java src/test/java/io/github/rodriveracom/dostoevsky/NativeInteropTest.java
java -ea -cp "$out" io.github.rodriveracom.dostoevsky.ClientTest
java -ea -cp "$out" io.github.rodriveracom.dostoevsky.NativeClientTest
java -ea -cp "$out" io.github.rodriveracom.dostoevsky.NativeInteropTest
