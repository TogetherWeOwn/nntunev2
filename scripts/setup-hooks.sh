#!/usr/bin/env bash
# Turn on the tracked commit check without switching off any hook that already runs.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

hook_folder() { git rev-parse --path-format=absolute --git-path hooks; }

has_running_hook() {
  local hook
  for hook in "$1"/*; do
    if [[ $hook != *.sample && -f $hook && -x $hook ]]; then return 0; fi
  done
  return 1
}

if setting=$(git config --get core.hooksPath); then
  folder=${setting:+$(hook_folder)}
else
  folder=$(hook_folder)
  if ! has_running_hook "$folder"; then
    git config core.hooksPath .githooks
    folder=$(hook_folder)
  fi
fi

# A hook folder can serve several repositories, so the line names this clone.
clone=$(git rev-parse --path-format=absolute --git-common-dir)
line="if [ \"\$(git rev-parse --path-format=absolute --git-common-dir)\" = ${clone@Q} ] && [ -x .githooks/pre-commit ]; then .githooks/pre-commit || exit 1; fi"

check_is_active() {
  local hook="$folder/pre-commit" first second
  [ -f "$hook" ] && [ -x "$hook" ] || return 1
  if cmp -s "$hook" .githooks/pre-commit; then return 0; fi
  { IFS= read -r first && IFS= read -r second; } <"$hook" || return 1
  [[ $first =~ ^#!.*[/\ ](ba|da|k|z)?sh(\ |$) && $second == "$line" ]]
}

if check_is_active; then
  echo "The staged comment and format check is active in $folder."
elif [ -d "$folder" ]; then
  cat >&2 <<EOF
WARNING: the staged comment and format check is NOT active.
Setup did not change your Git hooks in $folder.
To add the check and keep those hooks, edit or create $folder/pre-commit.
Line 1 must be a shell line such as #!/bin/sh. Make this line 2, then make the file executable:
  $line
EOF
else
  cat >&2 <<EOF
WARNING: the staged comment and format check is NOT active.
core.hooksPath is "$folder", which is not a folder, so no Git hooks run here.
Setup did not change that setting. If you do not need it, turn on the check for this clone:
  git config core.hooksPath .githooks
EOF
fi
