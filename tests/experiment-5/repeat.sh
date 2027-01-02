#!/usr/bin/env bash
# Usage: tests/experiment-5/repeat.sh [commit-before] [results-dir]
set -euo pipefail
cd "$(dirname "$0")/../.."
here=$PWD/tests/experiment-5
before=${1:-d8779fe294}
work=$(mktemp -d)
results=${2:-$work/results}
target=${CARGO_TARGET_DIR:-$work/target}
cleanup() {
	git worktree remove --force "$work/checkout" 2>/dev/null || true
	rm -rf "${work:?}"
}
trap cleanup EXIT
mkdir -p "$results" "$work/media"

# Cargo cannot tell two checkouts of one crate apart in a shared target directory.
build() {
	(cd "$1" && CARGO_TARGET_DIR=$target/$2 cargo build --quiet --locked --release -p nntune-stream --target wasm32-unknown-unknown)
	"${WASM_BINDGEN:-wasm-bindgen}" --target nodejs --out-dir "$work/$2" "$target/$2/wasm32-unknown-unknown/release/nntune_stream.wasm"
}
git worktree add --quiet --detach "$work/checkout" "$before"
build "$work/checkout" before & first=$!
build "$PWD" after & second=$!
wait "$first" && wait "$second"
if cmp -s "$work/before/nntune_stream_bg.wasm" "$work/after/nntune_stream_bg.wasm"; then
	echo "both builds are the same" >&2
	exit 1
fi
CARGO_TARGET_DIR=$target/after cargo build --quiet --locked --release -p nntune-stream --example experiment-5-media

export NODE_EXTRA_CA_CERTS=$work/loopback.crt S3_FIXTURE_KEY=$work/loopback.key
export EXPERIMENT_MEDIA=$target/after/release/examples/experiment-5-media
openssl req -x509 -newkey rsa:2048 -noenc -days 1 -subj /CN=localhost -addext subjectAltName=IP:127.0.0.1 \
	-keyout "$S3_FIXTURE_KEY" -out "$NODE_EXTRA_CA_CERTS" 2>/dev/null
play() {
	node --experimental-transform-types --no-warnings "$here/$1" "${@:2}"
}
play media.mjs "$work/media"
play measure.mjs "$work/before/nntune_stream.js" "$work/media" "$results/before.json" >"$work/before.log" & first=$!
play measure.mjs "$work/after/nntune_stream.js" "$work/media" "$results/after.json" >"$work/after.log" & second=$!
wait "$first" || { cat "$work/before.log"; exit 1; }
wait "$second" || { cat "$work/after.log"; exit 1; }
node "$here/compare.mjs" "$results/before.json" "$results/after.json"
