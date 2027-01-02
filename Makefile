SHELL := bash
.DEFAULT_GOAL := check
TEST_ARGS ?=

export RUSTC_WRAPPER ?= $(shell command -v sccache 2>/dev/null)

.PHONY: setup fmt fmt-check lint typecheck test deny build check check-changed python-check staged

setup:
	cargo fetch --locked
	bash scripts/setup-hooks.sh

fmt:
	cargo fmt --all

fmt-check:
	cargo fmt --all --check

lint:
	cargo clippy --workspace --all-targets --locked -- -D warnings

typecheck:
	cargo check --workspace --all-targets --locked

test:
	cargo test --workspace --locked $(TEST_ARGS)

deny:
	cargo deny check

build:
	cargo build --workspace --release --locked

check: fmt-check lint typecheck test deny

check-changed:
	bash scripts/check-changed.sh

python-check:
	bash scripts/lint-python.sh

# Staged checks read the index: unstaged edits neither hide a mistake nor cause a refusal.
# Git keeps the staged copy in this worktree's git folder and updates it on each commit.
staged:
	@set -euo pipefail; \
	tree=$$(git write-tree); \
	bash scripts/lint-workflows.sh --staged --tree "$$tree"; \
	bash scripts/lint-python.sh --staged --tree "$$tree"; \
	python3 .github/scripts/comment_block_lint.py --base HEAD --head "$$tree"; \
	copy=$$(git rev-parse --absolute-git-dir)/staged-copy; \
	mkdir -p "$$copy"; \
	GIT_INDEX_FILE="$$copy.index" git --work-tree="$$copy" read-tree --reset -u "$$tree"; \
	diff=$$(cargo fmt --manifest-path "$$copy/Cargo.toml" --all --check) || { echo "$${diff//"$$copy/"/}"; exit 1; }
