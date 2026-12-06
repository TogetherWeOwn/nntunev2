# NNTune v2

Serverless music streaming on Cloudflare, from a shared curated catalogue.

Read the [roadmap](ROADMAP.md) for product direction, boundaries and conditional
future intentions. It is not a feature-availability or delivery-status tracker.

## Vision

Users do **not** bring a Usenet provider or NZBs. NNTune serves one shared,
admin-curated catalogue. The approved storage direction is a plain S3 client:
media comes from a configured S3-compatible provider, which owns storage-side
accounts, encryption, caching and repair ([ADR 0015](docs/adr/0015-standard-s3-storage-boundary.md)).
The existing NNTP implementation has not yet migrated. We provide search,
streaming and library management; there are no user provider accounts to
connect and no offline downloads.

## Plans

Usage-based plans, in the spirit of Claude Pro/Max style tiers (e.g. a base
plan plus 5x / 20x usage multipliers). Exact limits are set at launch; the
metering primitives below are built to support them from day one.

## Architecture

| Concern | Choice |
|---|---|
| Backend | **Rust** (`workers-rs` → `wasm32`) for backend Workers, including Durable Objects; the staging Tail alert Worker (`workers/observability`) is JavaScript |
| Shared core | `crates/nntune-core`: transitional NNTP re-export shim for [velmora](https://github.com/TogetherWeOwn/velmora), currently pinned by git `rev`. Remove the shim only after its last caller is gone; the approved target ([ADR 0015](docs/adr/0015-standard-s3-storage-boundary.md)) is a plain standard S3 client, not yet migrated |
| Frontend | **SvelteKit** on Cloudflare (`adapter-cloudflare`) |
| Relational data | **PlanetScale Postgres via Cloudflare Hyperdrive** for ALL relational data, including our own MusicBrainz mirror |
| Object cache | **R2** for audio / artwork cache |
| Ingest | **Queues + Workflows** |
| Config | **KV** |
| Usage enforcement (designed) | **Postgres** daily flow ledger and live cache-grant gauge; pool Durable Object leases for concurrency (`docs/adr/0009-stack.md:30`, pool semantics in `docs/adr/0004-plan-matrix.md`) |
| Observability | **Analytics Engine**, sampled telemetry only — never a billing/cap authority (`docs/adr/0009-stack.md:31`) |
| Batch only | **Containers** — par2 repair (everything interactive stays serverless); MusicBrainz import instead follows the [2026-11-07 no-Containers amendment](docs/adr/0007-mb-mirror.md#2026-11-07-amendment-retirement-and-conditional-bounded-replacement), with import/activation still gated |

This is the accepted design (`docs/adr/0009-stack.md:3`), not deployed
billing evidence: plan prices are launch proposals, not permission to
activate live billing (`docs/adr/0004-plan-matrix.md:12-13`). The decided
subscription mechanism lives in `docs/adr/0005-billing.md`; no vendor is
chosen or changed here.

```text
crates/nntune-core   # velmora engine re-export (NNTP, yEnc, NZB, decrypt, par2) + transcode (wasm32 + native)
workers/             # Rust workers-rs backends incl. Durable Objects
apps/web/            # SvelteKit frontend (adapter-cloudflare)
```

## Deploys

Deploys run in GitHub Actions; there is nothing to deploy from a laptop.
Pushing to `main` runs [`deploy.yml`](.github/workflows/deploy.yml), which
deploys staging (`staging-web`, `staging-api` and the other staging lanes) and
then runs the full Playwright journey against it. Production is a separate,
manually dispatched and environment-protected lane
([`deploy-production.yml`](.github/workflows/deploy-production.yml) and the
`production-*` workflows). The [operations runbook](docs/ops.md) has the
staging promotion checklist and the release order, and the
[release runbook](docs/operations/03_release.md) covers version tags.

## Secrets (never committed)

| Secret | Purpose |
|---|---|
| `CLOUDFLARE_API_TOKEN` | Cloudflare deploys (Workers, R2, KV, Queues) |
| `CLOUDFLARE_ACCOUNT_ID` | Cloudflare account scope (full value kept private by repo policy) |
| `PLANETSCALE_MIGRATOR_URL_STAGING` | Staging migrations to `nntunev2_staging` on the shared `main` cluster; production migrator remains deferred to its gated workflow |
| `STAGING_BASE_URL` | Staging host the E2E workflow targets; unset means the staging E2E jobs skip |
| `CF_ACCESS_CLIENT_ID` / `CF_ACCESS_CLIENT_SECRET` | Cloudflare Access service-token credentials the staging E2E workflow sends; required once `STAGING_BASE_URL` is set |
| `QA_AUTH_TOKEN` | Bearer for the staging-only E2E seams; see `e2e/README.md` |

The Access service-token resource ID is not a substitute for the two client
credentials. Keep the Access gate enabled; do not publish or rotate the shared
QA token. See the [runbook](docs/ops.md) for the current shared-cluster
topology, host-reported isolation, and launch deferrals.

`HYPERDRIVE_ID_STAGING`, `HYPERDRIVE_ID_PROD`, and `HYPERDRIVE_ID_MB` are
non-credential GitHub Actions **variables**, not database URLs or secrets.
Their IDs and the environment-specific resource inventory are in
[the operations runbook](docs/ops.md). Database credentials remain private.

No secret values live in this repo. `gitleaks` is a required credential-pattern
scan; secret scanning + push protection are enabled. These checks do not replace
review for personal data or the policy keeping the full account ID private.

## Security

See [SECURITY.md](SECURITY.md). Please report vulnerabilities privately via
GitHub's private vulnerability reporting.


## Documentation

- [Development](./docs/operations/00_development.md)
- [Operations runbook](./docs/ops.md)
- [Architecture decision records](./docs/adr/README.md)
- [Threat model](./docs/security/threat-model.md)

[All docs](./docs/README.md) has the full list.

## Contributing

We have limited review capacity. Small, focused fixes are the most likely to be merged. Features need an approved discussion first.

- Read [CONTRIBUTING.md](./CONTRIBUTING.md) before you report a bug or open a pull request.
- Put feature requests in [Ideas](https://github.com/TogetherWeOwn/nntunev2/discussions/categories/ideas).
- Build from source with the [development runbook](./docs/operations/00_development.md#first-checkout). The [architecture overview](./docs/internals/01_architecture.md) explains how it works.

## License

The source code in this repository is licensed under the [MIT License](./LICENSE).

## Trademarks and forks

The MIT license applies **only to the source code**. It does not grant any rights to TODO(owner): legal entity's trademarks, branding, or trade dress, including the **NNTune v2** name, wordmark, logos, and application icons.

If you fork, redistribute, or build on NNTune v2's source code:

- **Use your own branding.** Replace the NNTune v2 name, wordmark, logos, and application icons in any public fork, redistributed build, website, package, or app store listing.
- **Be explicitly clear that your project is unofficial.** Do not use the NNTune v2 name, wordmark, logo, or branding in your own projects without making it unmistakably clear that your project is unofficial and not affiliated with or endorsed by TODO(owner): legal entity

Using our name, wordmark, logo, or branding in a way that suggests official status or affiliation is trademark infringement and unlawful. **Any project indicating or implying that it is an official version of NNTune v2 when it is not will be pursued to the full extent of the law.**

See [TRADEMARK.md](./TRADEMARK.md) for the full trademark and branding policy.
