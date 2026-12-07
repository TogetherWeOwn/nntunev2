"""Rehearse the protected admission transaction on CI's 0073 scratch database."""

import json
import os
from pathlib import Path
import time
import unittest
from unittest.mock import patch

from apply_migration import ApplyError, psql
import production_music_fixture as fixture


ROOT = Path(__file__).resolve().parents[2]


def uid(number):
    return f"71800000-0000-4000-8000-{number:012d}"


ENVIRONMENT, LIBRARY, CONFIG, ROOT_VERSION, OWNER_LIBRARY, RELEASE = map(uid, range(1, 7))
OWNER = "music-fixture-owner"
BOT = "music-fixture-bot"
OTHER_MEMBER = "music-fixture-other-member"


def seed_publication(connection, index, digest, job=None):
    track, recording, obj, generation, mapping = map(uid, range(10 * index, 10 * index + 5))
    job = job or f"music-p1-{recording}"
    version = f"fixture+{index}/="
    psql(connection, f"""
        INSERT INTO public.ingest_jobs (id, user_id, idempotency_key, accepted_at, status)
        VALUES ('{job}', '{OWNER}', '{job}', 10, 'done');
        INSERT INTO public.tracks (id, release_id, medium_no, track_no, mbid, title)
        VALUES ('{track}', '{RELEASE}', 1, {index}, '{recording}', 'Synthetic tone');
        INSERT INTO public.storage_object_intents
        VALUES ('{obj}', '{generation}', '{ENVIRONMENT}', '{LIBRARY}', '{CONFIG}',
            65537, 65617, decode(repeat('ab', 48), 'hex'));
        INSERT INTO public.storage_object_envelope_intents
        SELECT object_id, '{ROOT_VERSION}', decode('4e4e544d454430310002', 'hex')
            || uuid_send('{ROOT_VERSION}') || uuid_send(environment_id) || uuid_send(library_id)
            || uuid_send(object_id) || uuid_send(generation_id) || uuid_send(provider_configuration_version_id)
            || int8send(plaintext_bytes) || int8send(envelope_bytes) || header_tag
            || decode(repeat('00', 12) || repeat('cd', 48), 'hex')
        FROM public.storage_object_intents WHERE object_id = '{obj}';
        INSERT INTO public.storage_plaintext_digest_claim_intents
        VALUES ('{obj}', '{ENVIRONMENT}', '{LIBRARY}', 65537, decode('{digest}', 'hex'));
        INSERT INTO public.storage_digest_map_intents (map_id, object_id, environment_id, library_id, plaintext_bytes)
        VALUES ('{mapping}', '{obj}', '{ENVIRONMENT}', '{LIBRARY}', 65537);
        INSERT INTO public.storage_digest_map_page_intents (map_id, chunk_count, page_index, expected_hash)
        VALUES ('{mapping}', 2, 0, decode(repeat('ab', 32), 'hex'));
        INSERT INTO public.storage_digest_inventory_intents
        VALUES ('{mapping}', '{version}', ARRAY['fixture-page']);
        INSERT INTO public.storage_validated_digest_winners
            (object_id, environment_id, library_id, plaintext_bytes, plaintext_sha256, root_version_id, retain_until)
        VALUES ('{obj}', '{ENVIRONMENT}', '{LIBRARY}', 65537, decode('{digest}', 'hex'), '{ROOT_VERSION}',
            clock_timestamp() + interval '1 day');
        INSERT INTO public.storage_validated_digest_references VALUES ('{ENVIRONMENT}', '{LIBRARY}', '{track}', '{obj}');
        INSERT INTO public.storage_s3_locator_intents (object_id, root_version_id, s3_bucket, s3_key, s3_version_id)
        VALUES ('{obj}', '{ROOT_VERSION}', 'nntune-prod',
            'media/{obj.replace("-", "")}/{generation.replace("-", "")}', '{version}');
        INSERT INTO public.catalogue_s3_sources (track_id, source_job_id, accepted_seq, object_id)
        SELECT '{track}', id, accepted_seq, '{obj}' FROM public.ingest_jobs WHERE id = '{job}';
        """)
    return {"track": track, "recording": recording, "object": obj, "media_version": version}


class ProductionMusicFixture(unittest.TestCase):
    connection = {
        "PATH": os.environ["PATH"], "PGHOSTADDR": "127.0.0.1", "PGPORT": "5432",
        "PGDATABASE": fixture.DATABASE, "PGUSER": "postgres", "PGPASSWORD": "ci-throwaway",
        "PGSSLMODE": "disable", "PGCONNECT_TIMEOUT": "5",
    }

    def test_exact_published_pair_admits_atomically_and_replays(self):
        db = self.connection
        invite = int(psql(db, f"""
            INSERT INTO public.storage_environments VALUES ('{ENVIRONMENT}');
            INSERT INTO public.users (id, role, email, invite_code_hash, created_at)
            VALUES ('{OWNER}', 'admin', 'owner@example.invalid', NULL, 1),
                   ('{BOT}', 'member', 'bot@example.invalid', repeat('a', 64), 1),
                   ('{OTHER_MEMBER}', 'member', 'other@example.invalid', NULL, 1);
            INSERT INTO public.storage_library_namespaces VALUES ('{OWNER_LIBRARY}', '{ENVIRONMENT}', '{OWNER}');
            INSERT INTO public.invite_codes
                (code_hash, used, created_at, issued_by, kind, email, expires_at, redeemed_by, redeemed_at)
            VALUES (repeat('a', 64), true, 1, '{OWNER}', 'admin', 'bot@example.invalid', 500, '{BOT}', 10)
            RETURNING id;"""))
        env = {
            "PHASE": "music-fixture-scope",
            "PRODUCTION_DATABASE_OID": psql(db, "SELECT oid FROM pg_database WHERE datname=current_database();").strip(),
            "PRIVATE_PLAYBACK_PRODUCTION_ENVIRONMENT": ENVIRONMENT,
            "PRIVATE_PLAYBACK_PRODUCTION_LIBRARY": LIBRARY,
            "PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION": CONFIG,
            "PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION": ROOT_VERSION,
        }
        receipt = {"phase": "app-migrate"}
        target = (ROOT, receipt, "", db, int(time.time()) + 600)
        with patch.object(fixture, "successor_target", return_value=target), \
                patch.object(fixture, "ledger_prefix") as ledger:
            with self.assertRaisesRegex(ValueError, "not for this music fixture phase"):
                fixture.apply(ROOT, env)
            receipt["phase"] = env["PHASE"]
            with self.assertRaisesRegex(ValueError, "admission secret must be absent"):
                fixture.apply(ROOT, env | {"PRODUCTION_MUSIC_P1_ADMISSION": "{}"})
            fixture.apply(ROOT, env)
            fixture.apply(ROOT, env)
            self.assertEqual(psql(db, "SELECT count(*) FROM public.storage_library_namespaces "
                                  f"WHERE environment_id = '{ENVIRONMENT}' AND owner_id IS NULL;").strip(), "1")
            tracks = {
                name: seed_publication(db, index, digest)
                for index, (name, digest) in enumerate(fixture.TONES.items(), start=1)
            }
            plan = {"issuer": OWNER, "recipient": BOT, "invite_id": invite, "tracks": tracks}
            env["PHASE"] = "music-fixture-admit"
            with self.assertRaisesRegex(ValueError, "not for this music fixture phase"):
                fixture.apply(ROOT, env)
            receipt["phase"] = env["PHASE"]
            cohort = {"owner_user_id": OWNER, "invite_ids": [], "expires_at": int(time.time()) + 600,
                      "library_scope": {"environment_id": ENVIRONMENT, "library_id": LIBRARY}}
            env["PRODUCTION_MUSIC_P1_ADMISSION"] = json.dumps(plan)
            env["PRODUCTION_PRIVATE_LISTENING_COHORT"] = json.dumps(cohort)
            with self.assertRaisesRegex(ValueError, "cohort does not admit"):
                fixture.apply(ROOT, env)
            cohort["invite_ids"] = [invite]
            env["PRODUCTION_PRIVATE_LISTENING_COHORT"] = json.dumps(cohort)
            ledger.side_effect = ValueError("Migration ledger incomplete")
            with self.assertRaisesRegex(ValueError, "Migration ledger incomplete"):
                fixture.apply(ROOT, env)
            ledger.assert_called_with(ROOT, db, psql, complete=True)
            ledger.side_effect = None
            second = tracks["tone-b.flac"]
            wrong_version = {**tracks, "tone-b.flac": {**second, "media_version": "incorrect"}}
            for label, overrides in (
                ("provider version", {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps({**plan, "tracks": wrong_version})}),
                ("provider configuration", {"PRIVATE_PLAYBACK_PRODUCTION_S3_CONFIGURATION": uid(90)}),
                ("root version", {"PRIVATE_PLAYBACK_PRODUCTION_ROOT_VERSION": uid(91)}),
                ("issuer", {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps({**plan, "issuer": OTHER_MEMBER}),
                            "PRODUCTION_PRIVATE_LISTENING_COHORT": json.dumps({**cohort, "owner_user_id": OTHER_MEMBER})}),
            ):
                with self.subTest(label):
                    with self.assertRaises(ApplyError):
                        fixture.apply(ROOT, env | overrides)
                    self.assertEqual(psql(db, "SELECT count(*) FROM public.private_library_admissions;").strip(), "0")
                    self.assertEqual(psql(db, "SELECT count(*) FROM public.service_accounts;").strip(), "0")
            psql(db, "UPDATE public.catalogue_s3_sources SET accepted_seq = accepted_seq + 1 "
                     f"WHERE track_id = '{second['track']}';")
            with self.assertRaises(ApplyError):
                fixture.apply(ROOT, env)
            self.assertEqual(psql(db, "SELECT count(*) FROM public.private_library_admissions;").strip(), "0")
            psql(db, "UPDATE public.catalogue_s3_sources SET accepted_seq = accepted_seq - 1 "
                     f"WHERE track_id = '{second['track']}';")
            fixture.apply(ROOT, env)
            fixture.apply(ROOT, env)
            self.assertEqual(psql(db, f"SELECT count(*) FROM public.private_library_admissions WHERE recipient_id = '{BOT}';").strip(), "2")
            self.assertEqual(psql(db, f"SELECT max_concurrent_streams FROM public.service_accounts WHERE user_id = '{BOT}';").strip(), "3")
            job = f"fulfilment-{uid(99)}"
            published = seed_publication(db, 3, "ef" * 32, job=job)
            library = {"issuer": OWNER, "recipient": BOT, "invite_id": invite, "library_tracks": [published["track"]]}
            quarantined = seed_publication(db, 4, "cd" * 32, job=f"fulfilment-{uid(97)}")
            psql(db, f"UPDATE public.storage_validated_digest_winners SET quarantined = true WHERE object_id = '{quarantined['object']}';")
            for label, tracks in (("unpublished", [uid(98)]), ("mixed", [published["track"], uid(98)]),
                                  ("quarantined", [quarantined["track"]]), ("duplicate", [published["track"]] * 2),
                                  ("empty", []), ("not uuid", ["track"])):
                with self.subTest(label):
                    with self.assertRaises((ApplyError, ValueError)):
                        fixture.apply(ROOT, env | {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps({**library, "library_tracks": tracks})})
            for column, refused, restored in (("status", "failed", "done"), ("user_id", OTHER_MEMBER, OWNER)):
                with self.subTest(column):
                    psql(db, f"UPDATE public.ingest_jobs SET {column} = '{refused}' WHERE id = '{job}';")
                    with self.assertRaises(ApplyError):
                        fixture.apply(ROOT, env | {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps(library)})
                    psql(db, f"UPDATE public.ingest_jobs SET {column} = '{restored}' WHERE id = '{job}';")
            self.assertEqual(psql(db, "SELECT count(*) FROM public.private_library_admissions;").strip(), "2")
            fixture.apply(ROOT, env | {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps(library)})
            fixture.apply(ROOT, env | {"PRODUCTION_MUSIC_P1_ADMISSION": json.dumps(library)})
            self.assertEqual(psql(db, "SELECT count(*) FROM public.private_library_admissions "
                                  f"WHERE recipient_id = '{BOT}' AND track_id = '{published['track']}';").strip(), "1")
            self.assertEqual(psql(db, "SELECT count(*) FROM public.private_library_admissions;").strip(), "3")


if __name__ == "__main__":
    if os.environ.get("GITHUB_ACTIONS") != "true" or os.environ.get("RUNNER_ENVIRONMENT") != "github-hosted":
        raise SystemExit("Requires the disposable GitHub-hosted PostgreSQL service")
    unittest.main()
