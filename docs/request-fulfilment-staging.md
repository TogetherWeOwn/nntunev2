# Sonari fulfilment staging

The five-minute cron runs only during the protected staging Kofra window.
It uses the shared feed lease, one concurrent source job and the full-album rule
when `REQUEST_FULFILMENT_FULL_ALBUM=true`. Requests must have the configured active
admin as their sole supporter, unless `REQUEST_FULFILMENT_PAID_MEMBERS=true` admits
every supporter's requests, most requesters first, within the key's cap
([ADR 0018](adr/0018-paid-member-request-fair-share.md)). Production stays off.
Turn the paid switch on only once member admission is on `main`. Before
turning it off, let member jobs finish: the owner-only cron cannot see them,
so a member job still holding a source slot would stall the owner's queue.

Use **Track requests** to submit, follow and retry requests as the configured admin.
For authorized Sonari audio in staging, set `REQUEST_FULFILMENT_SOURCE_AUDIO=true`.
To prove the signed completion path, configure the exact HTTPS staging receiver
at `/v1/internal/request-fulfilment/source-callback` on the Sonari service key's
allowlist. Store the receiver URL and its separate signing key as a JSON object
with `url` and `signing_key` fields in the staging `MUSIC_SOURCE_CALLBACK`
Environment secret. The receiver can make the owner's job due, and the next
tick reads the authoritative job state from Sonari before ingesting. If the
callback setting is invalid, the Worker logs a fixed error code and keeps
polling. A notice that arrives before the source job ID is saved or races a
status check can also fall back to the normal poll. Record the Sonari delivery
and the matching accepted job ID from the Worker log.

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
