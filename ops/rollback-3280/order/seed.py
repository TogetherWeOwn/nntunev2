#!/usr/bin/env python3
"""seed.py > seed.sql   Made-up accounts and catalogue: members pl-a and pl-b, and an owner. Artists 2 to 13 have four songs each. Songs 1 and 2 were played, so they fill a Daylist: pl-a played artists 2 to 9, pl-b 6 to 13."""
def uid(kind,n): return f'5eea{kind:04x}-0000-4000-8000-{n:012x}'
ART,GRP,REL,REC,TRK,OBJ,GEN,MAP,SCOPE=1,2,3,4,5,6,7,8,9
def publish(n,rec,rel,disc,pos,seq):
    t,o,g,m=uid(TRK,n),uid(OBJ,n),uid(GEN,n),uid(MAP,n); env,lib,prov,root=(uid(SCOPE,i) for i in (1,2,3,4))
    return f"""INSERT INTO tracks (id,mbid,release_id,title,medium_no,track_no,duration_ms) VALUES ('{t}','{uid(REC,rec)}','{uid(REL,rel)}','Song {rec}',{disc},{pos},180000);
INSERT INTO storage_object_intents (object_id,generation_id,environment_id,library_id,provider_configuration_version_id,plaintext_bytes,envelope_bytes,header_tag) VALUES ('{o}','{g}','{env}','{lib}','{prov}',1000,1064,decode(repeat('00',48),'hex'));
INSERT INTO storage_digest_map_intents (map_id,object_id,environment_id,library_id,plaintext_bytes) VALUES ('{m}','{o}','{env}','{lib}',1000);
INSERT INTO storage_digest_inventory_intents (map_id,media_version,page_versions) VALUES ('{m}','v1',ARRAY['p1']);
INSERT INTO storage_validated_digest_winners (object_id,environment_id,library_id,plaintext_bytes,plaintext_sha256,root_version_id,retain_until) VALUES ('{o}','{env}','{lib}',1000,decode(lpad(to_hex({n}),64,'0'),'hex'),'{root}',now()+interval '1 day');
INSERT INTO storage_validated_digest_references (environment_id,library_id,reference_id,object_id) VALUES ('{env}','{lib}','{t}','{o}');
INSERT INTO storage_s3_locator_intents (object_id,root_version_id,s3_bucket,s3_key,s3_version_id) VALUES ('{o}','{root}','zj-bucket','media/'||encode(uuid_send('{o}'::uuid),'hex')||'/'||encode(uuid_send('{g}'::uuid),'hex'),'v1');
INSERT INTO catalogue_s3_sources (track_id,accepted_seq,object_id) VALUES ('{t}',{seq},'{o}');
"""
A,B='pl-a','pl-b'
def deluxe(a): return a<=5
def rel_of(a): return a+60 if deluxe(a) else a+40
def rec(a,t): return 1000+a*10+t
def sql():
    q=["""CREATE TABLE IF NOT EXISTS public.storage_s3_locator_intents (object_id UUID PRIMARY KEY, root_version_id UUID NOT NULL, s3_bucket TEXT COLLATE "C" NOT NULL, s3_key TEXT COLLATE "C" NOT NULL, s3_version_id TEXT COLLATE "C", s3_etag TEXT COLLATE "C");
CREATE TABLE IF NOT EXISTS public.catalogue_s3_sources (track_id UUID PRIMARY KEY, source_job_id TEXT, accepted_seq BIGINT NOT NULL, object_id UUID NOT NULL);
SET session_replication_role = replica;
INSERT INTO users (id,email,created_at,role,invite_code_hash) VALUES ('zj-owner','zj-owner@example.test',1,'admin',NULL);
"""+f"INSERT INTO storage_library_namespaces (id,environment_id,owner_id) VALUES ('{uid(SCOPE,2)}','{uid(SCOPE,1)}',NULL);\n"]
    for i,u in enumerate((A,B)):
        q.append(f"""INSERT INTO users (id,email,created_at,role,invite_code_hash) VALUES ('{u}','{u}@example.test',1,'member','{u}');
INSERT INTO invite_codes (id,code_hash,used,created_at,issued_by,kind,email,expires_at,redeemed_by,redeemed_at) VALUES ({9301+i},'{u}',TRUE,1,'zj-owner','admin','{u}@example.test',4000000000,'{u}',2);
INSERT INTO sessions (id,user_id,created_at,expires_at,rotation_counter,revoked) VALUES ('old-session-{u}','{u}',2,3,0,TRUE);
INSERT INTO subscriptions (user_id,stripe_subscription_id,stripe_customer_id,stripe_subscription_item_id,stripe_price_id,plan_id,status,paid_through_at) VALUES ('{u}','sub_{u}','cus_{u}','si_{u}','synthetic-price','plus','active',now()+interval '20 days');
""")
    seq=1
    for a in range(2,14):
        q.append(f"INSERT INTO mb_artist (mbid,name,country) VALUES ('{uid(ART,a)}','Quiet Field {a}','NO');\nINSERT INTO mb_release_group (mbid,name,artist_mbid,type) VALUES ('{uid(GRP,a+40)}','Field Notes {a}','{uid(ART,a)}','Album');\n")
        for r,name in ((a+40,f'Field Notes {a}'),(a+60,f'Field Notes {a} (Deluxe)')):
            q.append(f"INSERT INTO mb_release (mbid,artist_mbid,title,release_type,year,release_group_mbid) VALUES ('{uid(REL,r)}','{uid(ART,a)}','{name}','Album',{1950+r},'{uid(GRP,a+40)}');\n")
        for t in (1,2,3,4):
            n=rec(a,t); q.append(f"INSERT INTO mb_recording (mbid,release_mbid,title,duration_ms) VALUES ('{uid(REC,n)}','{uid(REL,a+40)}','Field {a} Song {t}',180000);\nINSERT INTO mb_track (release_mbid,recording_mbid,medium_no,track_no) VALUES ('{uid(REL,a+40)}','{uid(REC,n)}',1,{t}),('{uid(REL,a+60)}','{uid(REC,n)}',2,{t});\n")
            q.append(publish(n,n,rel_of(a),2 if deluxe(a) else 1,t,seq)); seq+=1
    for user,artists in ((A,range(2,10)),(B,range(6,14))):
        for i,(a,t) in enumerate((a,t) for a in artists for t in (1,2)):
            for k in range(3): q.append(f"INSERT INTO stream_play_ledger (idempotency_key,user_id,track_id,period_month,stream_seconds,bytes_served,recorded_at) VALUES ('{user}:{a}:{t}:{k}','{user}','{uid(TRK,rec(a,t))}',to_char(now(),'YYYY-MM'),120,5760000,extract(epoch FROM now())::bigint-{86400*(2+k)+i*600});\n")
    L='importedlist0000000001'
    q.append(f"INSERT INTO member_playlists (id,user_id,name,import_key,created_at,updated_at) VALUES ('{L}','{A}','From my old player','{'c'*64}',100,100);\n")
    q.append(''.join(f"INSERT INTO member_playlist_tracks (playlist_id,track_mbid,position,added_at) VALUES ('{L}','{uid(REC,rec(a,1))}',{pos},100);\n" for pos,a in enumerate((2,6,7,3))))
    q.append("SET session_replication_role = origin;\nREFRESH MATERIALIZED VIEW public.mb_search_artist; REFRESH MATERIALIZED VIEW public.mb_search_album; REFRESH MATERIALIZED VIEW public.mb_search_track;\n")
    return ''.join(q)
if __name__=='__main__': print(sql())
