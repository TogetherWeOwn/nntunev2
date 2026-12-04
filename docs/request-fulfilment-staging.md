# Sonari fulfilment staging

The five-minute cron is off by default. It runs only in the protected
programmatic-ingest staging window with Kofra. The configured active admin's
requests use the shared feed lease, one concurrent source job and the existing
full-album rule when `REQUEST_FULFILMENT_FULL_ALBUM=true`.

1. Set up [programmatic ingest](programmatic-ingest-contract.md) for staging
   Kofra. Provision a cache-disabled `REQUEST_FULFILMENT_INGEST_DB_ID` for the
   dedicated `nntune_fulfilment_ingest` login. Its staging grants cover the
   programmatic writer, catalogue publisher and reference attachment, with
   the existing publication lock-only protections. It also inserts the
   ticket's `ingest_jobs` row and reads its live reference.
2. Seed one synthetic recording with a unique MusicBrainz position and one
   open request supported by the synthetic admin. Point the source secrets
   at a Sonari stub serving the approved CC0 tone. Set
   `REQUEST_FULFILMENT_OWNER_ID` and `REQUEST_FULFILMENT_INGEST_BEARER` to that
   admin and its scoped native ingest credential.
3. Set `REQUEST_FULFILMENT_STAGING_ENABLED=true` for the protected,
   pinned Window 3 arm dispatch. Record the deployed SHA, request ID, its
   `playable` state, the catalogue track's recording and release MBIDs and
   the exact retained Kofra winner. Confirm that a second tick leaves one
   source for that ticket. Disarm through the protected workflow.

Production activation needs an authenticated Sonari match and download probe
and owner-private catalogue custody under the protected release workflow.
Paid-member fulfilment stays off pending the owner's legal decision.
