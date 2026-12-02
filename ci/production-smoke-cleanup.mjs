import { execFileSync } from 'node:child_process';
import { writeFileSync } from 'node:fs';
import { join } from 'node:path';
import { requireMatch } from './production-first-launch-provider.mjs';

const database = 'nntunev2_production_smoke';
const bucket = 'nntune-prod-smoke';
const storage = 'https://smoke-origin.nntune.com';
const syntheticKey = /^(media\/[a-f0-9]{32}\/[a-f0-9]{32}|media-digests\/[a-f0-9]{32}\/[a-f0-9]{32}\/[a-f0-9]{32}\/00000000)$/;

function command(program, args, env, input) {
  try {
    return execFileSync(program, args, {
      input, env, encoding: 'utf8', timeout: 15_000, maxBuffer: 128 * 1024, stdio: ['pipe', 'pipe', 'pipe'],
    });
  } catch {
    throw new Error('Production fixture retirement or absence check failed');
  }
}

export function retireProductionSmoke(plan, env) {
  // The cleanup identities are separate from the app and version upload
  // identities. This job can only affect the dedicated synthetic resources.
  const uri = new URL(env.PRODUCTION_SMOKE_CLEANUP_URL);
  requireMatch(uri.protocol === 'postgresql:' && uri.pathname === '/postgres' &&
    /^[a-z0-9.-]+\.psdb\.cloud$/.test(uri.hostname) && (!uri.port || uri.port === '5432') &&
    uri.username && uri.password && Number.isSafeInteger(plan.databaseOid) && plan.databaseOid > 0 &&
    plan.databaseOid <= 0xffffffff && /^[a-f0-9]{32}$/.test(plan.scope),
  'Invalid smoke database retirement pins');
  const pg = {
    PATH: env.PATH, PGHOST: uri.hostname, PGPORT: '5432', PGDATABASE: 'postgres',
    PGUSER: decodeURIComponent(uri.username), PGPASSWORD: decodeURIComponent(uri.password),
    PGSSLMODE: 'verify-full', PGSSLROOTCERT: '/etc/ssl/certs/ca-certificates.crt', PGCONNECT_TIMEOUT: '5',
  };
  const query = sql => command('psql', ['-XAtw', '-v', 'ON_ERROR_STOP=1'], pg, sql).trim();
  const currentOid = () => query(`SELECT oid FROM pg_database WHERE datname = '${database}';`);
  const oid = currentOid();
  requireMatch(oid === '' || oid === String(plan.databaseOid), 'Synthetic database OID drift');

  requireMatch(Array.isArray(plan.keys) && plan.keys.length === 4 &&
    new Set(plan.keys).size === plan.keys.length && plan.keys.every(key => typeof key === 'string' && syntheticKey.test(key)) &&
    env.PRODUCTION_SMOKE_CLEANUP_S3_ACCESS_KEY_ID && env.PRODUCTION_SMOKE_CLEANUP_S3_SECRET_ACCESS_KEY,
  'Invalid production fixture object retirement pins');
  const awsConfig = join(env.RUNNER_TEMP, 'production-smoke-aws-config');
  writeFileSync(awsConfig, '[default]\ns3 =\n  addressing_style = path\n', { mode: 0o600 });
  const aws = {
    PATH: env.PATH, AWS_ACCESS_KEY_ID: env.PRODUCTION_SMOKE_CLEANUP_S3_ACCESS_KEY_ID,
    AWS_SECRET_ACCESS_KEY: env.PRODUCTION_SMOKE_CLEANUP_S3_SECRET_ACCESS_KEY,
    AWS_DEFAULT_REGION: 'us-east-1', AWS_CONFIG_FILE: awsConfig, AWS_SHARED_CREDENTIALS_FILE: '/dev/null',
    AWS_EC2_METADATA_DISABLED: 'true', AWS_PAGER: '',
  };
  const s3 = (verb, ...args) => JSON.parse(command('aws', ['s3api', verb, '--bucket', bucket,
    '--endpoint-url', storage, '--output', 'json', ...args], aws).trim() || '{}');
  const list = (verb, keys) => {
    const result = s3(verb, '--no-paginate');
    requireMatch(result.IsTruncated === false, 'Incomplete synthetic bucket inventory');
    return keys.flatMap(key => result[key] ?? []);
  };
  const versions = () => list('list-object-versions', ['Versions', 'DeleteMarkers']);
  const uploads = () => list('list-multipart-uploads', ['Uploads']);
  const objects = versions(), parts = uploads();
  requireMatch([...objects, ...parts].every(row => plan.keys.includes(row.Key)), 'Foreign item in synthetic storage');
  for (const { Key, UploadId } of parts) {
    requireMatch(typeof UploadId === 'string' && UploadId && UploadId.length <= 1024, 'Invalid synthetic multipart ID');
    s3('abort-multipart-upload', '--key', Key, '--upload-id', UploadId);
  }
  for (const { Key, VersionId } of objects) {
    requireMatch(typeof VersionId === 'string' && VersionId && VersionId !== 'null' && VersionId.length <= 1024,
      'Invalid synthetic object version');
    s3('delete-object', '--key', Key, '--version-id', VersionId);
  }
  requireMatch(versions().length === 0 && uploads().length === 0, 'Synthetic storage still present');
  if (oid) {
    requireMatch(currentOid() === oid, 'Synthetic database changed during storage cleanup');
    query(`DROP DATABASE "${database}" WITH (FORCE);`);
  }
  requireMatch(currentOid() === '', 'Synthetic database still present');
}
