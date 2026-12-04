import { spawnSync } from 'node:child_process';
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
  const { CLOUDFLARE_ACCOUNT_ID: account, PLANETSCALE_ORG: org, PRODUCTION_MB_DB_HOST: host,
    PRODUCTION_MB_BRANCH_ID: branch, PRODUCTION_MB_DB_OID: oid, PRODUCTION_MB_ADMIN_LOGIN: admin,
    PRODUCTION_MB_STAGING_DB_LOGIN: staging } = env;
  requireMatch(HEX.test(account) && /^[a-z0-9-]+$/.test(org ?? '') && /^[a-z0-9.-]+\.psdb\.cloud$/.test(host ?? '') &&
    /^[a-z0-9]{10,12}$/.test(branch ?? '') && /^[1-9][0-9]{0,9}$/.test(oid ?? ''), 'Mirror target pin refused');
  const login = new RegExp(`^([a-z0-9_]+)\\.${branch}$`);
  requireMatch(login.test(admin ?? '') && login.test(staging ?? '') && admin !== staging &&
    passwordValid(env.PRODUCTION_MB_ADMIN_PASSWORD), 'Mirror administrator or staging identity refused');
  return { account, org, host, branch, oid, admin, staging, login };
}

function planetscale(token) {
  requireMatch(typeof token === 'string' && /^[^\s:]+:[^\s:]+$/.test(token), 'Missing scoped PlanetScale token');
  return async (path, method = 'GET', body) => {
    const response = await fetch(`https://api.planetscale.com/v1${path}`, {
      method, redirect: 'error', signal: AbortSignal.timeout(15_000),
      headers: { Authorization: token, 'Content-Type': 'application/json' },
      body: body === undefined ? undefined : JSON.stringify(body),
    });
    requireMatch(response.ok, 'PlanetScale refused with HTTP ' + response.status);
    return response.json();
  };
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
    AND (SELECT count(*) FROM pg_index WHERE indexrelid IN ('public.mb_artist_url_url_idx'::regclass,
      'public.mb_recording_url_url_idx'::regclass) AND indisvalid AND indisready) = 2`;
}

function readerSql(role) {
  return `EXISTS (SELECT FROM pg_roles r WHERE r.rolname='${role}' AND r.rolcanlogin AND r.rolconnlimit=${ROLE_LIMIT}
    AND NOT (r.rolinherit OR r.rolsuper OR r.rolcreaterole OR r.rolcreatedb OR r.rolreplication OR r.rolbypassrls)
    AND NOT EXISTS (SELECT FROM pg_auth_members m WHERE m.member=r.oid)
    AND NOT has_database_privilege(r.oid,current_database(),'CREATE')
    AND NOT EXISTS (SELECT FROM pg_namespace n WHERE has_schema_privilege(r.oid,n.oid,'CREATE'))
    AND NOT EXISTS (SELECT FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace
      WHERE c.relowner=r.oid OR (n.nspname NOT IN ('pg_catalog','information_schema') AND c.relkind IN ('r','p','v','m','f')
      AND (has_table_privilege(r.oid,c.oid,'INSERT,UPDATE,DELETE,TRUNCATE,REFERENCES,TRIGGER,MAINTAIN')
        OR has_any_column_privilege(r.oid,c.oid,'INSERT,UPDATE,REFERENCES')
        OR has_table_privilege(r.oid,c.oid,'SELECT') IS DISTINCT FROM
          (n.nspname='public' AND c.relname IN (${CATALOGUE})))))
    AND NOT EXISTS (SELECT FROM pg_proc p WHERE p.proowner=r.oid)
    AND has_schema_privilege(r.oid,'public','USAGE'))`;
}

export async function provisionReader(env, cf, ps, sql = postgres) {
  const pins = pinsFor(env);
  const path = `/accounts/${pins.account}/hyperdrive/configs`;
  const branchPath = `/organizations/${pins.org}/databases/nntunev2-mb/branches/main`;
  const rolesPath = branchPath + '/roles';
  const tls = hyperdriveTlsPolicy(env);
  const ownerSql = statement => sql(pins, pins.admin, env.PRODUCTION_MB_ADMIN_PASSWORD, statement);
  const [inventory, { result: stage }, branch, roles] = await Promise.all([
    listing(cf, path), cf(`${path}/${STAGING_ID}`), ps(branchPath), ps(rolesPath + '?per_page=100'),
    checkHyperdriveCa(cf, pins.account, tls.ca_certificate_id),
  ]);
  requireMatch(branch?.id === pins.branch && branch.name === 'main' && branch.ready === true, 'Mirror branch pin differs');
  requireMatch(sameOrigin(stage, pins.host, pins.staging) && stage.id === STAGING_ID &&
    [60, POOL_CAP].includes(stage.origin_connection_limit) &&
    !inventory.some(config => config.name === 'nntune-mb-production' ||
      (config.id !== STAGING_ID && config.origin?.host === pins.host)), 'Mirror Hyperdrive inventory differs');
  requireMatch(Array.isArray(roles?.data) && roles.data.length < 100 && !roles.data.some(role => role.name === READER),
    'Reader already exists or role inventory is incomplete; reconcile before provisioning');
  const target = targetSql(pins);
  requireMatch(ownerSql(`BEGIN READ ONLY; SELECT (${target}) AND session_user=current_user
    AND session_user='${pins.login.exec(pins.admin)[1]}' AND
    (SELECT rolcreaterole FROM pg_roles WHERE rolname=current_user); ROLLBACK;`) === 't', 'Mirror origin admission refused');

  const created = await ps(rolesPath, 'POST', { name: READER, inherited_roles: [], with_replication: false });
  const reader = pins.login.exec(created?.username ?? '');
  requireMatch(reader && created.name === READER && created.branch?.id === pins.branch &&
    [created.access_host_url, created.public_access_host_url].includes(pins.host) &&
    created.database_name === DATABASE && passwordValid(created.password) &&
    ![pins.admin, pins.staging].includes(created.username), 'New reader identity differs');
  const role = reader[1];
  const ready = readerSql(role);
  ownerSql(`BEGIN; SET LOCAL lock_timeout='5s'; SET LOCAL statement_timeout='15s';
    DO $$ BEGIN IF NOT (${target}) THEN RAISE EXCEPTION 'mirror target changed'; END IF; END $$;
    ALTER ROLE "${role}" NOINHERIT CONNECTION LIMIT ${ROLE_LIMIT};
    GRANT CONNECT ON DATABASE ${DATABASE} TO "${role}";
    GRANT USAGE ON SCHEMA public TO "${role}";
    GRANT SELECT ON ${TABLES.map(name => `public.${name}`).join(', ')} TO "${role}";
    DO $$ BEGIN IF NOT (${ready}) THEN RAISE EXCEPTION 'reader grant mismatch'; END IF; END $$;
    COMMIT;`);
  requireMatch(sql(pins, created.username, created.password, `BEGIN READ ONLY;
    SELECT (${target}) AND (${ready}) AND current_user='${role}' AND session_user='${role}'; ROLLBACK;`) === 't',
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
    origin: { host: pins.host, port: 5432, database: DATABASE, scheme: 'postgres', user: created.username,
      password: created.password } });
  requireMatch(HEX.test(provisioned?.id) && provisioned.id !== STAGING_ID, 'Production reader config identity differs');
  const { result: live } = await cf(`${path}/${provisioned.id}`);
  requireMatch(live?.id === provisioned.id && live.name === 'nntune-mb-production' &&
    sameOrigin(live, pins.host, created.username) && live.origin_connection_limit === POOL_CAP &&
    live.mtls?.sslmode === tls.sslmode && live.mtls.ca_certificate_id === tls.ca_certificate_id &&
    live.mtls.mtls_certificate_id == null, 'Production reader config readback differs');
  return { hyperdrive: live.id, database: DATABASE, pool_cap: POOL_CAP, reader_connection_limit: ROLE_LIMIT };
}

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  try {
    const env = process.env;
    const receipt = await provisionReader(env, cloudflare(env.CLOUDFLARE_API_TOKEN), planetscale(env.PLANETSCALE_TOKEN));
    console.log(JSON.stringify(receipt));
  } catch {
    console.error('Production MB reader provisioning stopped. Reconcile provider receipts before retrying.');
    process.exitCode = 1;
  }
}
