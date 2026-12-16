#!/bin/sh
# Cases for `make rust-install`, with small scripts standing in for the command: nothing is built.
# Each case has its own destination under a fresh directory in TMPDIR, which is left for inspection.
set -u
cd "$(dirname "$0")/.." || exit 1
work=$(mktemp -d "${TMPDIR:-/tmp}/rust-install-test.XXXXXX") || exit 1
umask 022
fails=0
cases=0

sum() { if command -v sha256sum >/dev/null; then sha256sum; else shasum -a 256; fi | cut -c1-64; }
stand_in() { # NAME EXIT: a command that exits EXIT, with its checksum beside it
	mkdir "$work/$1"
	printf '#!/bin/sh\n# %s\nexit %s\n' "$1" "$2" > "$work/$1/dostoevsky"
	chmod 755 "$work/$1/dostoevsky"
	sum < "$work/$1/dostoevsky" > "$work/$1/dostoevsky.sha256"
}
install_of() { make -s rust-install DESTDIR="$dest" BINARY="$work/$1/dostoevsky" CARGO=false > "$work/log" 2>&1; }
fresh() { # a destination that already holds the command "one"
	cases=$((cases + 1))
	dest="$work/dest$cases"
	install_of one || { cat "$work/log"; echo "FAIL could not set up a destination"; exit 1; }
}
state() { cat "$dest/dostoevsky" "$dest/dostoevsky.sha256" 2>/dev/null | sum; }
leftovers() { ls -A "$dest" | grep -v -e '^dostoevsky$' -e '^dostoevsky.sha256$'; }
report() { if [ "$1" = 0 ]; then echo "PASS $2"; else echo "FAIL $2"; cat "$work/log"; fails=$((fails + 1)); fi; }
refused() { # LABEL SOURCE: the install fails, the old files stay, nothing is left behind
	before=$(state)
	ok=0
	install_of "$2" && ok=1
	[ "$(state)" = "$before" ] || ok=1
	[ -z "$(leftovers)" ] || ok=1
	report $ok "$1"
}

stand_in one 64
stand_in two 64
stand_in broken 1
stand_in damaged 64
printf 'x\n' >> "$work/damaged/dostoevsky"
mkdir "$work/nosum"
cp "$work/two/dostoevsky" "$work/nosum/dostoevsky"

fresh
ok=0
install_of two || ok=1
cmp -s "$work/two/dostoevsky" "$dest/dostoevsky" || ok=1
[ "$(cut -c1-64 < "$dest/dostoevsky.sha256")" = "$(sum < "$dest/dostoevsky")" ] || ok=1
[ -z "$(leftovers)" ] || ok=1
report $ok "replaces the command and its checksum"

fresh
refused "a damaged copy" damaged
fresh
refused "no checksum file" nosum
fresh
refused "a command that does not run" broken

fresh
before=$(state)
ok=0
make -s rust-install DESTDIR="$dest" CARGO=false > "$work/log" 2>&1 && ok=1
[ "$(state)" = "$before" ] && [ -z "$(leftovers)" ] || ok=1
report $ok "a failed build"

fresh
mkdir "$dest/.dostoevsky.lock"
before=$(state)
ok=0
install_of two && ok=1
[ "$(state)" = "$before" ] && [ "$(leftovers)" = .dostoevsky.lock ] || ok=1
report $ok "another install holds the lock"

fresh
chmod 775 "$dest"
refused "a destination others can write to" two
chmod 755 "$dest"

for name in dostoevsky dostoevsky.sha256; do
	fresh
	echo untouched > "$work/target"
	ln -sf "$work/target" "$dest/$name"
	ok=0
	install_of two && ok=1
	[ -L "$dest/$name" ] && [ "$(cat "$work/target")" = untouched ] && [ -z "$(leftovers)" ] || ok=1
	report $ok "$name is a link"

	cases=$((cases + 1))
	dest="$work/dest$cases"
	mkdir "$dest" "$dest/$name"
	ok=0
	install_of two && ok=1
	[ -d "$dest/$name" ] && [ -z "$(ls -A "$dest/$name")" ] && [ "$(ls -A "$dest")" = "$name" ] || ok=1
	report $ok "$name is a directory"
done

[ "$fails" = 0 ] || { echo "rust-install: $fails case(s) failed (files in $work)"; exit 1; }
