"""Playable test songs, and the accounts that play them, for PR preview sites.

The two songs are the CC0 test tones in fixtures/synthetic-flac/private-staging. Every row here is invented. The
storage rows describe objects that do not exist: test_site_app.mjs serves the tones from the site's own bucket in
place of the Stream Worker. Nothing here runs outside a preview.
"""

import json
import secrets
import uuid
from pathlib import Path
from typing import TypedDict

from json_boundary import decode_json, expect_object, require_int, require_list, require_str

from site_catalogue import NAMESPACE, duration_ms, edition_ids, mbid, title

MANIFEST = Path('fixtures/synthetic-flac/private-staging/manifest.json')
GROUP = 'test-tones'
# Each signs in with its address and the code from POST /api/test-codes. The bot makes its own key.
OWNER, LISTENER, BOT = 'preview-owner', 'preview-listener', 'preview-bot'
# The smoke test and the browser proof play as members of their own. A song that one of them has just started takes no place
# from the other, nor from a person or a bot that uses the site while a new push deploys.
SMOKE, WALK, SMOKE_BOT = 'preview-smoke', 'preview-walk', 'preview-smoke-bot'
BOTS = (BOT, SMOKE_BOT)
INVITES = {LISTENER: 990001, BOT: 990002, SMOKE: 990003, WALK: 990004, SMOKE_BOT: 990005}
ACCOUNTS = (OWNER, *INVITES)
CHECK_PLAN = 'pro'
BUCKET = 'preview-tones'
UNTIL = 4102444800  # 2100-01-01


def storage_id(*parts):
    """A stable id in the version-4 shape that the storage tables demand."""
    return str(uuid.UUID(bytes=uuid.uuid5(NAMESPACE, ':'.join(('storage', *parts))).bytes, version=4))


ENVIRONMENT, LIBRARY, PROVIDER, ROOT = (storage_id(name) for name in ('environment', 'library', 'provider', 'root'))


def email(user):
    return f'{user}@example.test'


class Tone(TypedDict):
    file: str
    sha256: str
    bytes: int


def songs() -> list[tuple[str, Tone]]:
    """(recording key, fixture manifest entry) of each tone, in album order."""
    entries = require_list(expect_object(decode_json(MANIFEST.read_bytes())), 'tracks')
    tones: list[tuple[str, Tone]] = []
    for value in entries:
        entry = expect_object(value)
        name = require_str(entry, 'file')
        tones.append((Path(name).stem, Tone(file=name, sha256=require_str(entry, 'sha256'),
                                           bytes=require_int(entry, 'bytes'))))
    return tones


def track_id(recording: str) -> str:
    return mbid('track', recording)


def app_vars():
    return {
        # Without it the web app has no player, as on a site whose Stream Worker is off.
        'PUBLIC_BROWSER_PLAYBACK': '1',
        'TEST_PLAYERS': json.dumps(ACCOUNTS),
        # What a grant names as its audio, and the object that holds it.
        'TEST_TONES': json.dumps({entry['sha256']: entry['file'] for _, entry in songs()}),
    }


def playback_settings():
    """What the API of these accounts has on top of the site's own settings, with new random secrets."""
    cohort = {'owner_user_id': OWNER, 'invite_ids': list(INVITES.values()), 'expires_at': UNTIL,
              'library_scope': {'environment_id': ENVIRONMENT, 'library_id': LIBRARY}}
    return {
        'PRIVATE_LISTENING_COHORT': json.dumps(cohort), 'HEADLESS_PLAYBACK': 'true', 'NATIVE_REST_PEPPER_VERSION': '1',
        'PRIVATE_PLAYBACK_ENABLED': 'true', 'PRIVATE_PLAYBACK_ENVIRONMENT': ENVIRONMENT,
        'PRIVATE_PLAYBACK_LIBRARY': LIBRARY, 'PRIVATE_PLAYBACK_S3_CONFIGURATION': PROVIDER,
        'PRIVATE_PLAYBACK_ROOT_VERSION': ROOT, 'PRIVATE_PLAYBACK_S3_BUCKET': BUCKET,
        **{name: secrets.token_urlsafe(32) for name in (
            'PLAY_GRANT_SECRET', 'PRIVATE_PLAYBACK_CUSTODY_SECRET', 'NATIVE_REST_PEPPER_BASE64')},
        # Opens nothing: a preview has no encrypted music.
        'PRIVATE_PLAYBACK_ROOT_KEY': secrets.token_hex(32),
    }


# The three relations that migration 0073 creates in production only, as far as playback reads them.
PUBLICATION = """
CREATE TABLE IF NOT EXISTS public.storage_s3_locator_intents (
    object_id UUID PRIMARY KEY, root_version_id UUID NOT NULL, s3_bucket TEXT COLLATE "C" NOT NULL,
    s3_key TEXT COLLATE "C" NOT NULL, s3_version_id TEXT COLLATE "C", s3_etag TEXT COLLATE "C");
CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (
    track_id UUID PRIMARY KEY REFERENCES public.tracks (id), source_job_id TEXT, accepted_seq BIGINT NOT NULL,
    object_id UUID NOT NULL REFERENCES public.storage_s3_locator_intents (object_id));
CREATE TABLE IF NOT EXISTS public.private_library_admissions (
    invite_id BIGINT NOT NULL REFERENCES public.invite_codes (id) ON DELETE CASCADE,
    recipient_id TEXT NOT NULL REFERENCES public.users (id) ON DELETE CASCADE,
    track_id UUID NOT NULL REFERENCES public.tracks (id), accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL,
    PRIMARY KEY (invite_id, track_id));
"""


def insert(table, **row):
    """One row, each value an SQL expression. A replay changes nothing."""
    return f"INSERT INTO public.{table} ({', '.join(row)}) VALUES ({', '.join(map(str, row.values()))}) ON CONFLICT DO NOTHING;"


def playback_sql(runtime):
    """The accounts and songs as one transaction body, for a new site or a reused one."""
    out = [PUBLICATION, 'GRANT SELECT ON public.storage_s3_locator_intents, public.catalogue_s3_sources, '
                        f'public.private_library_admissions TO "{runtime}";']
    for user in ACCOUNTS:
        invite = INVITES.get(user)
        out.append(insert('users', id=f"'{user}'", email=f"'{email(user)}'", created_at=1,
                          role="'member'" if invite else "'admin'",
                          invite_code_hash=f"'{user}-invite'" if invite else 'NULL',
                          # Sign-in admits only a member who finished signing up. This stands for that.
                          legacy_vault_established='TRUE'))
        if invite:
            out.append(insert('invite_codes', id=invite, code_hash=f"'{user}-invite'", used='TRUE', created_at=1,
                              issued_by=f"'{OWNER}'", kind="'admin'", email=f"'{email(user)}'", expires_at=UNTIL,
                              redeemed_by=f"'{user}'", redeemed_at=2))
        if user in BOTS:
            out.append(insert('service_accounts', user_id=f"'{user}'", created_at=1))
        else:
            plan = CHECK_PLAN if user in (SMOKE, WALK) else 'plus'
            out.append(insert('subscriptions', user_id=f"'{user}'", stripe_subscription_id=f"'{user}'",
                              stripe_customer_id=f"'{user}'", stripe_subscription_item_id=f"'{user}'",
                              stripe_price_id="'preview'", plan_id=f"'{plan}'", status="'active'",
                              paid_through_at=f'to_timestamp({UNTIL})'))
    # Reused sites already have these subscriptions on Plus. Never move a tester's subscription.
    out.append(f"""UPDATE public.subscriptions SET plan_id = '{CHECK_PLAN}'
        WHERE user_id IN ('{SMOKE}', '{WALK}') AND stripe_subscription_id = user_id
          AND stripe_price_id = 'preview' AND plan_id = 'plus';""")
    out.append(insert('storage_environments', id=f"'{ENVIRONMENT}'"))
    out.append(insert('storage_library_namespaces', id=f"'{LIBRARY}'", environment_id=f"'{ENVIRONMENT}'"))
    release = edition_ids(GROUP)[0]
    for position, (recording, entry) in enumerate(songs(), start=1):
        out.extend(published(recording, entry, release, position))
    return '\n'.join(out) + '\n'


def published(recording, entry, release, position):
    """The rows that make one song playable, as an accepted upload leaves them."""
    size, digest = entry['bytes'], f"decode('{entry['sha256']}', 'hex')"
    track, obj, generation, map_ = track_id(recording), *(storage_id(kind, recording) for kind in ('object', 'generation', 'map'))
    ids = {'environment_id': f"'{ENVIRONMENT}'", 'library_id': f"'{LIBRARY}'"}
    envelope = size + 48 + 16 * -(-size // 65536)
    yield insert('tracks', id=f"'{track}'", mbid=f"'{mbid('recording', recording)}'", release_id=f"'{release}'",
                 title=f"'{title(recording)}'", medium_no=1, track_no=position, duration_ms=duration_ms(recording))
    yield insert('storage_object_intents', object_id=f"'{obj}'", generation_id=f"'{generation}'", **ids,
                 provider_configuration_version_id=f"'{PROVIDER}'", plaintext_bytes=size, envelope_bytes=envelope,
                 header_tag="decode(repeat('00', 48), 'hex')")
    yield insert('storage_digest_map_intents', map_id=f"'{map_}'", object_id=f"'{obj}'", **ids, plaintext_bytes=size)
    yield insert('storage_digest_map_page_intents', map_id=f"'{map_}'", chunk_count=-(-size // 65536), page_index=0,
                 expected_hash="decode(repeat('00', 32), 'hex')")
    yield insert('storage_digest_inventory_intents', map_id=f"'{map_}'", media_version="'v1'", page_versions="ARRAY['p1']")
    yield insert('storage_plaintext_digest_claim_intents', object_id=f"'{obj}'", **ids, plaintext_bytes=size,
                 plaintext_sha256=digest)
    # The table checks this record's prefix against the row above. The key material after it is all zeros.
    record = "decode('4e4e544d454430310002', 'hex')" + ''.join(
        f" || uuid_send('{id_}')" for id_ in (ROOT, ENVIRONMENT, LIBRARY, obj, generation, PROVIDER)
    ) + f" || int8send({size}) || int8send({envelope}) || decode(repeat('00', 108), 'hex')"
    yield insert('storage_object_envelope_intents', object_id=f"'{obj}'", root_version_id=f"'{ROOT}'", wrapped_record=record)
    yield insert('storage_validated_digest_winners', object_id=f"'{obj}'", **ids, plaintext_bytes=size,
                 plaintext_sha256=digest, root_version_id=f"'{ROOT}'", retain_until=f'to_timestamp({UNTIL})')
    yield insert('storage_validated_digest_references', **ids, reference_id=f"'{track}'", object_id=f"'{obj}'")
    key = f"media/{uuid.UUID(obj).hex}/{uuid.UUID(generation).hex}"
    yield insert('storage_s3_locator_intents', object_id=f"'{obj}'", root_version_id=f"'{ROOT}'", s3_bucket=f"'{BUCKET}'",
                 s3_key=f"'{key}'", s3_version_id="'v1'")
    yield insert('catalogue_s3_sources', track_id=f"'{track}'", accepted_seq=1, object_id=f"'{obj}'")
    for user, invite in INVITES.items():
        yield insert('private_library_admissions', invite_id=invite, recipient_id=f"'{user}'", track_id=f"'{track}'",
                     accepted_seq=1, object_id=f"'{obj}'")
