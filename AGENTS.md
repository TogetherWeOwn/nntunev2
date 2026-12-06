# NNTune v2

NNTune v2 is serverless music streaming on Cloudflare from one shared, admin-curated catalogue. Rust `workers-rs` backends (compiled to `wasm32`) live in `workers/` with shared crates in `crates/`, the SvelteKit frontend is `apps/web`, the Playwright staging harness is `e2e/`, and the deploy and release tooling the workflows run is in `ci/` and `.github/scripts/`. Durable decisions are the ADRs in `docs/adr/`; operations are in `docs/ops.md`.


## What makes NNTune v2 special?

- **Licences are kept.** UI work is clean-room, YouTube is a visible embed only, and MetaBrainz data follows its licences. A feature that would break one is not built.
- **Members' data stays private.** Accounts, listening history and payment details reach only the systems that need them.
- **Playback just works.** FLAC first, then an official video where one exists, otherwise the track is unavailable and hidden. Caps refuse new playback but let the current track finish.
- **Cheap to run.** A cost improvement that is worth doing is done now, even when today's saving is small.
- **Measured.** Cloudflare Web Analytics on every page, an error reference on every error a member sees, and sampled telemetry that is never a billing authority.
- TODO(owner): confirm the order of these priorities.

## A note from TODO(owner): owner first name

I like ambitious ideas, simple systems, and software that feels obvious. Do not preserve complexity just because it already exists. Do not introduce machinery because it looks architecturally impressive. Understand the real constraint, then fight for the smallest model that makes the correct behavior unsurprising.

Channel both "measure twice, cut once" and "yagni". Fight scope creep. Try to honor the dev's intent in both a minimal and realistic fashion.

The rest of this document is meant to help you navigate the codebase and make changes effectively. Think of these instructions less as "hard rules", more as "good defaults". The developer's preferences should be able to override anything here.

Of note: Most NNTune changes come from AI agents running in T3 Code on a shared machine that also runs other projects' dev servers and agents. Be careful with processes, ports and data that are not yours. NNTune is standalone: it shares no code, bindings or databases with other projects, and reaches outside services only as an ordinary API client. When you find a problem, fix its cause instead of working around it, and write code the next agent can read and change safely.

## Terminology

Say member for a signed-in listener with an account, owner for the admin owner, and we, us or maintainers for Ricky and the agents building NNTune.
- Domain terms (catalogue, pool, grant, staging hold, promotion): [00_glossary.md](docs/internals/00_glossary.md).

## The ways to hurt yourself

1. **Killing by pattern.** Never `pkill -f`, `pgrep | kill`, or `kill` a PID you found by matching a name, path, or worktree string. Your own agent process has this worktree's path in its argv, and this machine runs several other dev servers at once. Kill only a PID you captured at spawn, or the owner of your port from `ss -H -ltnp` after confirming `/proc/<pid>/cwd` is your worktree.
1. **Deploying from the wrong place.** `main` deploys staging on every push and production is a separate protected workflow. Never deploy, migrate or change secrets, grants or flags from a laptop; production changes follow the [production release order](docs/ops.md#post-cutover-releases).
1. **Leaking private data into a public repo.** Keep private links, tracker identifiers, the full Cloudflare account ID and handoff paths out of code, docs and PR text; `public-text` and `gitleaks` check for this.
1. **Breaking a licence rule.** UI work is clean-room, YouTube is embed-only and MetaBrainz data follows its licences ([guardrails](docs/guardrails.md)).

## Hit every surface

The most common defect in this repo is a change that works on the path you tested and is missing everywhere else. Before calling user-facing work done, walk this list and say which entries applied:

- **API and clients.** A `workers/api` change lands in the typed web client (`apps/web/src/lib/api/client.ts`), the Subsonic surface when it applies, and `docs/api-errors.md` for new error codes.
- **Migrations.** A schema change adds a migration listed in `migrations/manifest.toml`; a renamed migration keeps its bytes and its `renamed_from` history.
- **Deploy lanes.** A new binding, secret or variable lands in the Worker's `wrangler.toml`, the staging and production workflows that render its config, and the [operations runbook](docs/ops.md).
- **Staging journey.** A user-visible flow change updates the Playwright journey in `e2e/`.

- **Docs.** Check whether the change makes existing guidance inaccurate. Follow [Documentation](#documentation).

## Dev servers and test data

See [00_development.md](docs/operations/00_development.md) for setup, ports, and seeding. Agent-specific rules:

- **Rust builds** on the shared development host go through the bounded Cargo pool: `python3 scripts/cargo_cache.py run -- <cargo args>`. Never run a bare compiling Cargo command or a full workspace suite there; reproduce one failing test or crate.
- **Process lifecycle:** Start dev servers, and builds from your own shell so they exit with your session—never detach with `systemd-run`, `nohup`, `setsid`, or `tmux` unless asked. Stop background tasks with your harness's own stop.
- **Staging** is reached only through `deploy.yml` on `main`; there is no local staging deploy and no preview deploy for PRs.
- **Extra checkouts:** Put `git worktree add` next to this worktree, not in `/tmp`, and remove it when done.

## Verifying

- Before you push, run `cargo fmt --check`, `cargo clippy -p <crate> --all-targets -- -D warnings`, and `cargo test -p <crate>` for each crate you touched. **Do not run workspace-wide checks** (`cargo clippy --workspace`, `cargo test --workspace`) unless asked—CI owns the full suite.
- Iterate with `cargo test -p <crate> <name>` for one test and `cargo check -p <crate>` for the type check.
- Proof of a fix is not automatically a permanent test: commit a new test only when it clears the keep bar in [15_testing.md](docs/internals/15_testing.md) (zero new tests is valid, and almost never add a new standalone test file for a single bug fix). Follow [15_testing.md](docs/internals/15_testing.md).
- Give user-visible user-facing changes one integrated pass in a real client: `test-app` (primary agent only; subagents do not launch dev servers). Inspect the rendered result and walk the flow as a user using the feature—checking layout, visual hierarchy, and ergonomics—and fix anything rough until you are satisfied before handing back. Report the URL you checked and what you saw; flows that need the API or staging data are verified on staging after merge.

## Pull requests

- Never make a PR unless the developer explicitly asks you to do so.
- Conventional commit titles, plain language: `fix(core): short plain description`.
- Body: the problem in a sentence or two, then how you fixed it. In Verification, list your proof (including ephemeral repro output or captures); `Tests kept: none` is normal when a fix does not clear the keep bar. End with the model and harness that did the work.
- UI changes need before/after images; motion or timing needs a short video. Upload PR evidence to GitHub—never commit PR-only screenshots or assets.
- One request is one PR. Split only when asked. Outside contributions follow [CONTRIBUTING.md](CONTRIBUTING.md#one-problem).
- When babysitting: watch the PR with your forge tooling and end your turn. Do not poll or sleep. Verify each bot finding against the source, fix real ones, dismiss false positives with a written reason. Stay quiet when nothing is new; stop when bots are green on the latest commit.

## Documentation

Most code changes do not need an internal documentation change. Agents can read the code.

- `docs/internals/` is for architectural decisions and their reasons, constraints that span components, and implementation traps that are hard to discover from the source. Before adding a paragraph, ask what a maintainer would get wrong without it. If reading the relevant code answers the question, leave it out.
- Do not document every feature, enumerate fields, methods, constants, timeouts, or migration numbers, narrate control flow, maintain file catalogs, or append PR summaries. Anything that can drift will drift; types, tests, and code already record the implementation. The glossary defines shared vocabulary; it is not a feature index.
- A local reason the code can't show goes in a short nearby code comment. Use an internal doc when the reasoning crosses boundaries or needs context the code cannot carry well. Link to the relevant source instead of copying it.
- When a documented decision or constraint changes, rewrite or remove the affected text. Do not append another account of the new behavior. A new internal page needs a distinct, durable reason to exist.
- `docs/user/` helps users accomplish tasks in the shipped product's voice, without implementation details or contributor tooling. Focus on what a feature does, how to start, and anything unintuitive—not descriptions of buttons, layouts, or UI tweaks.
- `docs/operations/` holds maintainer setup, release, and debugging runbooks. Keep end-user server instructions in `docs/user/`.

## Plans and work artifacts

- Do not commit implementation plans, research notes, or agent scratch files (keep temporary material outside the worktree).
- Track active maintainer work in its GitHub issue or project item; external proposals belong in Ideas discussions. A merged PR is the implementation record.

## Where code lives

- `workers/`: Rust `workers-rs` backends (`api`, `ingest`, `mb`, `repair`, `stream`, `transcode`, `youtube`) and the JavaScript staging Tail alert Worker (`observability`). `api`, `ingest`, `mb`, `repair` and `transcode` are standalone crates with their own lockfiles; read the Worker's README first.
- `crates/`: shared Rust crates in the root workspace (`nntune-core`, `nntune-config`, `nntune-subsonic`, test fixtures and shims).
- `apps/web/`: the SvelteKit frontend (`adapter-cloudflare`); it talks only to `workers/api` through `src/lib/api/client.ts`.
- `e2e/`: the Playwright staging journey and its offline self-tests; read `e2e/README.md`.
- `migrations/`: Postgres migrations, ordered by `migrations/manifest.toml`.
- `containers/`: batch-only Containers (par2 repair, transcode, MusicBrainz import and genre jobs).
- `ci/`, `.github/scripts/`, `bin/`: deploy, admission, smoke and release tooling the workflows run, with their tests.
- `scripts/`: repository tools (account export, Cargo pool, staging helpers).
- `docs/`: ADRs (`docs/adr/`), the operations runbook (`docs/ops.md`, `docs/ops/`), security (`docs/security/`) and feature contracts.


### Internal docs by area

Read the matching doc before changing code in that area; code review enforces them.

| Area | Read first |
| ---- | ---------- |
| Architecture | [00_glossary.md](docs/internals/00_glossary.md), [01_architecture.md](docs/internals/01_architecture.md), [ADRs](docs/adr/README.md) |
| Security | [threat-model.md](docs/security/threat-model.md) |
| Operations and deploys | [ops.md](docs/ops.md) |
| Licences and clean room | [guardrails.md](docs/guardrails.md) |
| Testing | [15_testing.md](docs/internals/15_testing.md) |

## Taste

- Everything interactive stays serverless on Workers; Containers are for batch work only.
- Inferred types over annotations. `unwrap()` and `unsafe` are the enemy.
- Default to no comment. Write one only for a constraint, external quirk, or invariant the code can't show (1–4 lines max; reviewers enforce this).
- Security matters, but do not over-index on dev-mode or maintainer-only features. Read [SECURITY.md](SECURITY.md) before auditing or triaging reports.
- If a rule here fights the task in front of you, say so loudly and get a human sign-off before breaking it.
