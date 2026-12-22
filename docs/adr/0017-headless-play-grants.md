# ADR 0017: Headless play grants for `stream:read` keys

- **Status:** Accepted 2026-12-03, dormant. It takes effect only when the
  API Worker's `HEADLESS_PLAYBACK` var is switched on, which is held for
  staging acceptance (queue row 171g) and the Library cutover (#2616).
- **Amends:** The route map in
  [ADR 0010](0010-native-rest-credentials.md), which requires a new ADR to
  widen a scope.

Play grants are cost-bearing playback, so `stream:read` covers the play
lifecycle on `POST /v1/plays`, `POST /v1/plays/heartbeat` and
`POST /v1/plays/{play_id}/end` in the native grant flow (the
[playback lease guide](../playback-leases.md); the web player's
private-browser variant is separate). A headless client (any API client
without a browser) can then keep a lease alive by heartbeat up to each
play's fixed deadline and free it at once between tracks. `plays:write`
stays scoped to play events. Before this ADR the `/v1/plays` scope-map
entry named `plays:write`, but no bearer could mint a grant, so a key
minted for play events never gains playback authority: the owner must mint
a `stream:read` key. Keys already issued with `stream:read` gain grant
authority when the var is switched on, so switch-on is a reviewed release
step, not a routine config change.

This boundary takes effect with the API Worker's `HEADLESS_PLAYBACK` var,
which is off by default. While it is off, the earlier map applies: the
grant route checks `plays:write` but serves only a session cookie, the
heartbeat is denied to bearers, and the end route does not exist.

On these three routes a valid in-scope bearer is the only auth mode. The
handler reads no cookie, Origin or session binding, and runs the same
subscription, monthly-hour, concurrency, lease and account-deletion gates
as a session caller for the key's own account, plus a per-key playback
request budget across every source IP. A valid bearer with the
wrong scope receives 403 before dispatch. Invalid, revoked, expired or
unknown presented bearers receive the uniform plain 404 before dispatch,
even alongside a valid session cookie and Origin: cookies never rescue an
invalid bearer. With no bearer presented, the session issuance,
heartbeat, end, entitlement and lease rules apply with the exact-Origin
pin.

A key's play needs the track in its account's own library, as private
listening already does. For a service account (an internal, non-billable
`service_accounts` plan row), that library is the private-library tracks
the owner admitted to the account. Its plays get a private-storage grant
for one fixed track window, in up to the plan's concurrent streams (the
[service account rules](../playback-leases.md#service-accounts-private-library)),
or the track an open live request of the account is still downloading (a live
grant, read from the music source through the API Worker). Every renewal that names a `play_id` is strict:
one whose play is no longer live gets 409 and never starts a new play.

The native client contract is in [Playback leases](../playback-leases.md).
