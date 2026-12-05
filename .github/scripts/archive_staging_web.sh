#!/usr/bin/env bash
set -euo pipefail

# Run from apps/web. The Worker imports cloudflare-tmp/server.js, which loads output/server.
tar -C .svelte-kit -cf "$1" cloudflare cloudflare-tmp output/server
