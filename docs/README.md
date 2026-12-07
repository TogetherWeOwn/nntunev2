# NNTune v2 docs

## Using NNTune

- [User guide](./user/README.md)
- [FAQ](./user/faq.md)

## Product and operations

- [Architecture decision records](./adr/README.md)
- [Operations runbook](./ops.md)
- [Threat model](./security/threat-model.md)
- [Clean-room, YouTube and MetaBrainz guardrails](./guardrails.md)
- [API errors](./api-errors.md)

---

## Working on NNTune v2

Start with the [development runbook](./operations/00_development.md),
[contribution policy](../CONTRIBUTING.md), and [trademark policy](../TRADEMARK.md).

Internal docs preserve architectural decisions, trust boundaries, conventions, and cross-cutting
traps that the source alone does not explain. Most code changes do not need an internal
documentation update. Follow the [documentation rules](../AGENTS.md#documentation) before adding
anything.

### Internals (in reading order)

- [00 · Glossary](./internals/00_glossary.md)
- [01 · Architecture](./internals/01_architecture.md)
- [15 · Testing](./internals/15_testing.md)
- [17 · Scripts](./internals/17_scripts.md)

### Runbooks

- [00 · Development and local builds](./operations/00_development.md)
- [03 · Release](./operations/03_release.md)
- [Operations runbook (Cloudflare, PlanetScale, staging and production)](./ops.md)
