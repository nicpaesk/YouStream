#!/bin/sh
# Run from the repository root with the production musl release built.
set -eu
binary=target/x86_64-unknown-linux-musl/release/youstream
name=youstream-linux-x86_64.tar.gz
mkdir -p target/dist
staging=$(mktemp -d target/dist/package.XXXXXXXX)
trap 'rm -rf "$staging"' EXIT
file "$binary" | grep -Eq 'x86-64.*(static-pie|statically linked)'
"$binary" --version | grep -Ex 'youstream [0-9]+\.[0-9]+\.[0-9]+'
install -m 700 "$binary" "$staging/youstream"
install -m 644 LICENSE WHATBOX.md "$staging/"
cargo metadata --offline --locked --format-version 1 --filter-platform x86_64-unknown-linux-musl > "$staging/deps.json"
node scripts/notices.cjs "$staging/deps.json" > "$staging/THIRD_PARTY.txt"
mkdir -m 700 "$staging/check"
(
  cd "$staging/check"
  ../youstream --init
  test "$(stat -c %a .env)" = 600
  grep -Eq '^SECRET_KEY=[a-f0-9]{64}$' .env
  grep -qx 'HOST=127.0.0.1' .env
  if ../youstream --init 2>/dev/null; then exit 1; fi
)
tar --owner=0 --group=0 -C "$staging" -czf "target/dist/$name" youstream LICENSE WHATBOX.md THIRD_PARTY.txt
(cd target/dist && sha256sum "$name" > "$name.sha256" && sha256sum -c "$name.sha256")
