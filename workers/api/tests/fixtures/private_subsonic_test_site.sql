-- Seed the disposable Subsonic lane with real sealer outputs and one private listener.
INSERT INTO public.users (id,email,created_at,role) VALUES
  (:'issuer',(:'issuer' || '@example.test'),1,'admin'),
  (:'listener',(:'listener' || '@example.test'),1,'member');
INSERT INTO public.invite_codes (id,code_hash,used,created_at,issued_by,email,expires_at,redeemed_by,redeemed_at)
VALUES (:'invite',(:'job' || '-code-hash'),true,1,:'issuer',(:'listener' || '@example.test'),20,:'listener',2);
INSERT INTO public.ingest_jobs (id,user_id,idempotency_key,accepted_at,status)
VALUES (:'job',:'issuer',:'job',1,'done');
INSERT INTO public.tracks (id,release_id,title,medium_no,track_no)
VALUES (:'track',:'release',:'title',1,1);

INSERT INTO public.storage_environments VALUES (:'env');
INSERT INTO public.storage_library_namespaces VALUES (:'lib', :'env', NULL);
INSERT INTO public.storage_object_intents VALUES
  (:'object', :'generation', :'env', :'lib', :'config', 177175, 177271, decode(:'header', 'hex'));
INSERT INTO public.storage_plaintext_digest_claim_intents VALUES
  (:'object', :'env', :'lib', 177175, decode('c935d3368a1f2f22ca87b8ccfa6b9facae070e6e07be1e16abff513835a5f259', 'hex'));
INSERT INTO public.storage_digest_map_intents (map_id,object_id,environment_id,library_id,plaintext_bytes)
VALUES (:'map', :'object', :'env', :'lib', 177175);
INSERT INTO public.storage_digest_map_page_intents (map_id,chunk_count,page_index,expected_hash)
VALUES (:'map', 3, 0, decode(:'hash', 'hex'));
INSERT INTO public.storage_digest_inventory_intents VALUES (:'map', :'media_version', ARRAY[:'page_version']);
INSERT INTO public.storage_object_envelope_intents
SELECT object_id, :'root'::uuid, decode(:'record', 'hex')
FROM public.storage_object_intents WHERE object_id = :'object';
INSERT INTO public.storage_validated_digest_winners
    (object_id,environment_id,library_id,plaintext_bytes,plaintext_sha256,root_version_id,retain_until)
SELECT object_id,environment_id,library_id,plaintext_bytes,plaintext_sha256,:'root',clock_timestamp() + interval '1 hour'
FROM public.storage_plaintext_digest_claim_intents WHERE object_id = :'object';
INSERT INTO public.storage_s3_locator_intents (object_id,root_version_id,s3_bucket,s3_key,s3_version_id)
VALUES (:'object', :'root', :'bucket', :'media_key', :'media_version');
INSERT INTO public.ingest_session_reservations
  (id,library_id,principal_id,idempotency_key,fingerprint,absolute_deadline,idle_deadline,terminal_reason,
   terminal_at,completed_map_id,multipart_object_id,multipart_bucket)
VALUES (:'session', :'lib', :'issuer', :'job', decode(repeat('01', 32), 'hex'),
        statement_timestamp(), statement_timestamp(), 'completed', statement_timestamp(), :'map', :'object', :'bucket');
INSERT INTO public.catalogue_s3_sources
SELECT :'track', id, accepted_seq, :'object' FROM public.ingest_jobs WHERE id = :'job';
INSERT INTO public.private_library_admissions
SELECT :'invite', :'listener', track_id, accepted_seq, object_id
FROM public.catalogue_s3_sources WHERE track_id = :'track';
INSERT INTO public.storage_validated_digest_references VALUES (:'env', :'lib', :'track', :'object');

UPDATE public.users SET invite_code_hash = (SELECT code_hash FROM public.invite_codes WHERE id = :'invite')
 WHERE id = :'listener';
INSERT INTO public.sessions (id,user_id,created_at,expires_at) VALUES (:'sid',:'listener',:'start',:'expires');
CREATE TABLE public.mb_release (mbid uuid PRIMARY KEY, title text NOT NULL, release_type text,
    year smallint, release_group_mbid uuid, artist_mbid uuid);
CREATE TABLE public.mb_artist (mbid uuid PRIMARY KEY, name text NOT NULL);
INSERT INTO public.mb_release (mbid, title) VALUES (:'release', :'title');
