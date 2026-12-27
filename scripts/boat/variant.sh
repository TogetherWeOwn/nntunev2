#!/bin/bash
# Build one variant of apps/web and serve it on port 4173 of its own container. Every failure exits 2, which no Playwright run does.
# usage: variant.sh NAME REF [OVERLAY_DIR...]
# NAME is checked out at REF of the clone in $HOME/nn. Each overlay holds files at their repository paths and is copied over it.
set -euo pipefail
[ $# -ge 2 ] || { sed -n 3p "$0"; exit 2; }
trap '[ $? = 0 ] || exit 2' EXIT
n=$1 ref=$2; shift 2
IMG=mcr.microsoft.com/playwright:v1.65.2-noble@sha256:d25b33f3d4d72b7cdc149823ebe8ced8df5d9cd2ceb543cfc92e1bfac071d2e5
cd "$HOME"
mkdir -p logs
docker rm -f "$n" >/dev/null 2>&1 || true

sha=$(git -C nn rev-parse --verify "$ref^{commit}")
[ -d "$n" ] || git -C nn worktree add -q --detach "$HOME/$n" "$sha"
git -C "$n" checkout -q -f --detach "$sha"
git -C "$n" clean -fdq
for overlay in "$@"; do cp -r "$overlay/." "$n/"; done
echo "$n at $sha"
git -C "$n" status --short

docker run -q -d --name "$n" --ipc=host -v "$HOME:$HOME" -w "$HOME/$n/apps/web" "$IMG" sleep infinity >/dev/null
if ! docker exec "$n" bash -ec "npm i -g pnpm@10.34.7
	pnpm install --frozen-lockfile --store-dir '$HOME/store-base'
	pnpm build --mode browser-fixtures" >"logs/$n-build.log" 2>&1; then
	tail -20 "logs/$n-build.log"
	echo "$n: build failed"
	exit 1
fi
docker exec -d "$n" bash -c 'pnpm preview --port 4173 --strictPort >/tmp/p.log 2>&1'
docker exec "$n" bash -c 'for i in $(seq 60); do curl -fs -o /dev/null http://localhost:4173/install && exit 0; sleep .5; done; cat /tmp/p.log; echo no server; exit 1'
