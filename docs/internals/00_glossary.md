# Glossary

- **Catalogue**: the one shared, admin-curated music library every user streams from. Users never bring their own provider or NZBs.
- **Pool**: the service-owned backend provider accounts and the Durable Object leases that bound their concurrency ([ADR 0014](../adr/0014-backend-provider-pool.md)).
- **Grant**: a signed, short-lived permission to stream or play (stream grants, headless play grants).
- **Staging hold**: the candidate SHA pinned in `RELEASE_STAGING_HOLD_SHA` while it is qualified on staging for production.
- **Promotion**: deploying a staging-qualified SHA to production through `deploy-production`.
- **Build identity**: the commit SHA a deployment serves at `GET /api/build`.
