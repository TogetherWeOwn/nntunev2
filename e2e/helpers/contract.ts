export const TESTIDS = {
  appRoot: 'app-root',
  signupEmail: 'signup-email',
  signupSubmit: 'signup-submit',
  signupError: 'signup-error',
  byopHost: 'byop-host',
  byopPort: 'byop-port',
  byopUser: 'byop-user',
  byopPass: 'byop-pass',
  byopTls: 'byop-tls',
  byopConnections: 'byop-connections',
  byopTest: 'byop-test-connection',
  byopSave: 'byop-save',
  byopStatus: 'byop-status',
  importFile: 'import-file',
  importStatus: 'import-status',
  libraryItem: 'library-item',
  libraryList: 'library-list',
  libraryStaleBadge: 'library-stale-badge',
  trackContextMenu: 'track-context-menu',
  trackMore: 'track-more',
  audioPlayer: 'audio-player',
  playerSeek: 'player-seek',
  nowPlaying: 'now-playing',
  queuePanel: 'queue-panel',
  planLimitNotice: 'plan-limit-notice',
  shellTopbar: 'shell-topbar',
  shellRail: 'shell-rail',
  shellTabbar: 'shell-tabbar',
  miniPlayer: 'mini-player',
} as const;

export const PENDING_TESTIDS = {
  playerBar: 'player-bar',
  playerPlayPause: 'player-play-pause',
  playerVolume: 'player-volume',
} as const;

export const API = {
  health: '/api/health',
  ready: '/api/ready',
  build: '/api/build',
  healthz: '/healthz',
  testAccounts: '/api/test-accounts',
  testCodes: '/api/test-codes',
  authStarts: [
    '/v1/auth/passkey/register/start',
    '/v1/auth/passkey/login/start',
    '/v1/auth/magic/start',
  ],
  ingest: '/api/ingest',
  ingestStatus: (id: string) => `/api/ingest/${id}`,
  library: '/api/library',
  stream: (id: string) => `/api/stream/${id}`,
  usage: '/api/usage',
  demoAudio: '/api/demo/audio',
  demoArtwork: '/api/demo/artwork',
  manifest: '/manifest.webmanifest',
  onboardingProvider: '/onboarding/provider',
  pricing: '/pricing',
} as const;

export const PLAN_LIMIT_STATUSES = [402, 429] as const;

export const PLAN_LIMIT_CODES = [
  'plan_limit_exceeded',
  'rate_limited',
  'subscription_required',
] as const;

export interface NamedSecret {
  name: string;
  value: string;
}

export function extractLimitCode(bodyText: string, context: string): string {
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error(
      `[${context}] plan-limit body is not JSON (${bodyText.length} chars received): ` +
        'expected the documented {code, message, retryable} envelope (docs/api-errors.md).',
    );
  }
  if (typeof parsed !== 'object' || parsed === null) {
    throw new Error(
      `[${context}] plan-limit body is not a JSON object, got ${typeof parsed}: ` +
        'expected the documented {code, message, retryable} envelope (docs/api-errors.md).',
    );
  }
  const record = parsed as Record<string, unknown>;
  const candidates: unknown[] = [record.code, record.error];
  const nested = record.error;
  if (typeof nested === 'object' && nested !== null) {
    candidates.push((nested as Record<string, unknown>).code);
  }
  const code = candidates.find(
    (value): value is string =>
      typeof value === 'string' && (PLAN_LIMIT_CODES as readonly string[]).includes(value),
  );
  if (!code) {
    throw new Error(
      `[${context}] plan-limit body names no limit code: expected one of ` +
        `${PLAN_LIMIT_CODES.join(', ')}, got keys: ${Object.keys(record).join(', ') || '(empty)'}.`,
    );
  }
  return code;
}

export function assertPlanLimitHeaders(
  headers: Record<string, string>,
  context: string,
  status?: number,
): void {
  const lowered: Record<string, string> = {};
  for (const [name, value] of Object.entries(headers)) lowered[name.toLowerCase()] = value;
  const names = Object.keys(lowered);
  const limitHeader = names.find((name) => name.includes('limit'));
  const resetHeader = names.find((name) => name.includes('reset') || name.includes('retry-after'));
  if (!limitHeader || !resetHeader) {
    throw new Error(
      `[${context}] plan-limit refusal is missing ` +
        `${[!limitHeader && 'a limit header (e.g. x-plan-limit)', !resetHeader && 'a reset/retry header (e.g. x-plan-reset or retry-after)'].filter(Boolean).join(' + ')}: ` +
        `got headers: ${names.join(', ') || '(none)'}.`,
    );
  }
  if (!lowered[limitHeader]?.trim() || !lowered[resetHeader]?.trim()) {
    throw new Error(
      `[${context}] plan-limit headers are present but empty: ` +
        `'${limitHeader}' + '${resetHeader}' must carry values (names only — no values logged).`,
    );
  }
  if (status === 429) {
    const retryAfter = names.find((name) => name === 'retry-after');
    if (!retryAfter || !lowered[retryAfter]?.trim()) {
      throw new Error(
        `[${context}] 429 refusal is missing a non-empty retry-after header ` +
          `(docs/api-errors.md: 429 always carries Retry-After): ` +
          `got headers: ${names.join(', ') || '(none)'}.`,
      );
    }
  }
}

const UPGRADE_KEY_RE = /upgrade|pricing|cta/i;

const UPGRADE_VALUE_RE = /\/pricing/i;

export function extractUpgradeCta(body: unknown, context: string): string {
  const seen: string[] = [];
  const visit = (value: unknown, depth: number): string | null => {
    if (depth > 4 || typeof value !== 'object' || value === null) {
      if (typeof value === 'string' && UPGRADE_VALUE_RE.test(value)) return `value ${JSON.stringify(value.slice(0, 60))}`;
      return null;
    }
    for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
      if (depth === 0) seen.push(key);
      if (UPGRADE_KEY_RE.test(key)) {
        if (typeof entry === 'string' && UPGRADE_VALUE_RE.test(entry)) return `key '${key}'`;
        const nested = visit(entry, depth + 1);
        if (nested) return `key '${key}' -> ${nested}`;
        continue;
      }
      const hit = visit(entry, depth + 1);
      if (hit) return hit;
    }
    return null;
  };
  const hit = visit(body, 0);
  if (!hit) {
    throw new Error(
      `[${context}] plan-limit body carries no upgrade CTA pointer: expected a key ` +
        `naming the upgrade path (e.g. upgrade_url) or a value pointing at /pricing, got keys: ` +
        `${seen.join(', ') || '(empty)'}.`,
    );
  }
  return hit;
}

const SECRET_KEY_RE = /password|passwd|secret|api[_-]?key|private[_-]?key|session|token|credential|passkey/i;

export function secretLeak(
  bodyText: string,
  secrets: NamedSecret[],
  context: string,
): string | null {
  for (const secret of secrets) {
    if (secret.value && bodyText.includes(secret.value)) {
      return `[${context}] plan-limit body leaks the ${secret.name} (value redacted): refusing to pass with credential material in a limit refusal.`;
    }
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    return null;
  }
  const visit = (value: unknown, depth: number): string | null => {
    if (depth > 4 || typeof value !== 'object' || value === null) return null;
    for (const [key, entry] of Object.entries(value as Record<string, unknown>)) {
      if (SECRET_KEY_RE.test(key)) return key;
      const hit = visit(entry, depth + 1);
      if (hit) return hit;
    }
    return null;
  };
  const key = visit(parsed, 0);
  return key
    ? `[${context}] plan-limit body carries a credential-shaped key '${key}': limit refusals must be names-only (docs/api-errors.md).`
    : null;
}

export function assertPlanLimitRefusal(args: {
  status: number;
  headers: Record<string, string>;
  bodyText: string;
  secrets: NamedSecret[];
  context: string;
}): void {
  const { status, headers, bodyText, secrets, context } = args;
  if (!(PLAN_LIMIT_STATUSES as readonly number[]).includes(status)) {
    throw new Error(
      `[${context}] expected a plan-limit status (${PLAN_LIMIT_STATUSES.join('/')}), got HTTP ${status}. ` +
        'Without enforcement the capped account streams/ingests as normal; with enforcement it is refused.',
    );
  }
  assertPlanLimitHeaders(headers, context, status);
  const code = extractLimitCode(bodyText, context);
  const expectedCode = status === 429 ? 'rate_limited' : 'plan_limit_exceeded';
  if (code !== expectedCode) {
    throw new Error(
      `[${context}] plan-limit body code '${code}' disagrees with the status: ` +
        `HTTP ${status} requires code '${expectedCode}' ` +
        `(docs/api-errors.md: 402 is plan_limit_exceeded, 429 is rate_limited).`,
    );
  }
  let parsed: unknown = null;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
  }
  const flag =
    typeof parsed === 'object' && parsed !== null
      ? (parsed as Record<string, unknown>).retryable
      : undefined;
  {
    const expected = status === 429;
    if (typeof flag !== 'boolean' || flag !== expected) {
      throw new Error(
        `[${context}] plan-limit body retryable flag disagrees with the status: ` +
          `HTTP ${status} requires retryable=${expected} (docs/api-errors.md: 402 never retryable, 429 always), ` +
          `body code '${code}'.`,
      );
    }
  }
  extractUpgradeCta(parsed, context);
  const leak = secretLeak(bodyText, secrets, context);
  if (leak) throw new Error(leak);
}

export const SUPPORTED_NNTP_PORTS: readonly number[] = [119, 563];

export function uniqueTestEmail(prefix = 'e2e'): string {
  const stamp = new Date().toISOString().replace(/[-:.TZ]/g, '');
  const rand = Math.floor(Math.random() * 1_000_000)
    .toString()
    .padStart(6, '0');
  return `${prefix}+${stamp}-${rand}@example.test`;
}

export function extractUsageBytes(body: unknown): number {
  if (typeof body !== 'object' || body === null) {
    throw new Error(`[usage] expected a JSON object, got ${typeof body}.`);
  }
  const record = body as Record<string, unknown>;
  const candidates = ['bytes_streamed', 'streamed_bytes', 'usage_bytes', 'used_bytes'];
  for (const key of candidates) {
    const value = record[key];
    if (typeof value === 'number' && Number.isFinite(value)) return value;
  }
  for (const nest of ['usage', 'data']) {
    const inner = record[nest];
    if (typeof inner === 'object' && inner !== null) {
      try {
        return extractUsageBytes(inner);
      } catch {
      }
    }
  }
  throw new Error(
    `[usage] no known byte counter (${candidates.join(', ')}) in response keys: ` +
      `${Object.keys(record).join(', ') || '(empty)'}. ` +
      'If the metering card renamed the field, update extractUsageBytes + this spec together.',
  );
}

export function extractPlanMeta(body: unknown): { limit: number; used: number; tier: string } {
  if (typeof body !== 'object' || body === null) {
    throw new Error(`[usage] expected a JSON object for plan metadata, got ${typeof body}.`);
  }
  const record = body as Record<string, unknown>;
  const pick = (keys: string[]): unknown => {
    for (const key of keys) {
      if (record[key] !== undefined) return record[key];
    }
    const inner = (record.usage ?? record.data) as Record<string, unknown> | undefined;
    if (typeof inner === 'object' && inner !== null) {
      for (const key of keys) {
        if (inner[key] !== undefined) return inner[key];
      }
    }
    return undefined;
  };
  const limit = pick(['limit_bytes', 'plan_limit_bytes', 'limit']);
  const used = pick(['used_bytes', 'usage_bytes', 'used']);
  const tier = pick(['plan', 'plan_tier', 'tier']);
  if (typeof limit !== 'number' || typeof used !== 'number' || typeof tier !== 'string') {
    throw new Error(
      '[usage] plan metadata incomplete: expected numeric limit/used + string tier, ' +
        `got keys: ${Object.keys(record).join(', ') || '(empty)'}.`,
    );
  }
  return { limit, used, tier };
}

const MBID_RE = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

export function isMbid(value: unknown): value is string {
  return typeof value === 'string' && MBID_RE.test(value);
}

type CatalogueLibraryRow = Record<string, unknown> & { id: string };

function isCatalogueLibraryRow(value: unknown): value is CatalogueLibraryRow {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return false;
  const id = (value as Record<string, unknown>).id;
  return typeof id === 'string' && id.trim().length > 0;
}

export function catalogueLibraryRows(body: unknown, sharedPublished: boolean): CatalogueLibraryRow[] {
  if (!Array.isArray(body) || !body.every(isCatalogueLibraryRow)) {
    throw new Error('Library must return a bare array of rows with string IDs (body withheld).');
  }
  if (!sharedPublished && body.length !== 0) {
    throw new Error('Fresh Library must be empty before shared publication (rows withheld).');
  }
  if (sharedPublished && !body.some((row) => ['release_mbid', 'title', 'release', 'artist'].every((key) => {
    const text = row[key];
    return typeof text === 'string' && text.trim().length > 0;
  }))) {
    throw new Error('Published Library must contain a mirror-enriched row (rows withheld).');
  }
  return body;
}

export function extractLibraryItems(bodyText: string): Array<Record<string, unknown>> {
  let parsed: unknown;
  try {
    parsed = JSON.parse(bodyText) as unknown;
  } catch {
    throw new Error(
      '[library] library payload is not JSON ' +
        `(${bodyText.length} chars received). If the library card changed the encoding, ` +
        'update extractLibraryItems + this spec together.',
    );
  }
  const raw = Array.isArray(parsed)
    ? parsed
    : typeof parsed === 'object' && parsed !== null
      ? (parsed as Record<string, unknown>).items
      : undefined;
  if (!Array.isArray(raw)) {
    const keys =
      typeof parsed === 'object' && parsed !== null
        ? Object.keys(parsed as Record<string, unknown>).join(', ') || '(empty)'
        : typeof parsed;
    throw new Error(
      '[library] expected a bare array or { items: [...] } from /api/library, ' +
        `got keys: ${keys}. If the library card reshaped the payload, ` +
        'update extractLibraryItems + this spec together.',
    );
  }
  return raw.filter(
    (entry): entry is Record<string, unknown> =>
      typeof entry === 'object' &&
      entry !== null &&
      typeof (entry as Record<string, unknown>).id === 'string' &&
      ((entry as Record<string, unknown>).id as string).length > 0,
  );
}

export function extractRecordingMbids(item: unknown): string[] {
  if (typeof item !== 'object' || item === null) {
    throw new Error(`[recording-mbids] expected a library track object, got ${typeof item}.`);
  }
  const record = item as Record<string, unknown>;
  const raw = record.recording_mbids ?? record.recordingMbids;
  if (raw === undefined) {
    throw new Error(
      '[recording-mbids] library track carries no recording MBIDs: expected `recording_mbids` ' +
        "(or the 'recordingMbids' alias), got keys: " +
        `${Object.keys(record).join(', ') || '(empty)'}. ` +
        'If the library card renamed the field, update extractRecordingMbids + this spec together.',
    );
  }
  if (!Array.isArray(raw)) {
    throw new Error(
      `[recording-mbids] expected recording_mbids to be an array, got ${typeof raw}.`,
    );
  }
  if (raw.length === 0) {
    const release =
      typeof record.release_mbid === 'string' && record.release_mbid.length > 0
        ? `release_mbid ${record.release_mbid}`
        : typeof record.releaseMbid === 'string' && (record.releaseMbid as string).length > 0
          ? `releaseMbid ${record.releaseMbid as string}`
          : 'no release_mbid on the row';
    throw new Error(
      '[recording-mbids] library track carries an empty recording_mbids list ' +
        `(${release}). An unmatched ingest writes empty by design; a matched release with ` +
        'no recordings is a dropped recordings fetch (see recording_mbids_or_fallback in ' +
        'workers/ingest/src/matching.rs).',
    );
  }
  const bad = raw.findIndex((entry) => !isMbid(entry));
  if (bad !== -1) {
    const entry = raw[bad];
    throw new Error(
      `[recording-mbids] recording_mbids[${bad}] is not a canonical 8-4-4-4-12 hex MBID, ` +
        `got ${typeof entry === 'string' ? JSON.stringify(entry).slice(0, 60) : typeof entry}.`,
    );
  }
  return raw as string[];
}
