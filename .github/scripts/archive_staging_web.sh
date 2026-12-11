#!/usr/bin/env bash
set -euo pipefail

tar -C .svelte-kit -cf "$1" cloudflare cloudflare-tmp output/server
