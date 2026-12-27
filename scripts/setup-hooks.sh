#!/usr/bin/env bash
# Turn on the tracked commit check without switching off any hook that already runs.
set -euo pipefail
cd "$(dirname "${BASH_SOURCE[0]}")/.."

has_running_hook() {
  local hook
  for hook in "$1"/*; do
    if [[ $hook != *.sample && -f $hook && -x $hook ]]; then return 0; fi
  done
  return 1
}

clone=$(git rev-parse --path-format=absolute --git-common-dir)
if git config --get core.hooksPath >/dev/null; then
  setting=$(git config --type=path --get core.hooksPath)
elif has_running_hook "$clone/hooks"; then
  setting=$clone/hooks
else
  git config core.hooksPath .githooks
  setting=.githooks
fi
case $setting in
  "" | /*) folder=$setting ;;
  *) folder=$PWD/$setting ;;
esac

# A hook folder can serve several repositories, so the line names this clone.
# The hash needs no quoting, whatever characters the clone path has.
clone_hash='git rev-parse --path-format=absolute --git-common-dir | git hash-object --stdin'
line="if [ \"\$($clone_hash)\" = $(eval "$clone_hash") ] && [ -x .githooks/pre-commit ]; then .githooks/pre-commit || exit 1; fi"

check_is_active() {
  local hook="$folder/pre-commit" first second shell='^#!.*[/ ](ba|da|k|z)?sh( |$)'
  [ -f "$hook" ] && [ -x "$hook" ] || return 1
  if cmp -s "$hook" .githooks/pre-commit; then return 0; fi
  { IFS= read -r first && IFS= read -r second; } <"$hook" || return 1
  [[ $first =~ $shell && $second == "$line" ]]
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
core.hooksPath is "$setting", which is not a folder here, so no Git hooks run in this checkout.
Setup did not change that setting.
EOF
  inside_git=${setting#.git/}
  if [[ $setting == .git/* && $inside_git != *[!A-Za-z0-9._/-]* && -d $clone/$inside_git ]]; then
    cat >&2 <<EOF
A linked worktree has no .git folder. To use the clone's hooks in every worktree, run this, then run setup again:
  git config core.hooksPath "\$(git rev-parse --path-format=absolute --git-common-dir)/$inside_git"
EOF
  else
    if [[ $setting == [!/]* ]]; then
      echo "Git reads this path from each checkout. Make sure another worktree does not have hooks there." >&2
    fi
    cat >&2 <<EOF
If you do not need the setting, turn on the check for this clone:
  git config core.hooksPath .githooks
EOF
  fi
fi
