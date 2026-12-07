#!/bin/bash

status=0
"${0%/*}/sccache" "$@" || status=$?
# sccache 0.12.0 exits 2 on client errors, including before its internal
# compile-response fallback can run. Rustc supplies the retry's exit status.
if [ "$status" -eq 2 ]; then
  printf '%s\n' 'Wasm fixture sccache exited 2. Retrying directly with rustc.' >&2
  exec "$@"
fi
exit "$status"
