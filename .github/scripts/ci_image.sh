#!/usr/bin/env bash
# ci_image.sh pull REF              pull a pinned image and print the name it was pulled by
# ci_image.sh build DOCKERFILE TAG  build from the repository root with pinned base images
# The digest fixes the content, so any registry that answers serves the same image.
set -euo pipefail

canonical=public.ecr.aws/docker/library
registries=("$canonical" mirror.gcr.io/library docker.io/library)

pull() {
  local ref=$1 registry candidate
  if ! [[ "$ref" =~ ^"$canonical"/[a-z0-9:._-]+@sha256:[0-9a-f]{64}$ ]]; then
    echo "::error::$ref is not pinned; write it as $canonical/<name>:<tag>@sha256:<digest>" >&2
    return 1
  fi
  for registry in "${registries[@]}"; do
    candidate="$registry/${ref#"$canonical"/}"
    # Hosted runners carry a Docker Hub login that Docker Hub rejects (actions/runner-images#15549).
    if DOCKER_CONFIG=/var/empty timeout 180 docker pull --quiet "$candidate" >&2; then
      echo "$candidate"
      return
    fi
    echo "::warning::$registry did not serve ${ref#"$canonical"/}" >&2
  done
  echo "::error::no registry served $ref" >&2
  return 1
}

case "${1:-}" in
  pull) pull "$2" ;;
  build)
    edits=()
    refs="$(sed -nE 's/^FROM ([^ ]+@sha256:[^ ]+).*/\1/p' "$2" | sort -u)"
    for ref in $refs; do
      pulled="$(pull "$ref")"
      edits+=(-e "s#^FROM $ref#FROM $pulled#")
    done
    sed "${edits[@]}" "$2" | docker build -f - -t "$3" .
    ;;
  *) sed -n '2,3s/^# //p' "$0" >&2; exit 2 ;;
esac
