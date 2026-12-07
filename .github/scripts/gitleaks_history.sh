#!/usr/bin/env bash
set -euo pipefail

GITLEAKS_VERSION=8.30.1
GITLEAKS_SHA256=551f6fc83ea457d62a0d98237cbad105af8d557003051f41f3e7ca7b3f2470eb
GITLEAKS_BIN="$RUNNER_TEMP/gitleaks"
GITLEAKS_LOG_OPTS='--text --diff-merges=first-parent HEAD'

archive="$RUNNER_TEMP/gitleaks_${GITLEAKS_VERSION}_linux_x64.tar.gz"
curl -sSfL --connect-timeout 10 --max-time 30 --retry 3 -o "$archive" \
  "https://github.com/gitleaks/gitleaks/releases/download/v${GITLEAKS_VERSION}/gitleaks_${GITLEAKS_VERSION}_linux_x64.tar.gz"
echo "${GITLEAKS_SHA256}  ${archive}" | sha256sum --check -
tar -xzf "$archive" -C "$RUNNER_TEMP" gitleaks
chmod 0755 "$RUNNER_TEMP/gitleaks"

# Scan the full history
# On PRs pin both policy files to the base branch. Gitleaks loads the
# checkout's .gitleaksignore in addition to the explicit ignore path.
if [ "$GITHUB_EVENT_NAME" = pull_request ]; then
  base="refs/remotes/origin/${GITHUB_BASE_REF}"
  scratch="$(mktemp -d "$RUNNER_TEMP/gitleaks-base-policy.XXXXXX")"
  if git cat-file -e "${base}:.gitleaks.toml" 2>/dev/null; then
    git show "${base}:.gitleaks.toml" > "${scratch}/gitleaks.toml"
  else
    printf '[extend]\nuseDefault = true\n' > "${scratch}/gitleaks.toml"
  fi
  if [ -e .gitleaksignore ] || [ -L .gitleaksignore ]; then
    rm -- .gitleaksignore
  fi
  if git cat-file -e "${base}:.gitleaksignore" 2>/dev/null; then
    git show "${base}:.gitleaksignore" > "${scratch}/.gitleaksignore"
    cp -- "${scratch}/.gitleaksignore" .gitleaksignore
  else
    : > "${scratch}/.gitleaksignore"
  fi
  if git diff --name-only "${base}...HEAD" -- .gitleaksignore | grep -q .; then
    echo "::warning::PR touches .gitleaksignore; it is NOT in effect for this scan (base ignore pinned). Review the ignore change itself before merge."
  fi
  policy=(--config "${scratch}/gitleaks.toml" --gitleaks-ignore-path "${scratch}/.gitleaksignore")
else
  policy=(--config .gitleaks.toml)
fi
"$GITLEAKS_BIN" git . --redact --verbose --exit-code 1 \
  --log-opts="$GITLEAKS_LOG_OPTS" --ignore-gitleaks-allow "${policy[@]}"

# Self-test history scanning
scratch=$(mktemp -d)
trap 'rm -r -- "$scratch"' EXIT

marker="fake-gitleaks-fixture-$(git hash-object --stdin <<< 'history scan test')"
printf '%s\n' '[[rules]]' 'id = "fixture-marker"' \
  "regex = 'fake-gitleaks-fixture-[a-f0-9]{40}'" > "$scratch/fixture.toml"

init_repo() {
  git init -q --initial-branch=main "$1"
  git -C "$1" config user.name 'History Scan Test'
  git -C "$1" config user.email 'fixture@example.invalid'
}

expect_finding() {
  local repo=$1 file=$2 status=0 commit
  commit=$(git -C "$repo" rev-parse HEAD)
  # The pinned scanner exits 1 on errors, even with partial findings.
  "$GITLEAKS_BIN" git "$repo" --redact --exit-code 17 \
    --log-opts="$GITLEAKS_LOG_OPTS" --ignore-gitleaks-allow \
    --config "$scratch/fixture.toml" --report-format json \
    --report-path "$repo.json" || status=$?
  if [ "$status" -ne 17 ] || ! jq -e --arg file "$file" --arg commit "$commit" '
    length == 1 and .[0].RuleID == "fixture-marker"
    and .[0].File == $file and .[0].Commit == $commit
  ' "$repo.json" > /dev/null; then
    printf '%s: expected one finding in %s (scanner exit: %s)\n' "${repo##*/}" "$file" "$status" >&2
    return 1
  fi
  printf '%s: expected history finding confirmed\n' "${repo##*/}"
}

repo="$scratch/no-diff"
init_repo "$repo"
printf '%s\n' 'fixture.txt -diff' > "$repo/.gitattributes"
printf '%s\n' "$marker" > "$repo/fixture.txt"
git -C "$repo" add .gitattributes fixture.txt
git -C "$repo" commit -qm 'Add text fixture with a diff attribute'
expect_finding "$repo" fixture.txt

repo="$scratch/merge-resolution"
init_repo "$repo"
printf '%s\n' 'base' > "$repo/fixture.txt"
git -C "$repo" add fixture.txt
git -C "$repo" commit -qm 'Add common ancestor'
git -C "$repo" switch -qc side
printf '%s\n' 'side' > "$repo/fixture.txt"
git -C "$repo" commit -qam 'Edit on side'
git -C "$repo" switch -q main
printf '%s\n' 'main' > "$repo/fixture.txt"
git -C "$repo" commit -qam 'Edit on main'
if git -C "$repo" merge --no-edit side || [ -z "$(git -C "$repo" ls-files -u -- fixture.txt)" ]; then
  printf '%s\n' 'merge-resolution: expected a conflict in fixture.txt' >&2
  exit 1
fi
printf '%s\n' "$marker" > "$repo/fixture.txt"
git -C "$repo" add fixture.txt
git -C "$repo" commit -qm 'Resolve conflict with the test marker'
expect_finding "$repo" fixture.txt
