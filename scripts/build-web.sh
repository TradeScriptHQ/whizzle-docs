#!/bin/sh
# Builds the web editor Whizzle embeds into dist/web: the wasm, its JS glue and the host page.
# Needs the wasm32-unknown-unknown target and wasm-bindgen-cli at the version Cargo.lock pins, on PATH or in .tools/bin.
set -eu
cd "$(dirname "$0")/.."
profile=${PROFILE:-web}
PATH="$PWD/.tools/bin:$PATH"
want=$(awk '/^name = "wasm-bindgen"$/ { getline; gsub(/version = |"/, ""); print }' Cargo.lock)
have=$(wasm-bindgen --version | awk '{ print $2 }')
if [ "$want" != "$have" ]; then
  echo "wasm-bindgen $have found, Cargo.lock pins $want: cargo install wasm-bindgen-cli --version $want --root .tools" >&2
  exit 1
fi
cargo build --profile "$profile" --target wasm32-unknown-unknown -p wordcraft-web
rm -rf dist/web
mkdir -p dist/web
wasm-bindgen --target web --no-typescript --remove-name-section --remove-producers-section \
  --out-name wordcraft --out-dir dist/web "target/wasm32-unknown-unknown/$profile/wordcraft-web.wasm"
cp apps/wordcraft-web/whizzle/index.html dist/web/index.html
ls -l dist/web
