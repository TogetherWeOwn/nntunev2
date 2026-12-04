import { spawnSync } from 'node:child_process';
import { createHash, createHmac, pbkdf2Sync, randomBytes } from 'node:crypto';
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { pathToFileURL } from 'node:url';
import { checkHyperdriveCa, cloudflare, HEX, hyperdriveTlsPolicy, listing, requireMatch } from './production-first-launch-provider.mjs';

const STAGING_ID = 'f446a99b2ae147549049d6d02298eb48';
const READER = 'nntune_mb_production_reader';
const DATABASE = 'postgres';
const POOL_CAP = 5;
const ROLE_LIMIT = 6;
// Each cap can overshoot by one. The remaining ten general slots admit replay and direct operations.
const GENERAL_SLOTS = 2 * ROLE_LIMIT + 10;
const TABLES = ['artist', 'artist_url', 'recording', 'recording_isrc', 'recording_music_video',
  'recording_url', 'release', 'release_group', 'track', 'url'].map(name => `mb_${name}`);
const CATALOGUE = TABLES.map(name => `'${name}'`).join(', ');
const ROW_CATALOGUE = `n.nspname='public' AND c.relname IN (${CATALOGUE})`;
const COMPACT_ACTIVE = `EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
  WHERE n.nspname='mb_pruned' AND c.relname='mb_cutover_active' AND c.relkind='r')`;
const COMPACT_CATALOGUE = `(${COMPACT_ACTIVE}) AND n.nspname='mb_pruned'
  AND c.relname NOT IN ('mb_build_artifact', 'mb_cc0_refresh_state', 'mb_cutover_active')
  AND c.relkind IN ('r','v')`;

function postgres(pins, login, password, statement) {
  const directory = mkdtempSync(join(tmpdir(), 'mb-reader-'));
  try {
    const file = join(directory, 'pgpass');
    const escaped = value => String(value).replaceAll('\\', '\\\\').replaceAll(':', '\\:');
    writeFileSync(file, [pins.host, 5432, DATABASE, login, password].map(escaped).join(':') + '\n', { mode: 0o600 });
    const result = spawnSync('psql', ['-XqAtw', '-v', 'ON_ERROR_STOP=1'], {
      input: statement, encoding: 'utf8', timeout: 40_000,
      env: { PATH: process.env.PATH, PGHOST: pins.host, PGPORT: '5432', PGDATABASE: DATABASE,
        PGUSER: login, PGPASSFILE: file, PGSSLMODE: 'verify-full', PGGSSENCMODE: 'disable',
        PGSSLROOTCERT: '/etc/ssl/certs/ca-certificates.crt', PGCONNECT_TIMEOUT: '10' },
    });
    requireMatch(result.status === 0, 'Mirror SQL failed; reconcile any completed operations before retry');
    return result.stdout.trim();
  } finally {
    rmSync(directory, { recursive: true, force: true });
  }
}

function passwordValid(value) {
  return typeof value === 'string' && value.length > 0 && value.length <= 2048 && !/[\r\n\0]/.test(value);
}

function pinsFor(env) {
  const { CLOUDFLARE_ACCOUNT_ID: account, PRODUCTION_MB_DB_HOST: host,
    PRODUCTION_MB_BRANCH_ID: branch, PRODUCTION_MB_DB_OID: oid, PRODUCTION_MB_ADMIN_LOGIN: admin,
    PRODUCTION_MB_STAGING_DB_LOGIN: staging } = env;
  requireMatch(HEX.test(account) && /^[a-z0-9.-]+\.psdb\.cloud$/.test(host ?? '') &&
    /^[a-z0-9]{10,12}$/.test(branch ?? '') && /^[1-9][0-9]{0,9}$/.test(oid ?? ''), 'Mirror target pin refused');
  const login = new RegExp(`^([a-z0-9_]+)\\.${branch}$`);
  requireMatch(login.test(admin ?? '') && login.test(staging ?? '') && admin !== staging &&
    ![admin, staging].includes(`${READER}.${branch}`) && passwordValid(env.PRODUCTION_MB_ADMIN_PASSWORD),
    'Mirror administrator or staging identity refused');
  return { account, host, branch, oid, admin, staging, login };
}

function readerCredential() {
  const password = randomBytes(24).toString('hex');
  const salt = randomBytes(16);
  const salted = pbkdf2Sync(password, salt, 4096, 32, 'sha256');
  const client = createHmac('sha256', salted).update('Client Key').digest();
  const stored = createHash('sha256').update(client).digest('base64');
  const server = createHmac('sha256', salted).update('Server Key').digest('base64');
  return { password, verifier: `SCRAM-SHA-256$4096:${salt.toString('base64')}$${stored}:${server}` };
}

function sameOrigin(config, host, user) {
  const origin = config?.origin;
  return origin?.host === host && origin?.user === user && origin.database === DATABASE &&
    origin.scheme === 'postgres' && origin.port === 5432 && config.caching?.disabled === true;
}

function targetSql(pins) {
  return `EXISTS (SELECT FROM pg_database WHERE datname=current_database() AND datname='${DATABASE}' AND oid=${pins.oid})
    AND current_setting('max_connections')::int - current_setting('superuser_reserved_connections')::int
      - coalesce(current_setting('reserved_connections', true)::int, 0) >= ${GENERAL_SLOTS}
    AND ((${COMPACT_ACTIVE}) OR (SELECT count(*) FROM pg_index
      WHERE indexrelid IN (to_regclass('public.mb_artist_url_url_idx'), to_regclass('public.mb_recording_url_url_idx'))
        AND indisvalid AND indisready) = 2)`;
}

function readerSql(role) {
  return `EXISTS (SELECT FROM pg_roles r WHERE r.rolname='${role}' AND r.rolcanlogin AND r.rolconnlimit=${ROLE_LIMIT}
    AND NOT (r.rolinherit OR r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
    AND NOT EXISTS (SELECT FROM pg_auth_members m WHERE m.member=r.oid)
    AND NOT has_database_privilege(r.oid,current_database(),'CREATE')
    AND NOT EXISTS (SELECT FROM pg_namespace n WHERE has_schema_privilege(r.oid,n.oid,'CREATE'))
    AND NOT EXISTS (SELECT FROM pg_foreign_server s WHERE has_server_privilege(r.oid,s.oid,'USAGE'))
    AND NOT EXISTS (SELECT FROM pg_tablespace t WHERE has_tablespace_privilege(r.oid,t.oid,'CREATE'))
    AND NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE c.relowner=r.oid OR (n.nspname NOT IN ('pg_catalog','information_schema') AND c.relkind IN ('r','p','v','m','f')
      AND has_schema_privilege(r.oid,n.oid,'USAGE')
      AND (has_table_privilege(r.oid,c.oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')
        OR has_any_column_privilege(r.oid,c.oid,'INSERT,UPDATE,REFERENCES')
        OR CASE WHEN (${ROW_CATALOGUE}) OR (${COMPACT_CATALOGUE})
          THEN NOT has_table_privilege(r.oid,c.oid,'SELECT') ELSE has_any_column_privilege(r.oid,c.oid,'SELECT') END)))
    AND NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE CASE WHEN c.relkind='S' THEN has_schema_privilege(r.oid,n.oid,'USAGE')
        AND has_sequence_privilege(r.oid,c.oid,'USAGE,SELECT,UPDATE') ELSE false END)
    AND NOT EXISTS (SELECT FROM pg_proc p JOIN pg_namespace n ON n.oid=p.pronamespace
      WHERE p.proowner=r.oid OR (p.prosecdef AND n.nspname NOT IN ('pg_catalog','information_schema')
        AND has_schema_privilege(r.oid,n.oid,'USAGE') AND has_function_privilege(r.oid,p.oid,'EXECUTE')))
    AND has_schema_privilege(r.oid,'public','USAGE')
    AND (NOT (${COMPACT_ACTIVE}) OR EXISTS (SELECT FROM pg_namespace n WHERE n.nspname='mb_pruned'
      AND has_schema_privilege(r.oid,n.oid,'USAGE'))))`;
}

export async function provisionReader(env, cf, sql = postgres) {
  const pins = pinsFor(env);
  const path = `/accounts/${pins.account}/hyperdrive/configs`;
  const tls = hyperdriveTlsPolicy(env);
  const ownerSql = statement => sql(pins, pins.admin, env.PRODUCTION_MB_ADMIN_PASSWORD, statement);
  const [inventory, { result: stage }] = await Promise.all([
    listing(cf, path), cf(`${path}/${STAGING_ID}`), checkHyperdriveCa(cf, pins.account, tls.ca_certificate_id),
  ]);
  requireMatch(sameOrigin(stage, pins.host, pins.staging) && stage.id === STAGING_ID &&
    [60, POOL_CAP].includes(stage.origin_connection_limit) &&
    !inventory.some(config => config.name === 'nntune-mb-production' ||
      (config.id !== STAGING_ID && (pins.login.test(config.origin?.user ?? '') ||
        (config.origin?.host === pins.host && !/^[a-z0-9_]+\.[a-z0-9]{10,12}$/.test(config.origin?.user ?? ''))))),
    'Mirror Hyperdrive inventory differs');
  const target = targetSql(pins);
  const absent = `NOT EXISTS (SELECT FROM pg_roles WHERE rolname='${READER}')`;
  requireMatch(ownerSql(`BEGIN READ ONLY; SELECT (${target}) AND session_user=current_user
    AND session_user='${pins.login.exec(pins.admin)[1]}' AND (SELECT rolcreaterole FROM pg_roles WHERE rolname=current_user)
    AND (${absent})
    AND (SELECT rolconnlimit NOT BETWEEN 0 AND ${POOL_CAP} FROM pg_roles WHERE rolname='${pins.login.exec(pins.staging)[1]}')
    AND has_database_privilege(current_user,current_database(),'CONNECT WITH GRANT OPTION')
    AND has_schema_privilege(current_user,'public','USAGE WITH GRANT OPTION')
    AND (NOT (${COMPACT_ACTIVE}) OR EXISTS (SELECT FROM pg_namespace n WHERE n.nspname='mb_pruned'
      AND has_schema_privilege(current_user,n.oid,'USAGE WITH GRANT OPTION')))
    AND NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE ((${ROW_CATALOGUE}) OR (${COMPACT_CATALOGUE}))
        AND NOT has_table_privilege(current_user,c.oid,'SELECT WITH GRANT OPTION')); ROLLBACK;`) === 't',
  'Mirror origin admission refused');

  const { password, verifier } = readerCredential();
  const login = `${READER}.${pins.branch}`;
  const ready = readerSql(READER);
  ownerSql(`BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='15s';
    SELECT pg_advisory_xact_lock(392204, 164);
    DO $$ BEGIN IF NOT ((${target}) AND (${absent})) THEN RAISE EXCEPTION 'mirror target changed'; END IF; END $$;
    SET LOCAL createrole_self_grant = '';
    CREATE ROLE ${READER} LOGIN NOINHERIT CONNECTION LIMIT ${ROLE_LIMIT} PASSWORD '${verifier}';
    ALTER ROLE ${READER} SET default_transaction_read_only = on;
    GRANT CONNECT ON DATABASE ${DATABASE} TO ${READER};
    GRANT USAGE ON SCHEMA public TO ${READER};
    DO $grants$
    DECLARE item record;
    BEGIN
      IF ${COMPACT_ACTIVE} THEN GRANT USAGE ON SCHEMA mb_pruned TO ${READER}; END IF;
      FOR item IN SELECT n.nspname, c.relname FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
        WHERE (${ROW_CATALOGUE}) OR (${COMPACT_CATALOGUE})
      LOOP
        EXECUTE format('GRANT SELECT ON %I.%I TO %I', item.nspname, item.relname, '${READER}');
      END LOOP;
    END
    $grants$;
    DO $$ BEGIN IF NOT (${ready}) THEN RAISE EXCEPTION 'reader grant mismatch'; END IF; END $$;
    COMMIT;`);
  requireMatch(sql(pins, login, password, `BEGIN READ ONLY;
    SELECT (${target}) AND (${ready}) AND current_user='${READER}' AND session_user='${READER}'
      AND current_setting('default_transaction_read_only')='on'; ROLLBACK;`) === 't',
  'Dedicated reader failed direct TLS or privilege verification');

  if (stage.origin_connection_limit !== POOL_CAP) {
    await cf(`${path}/${STAGING_ID}`, 'PATCH', { origin_connection_limit: POOL_CAP });
  }
  const { result: capped } = await cf(`${path}/${STAGING_ID}`);
  requireMatch(sameOrigin(capped, pins.host, pins.staging) && capped.id === STAGING_ID &&
    capped.origin_connection_limit === POOL_CAP && capped.mtls?.sslmode === stage.mtls?.sslmode &&
    capped.mtls?.ca_certificate_id === stage.mtls?.ca_certificate_id &&
    capped.mtls?.mtls_certificate_id === stage.mtls?.mtls_certificate_id, 'Staging pool cap readback differs');
  const { result: provisioned } = await cf(path, 'POST', { name: 'nntune-mb-production', mtls: tls,
    caching: { disabled: true }, origin_connection_limit: POOL_CAP,
    origin: { host: pins.host, port: 5432, database: DATABASE, scheme: 'postgres', user: login, password } });
  requireMatch(HEX.test(provisioned?.id) && provisioned.id !== STAGING_ID, 'Production reader config identity differs');
  const { result: live } = await cf(`${path}/${provisioned.id}`);
  requireMatch(live?.id === provisioned.id && live.name === 'nntune-mb-production' &&
    sameOrigin(live, pins.host, login) && live.origin_connection_limit === POOL_CAP &&
    live.mtls?.sslmode === tls.sslmode && live.mtls.ca_certificate_id === tls.ca_certificate_id &&
    live.mtls.mtls_certificate_id == null, 'Production reader config readback differs');
  return { hyperdrive: live.id, database: DATABASE, pool_cap: POOL_CAP, reader_connection_limit: ROLE_LIMIT };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const env = process.env;
    const receipt = await provisionReader(env, cloudflare(env.CLOUDFLARE_API_TOKEN));
    console.log(JSON.stringify(receipt));
  } catch {
    console.error('Production MB reader provisioning stopped. Reconcile provider receipts before retrying.');
    process.exitCode = 1;
  }
}
