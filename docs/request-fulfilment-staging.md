# Sonari fulfilment staging

The five-minute cron runs only during the protected staging Kofra window.
It uses the shared feed lease, one concurrent source job and the full-album rule
when `REQUEST_FULFILMENT_FULL_ALBUM=true`. Requests must have the configured active
admin as their sole supporter. Production and paid-member fulfilment stay off.

Submit and follow requests on **Track requests** as the configured admin.
For a real Sonari staging run with authorized audio, set the repository
variable `REQUEST_FULFILMENT_SOURCE_AUDIO=true`.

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
