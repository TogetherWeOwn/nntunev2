# Architecture

NNTune v2 is serverless music streaming on Cloudflare from one shared,
admin-curated catalogue. The durable decisions live in the
[architecture decision records](../adr/README.md); read the ADR for an area
before changing it. The [README](../../README.md#architecture) has the stack
table.

## Boundaries

- **Backends** are Rust `workers-rs` Workers compiled to `wasm32`, including
  Durable Objects ([ADR 0009](../adr/0009-stack.md)). Only batch work (par2
  repair) runs in Containers; everything interactive stays serverless.
- **The web app talks only to `workers/api`** through its typed client
  (`apps/web/src/lib/api/client.ts`), never directly to NNTP providers,
  Hyperdrive, R2 or KV.
- **Relational data** is PlanetScale Postgres via Hyperdrive, including the
  MusicBrainz mirror ([ADR 0007](../adr/0007-mb-mirror.md)). Migrations are
  ordered by `migrations/manifest.toml`; a renamed migration keeps its bytes
  and records `renamed_from`.
- **Storage** moves to a plain standard S3 client
  ([ADR 0015](../adr/0015-standard-s3-storage-boundary.md)); `crates/nntune-core`
  is a transitional NNTP shim over velmora until its last caller is gone.
- **Usage and billing**: Postgres flow ledgers and Durable Object leases are
  the authority; Analytics Engine telemetry never is
  ([ADR 0004](../adr/0004-plan-matrix.md), [ADR 0005](../adr/0005-billing.md)).
- **Deployed build identity** is `GET /api/build` returning the baked commit
  SHA ([ADR 0011](../adr/0011-deployed-build-identity.md)); `/api/health`
  never proves which build serves.

## Trust boundaries

The [threat model](../security/threat-model.md) covers the credential vault,
accounts and sessions, signed stream grants, backend pool isolation and
public-repo hygiene. Clean-room, YouTube and MetaBrainz licence rules are in
[guardrails](../guardrails.md).
