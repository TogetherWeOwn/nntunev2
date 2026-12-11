import { API, SUPPORTED_NNTP_PORTS } from './contract.js';

export interface WallProbe {
  status: number;
  headers: Record<string, string>;
  bodyText: string;
  url: string;
}

export function accessHeaders(): Record<string, string> {
  const id = process.env.CF_ACCESS_CLIENT_ID;
  const secret = process.env.CF_ACCESS_CLIENT_SECRET;
  if (id && secret) {
    return {
      'CF-Access-Client-Id': id,
      'CF-Access-Client-Secret': secret,
    };
  }
  if (process.env.STAGING_BASE_URL?.trim() || id || secret) {
    throw new Error(
      'Cloudflare Access misconfigured: configured staging requires both ' +
        'CF_ACCESS_CLIENT_ID and CF_ACCESS_CLIENT_SECRET (secret names only — never values).',
    );
  }
  return {};
}

export function qaAuthHeader(): Record<string, string> {
  const token = process.env.QA_AUTH_TOKEN;
  return token ? { Authorization: `Bearer ${token}` } : {};
}

export function isStagingOrigin(requestUrl: string, baseURL: string): boolean {
  try {
    return new URL(requestUrl).origin === new URL(baseURL).origin;
  } catch {
    return false;
  }
}

export function isAuthStartRequest(method: string, requestUrl: string): boolean {
  if (method.toUpperCase() !== 'POST') return false;
  try {
    return (API.authStarts as readonly string[]).includes(new URL(requestUrl).pathname);
  } catch {
    return false;
  }
}

export function isAccessWall(probe: WallProbe): boolean {
  // Match Access markers against header NAMES only. Header values can echo
  // Access identifiers back (e.g. `Access-Control-Allow-Headers:
  // CF-Access-Client-Id` on an ordinary app 403), which must never classify
  // an application response as an Access wall.
  const headerNames = Object.keys(probe.headers).join('\n');
  const location = probe.headers['location'] ?? probe.headers['Location'] ?? '';
  const redirectToAccess =
    probe.status === 302 && /cloudflareaccess\.com|\/cdn-cgi\/access/i.test(location);
  const wallStatus =
    probe.status === 401 || probe.status === 403 || probe.status === 302 || redirectToAccess;
  const hasMarkers =
    /cf-access|cf_authorization/i.test(headerNames) ||
    /cloudflare.?access/i.test(headerNames) ||
    /cloudflare.?access/i.test(probe.bodyText) ||
    redirectToAccess;
  return wallStatus && hasMarkers;
}

export function assertNoAccessWall(probe: WallProbe, context: string): void {
  if (isAccessWall(probe)) {
    throw new Error(
      `[${context}] hit the Cloudflare Access wall ` +
        `(HTTP ${probe.status}). Set CF_ACCESS_CLIENT_ID + ` +
        'CF_ACCESS_CLIENT_SECRET for a QA service token with staging access. ' +
        'See e2e/README.md. No secret values are logged here by design.',
    );
  }
}

export function assertAccessWall(probe: WallProbe, context: string): void {
  if (!isAccessWall(probe)) {
    throw new Error(
      `[${context}] expected Cloudflare Access denial for an anonymous request, ` +
        `got HTTP ${probe.status} without Access-specific markers: anonymous ` +
        'traffic was not proven denied by Access (names only — no values logged). ' +
        'See e2e/README.md.',
    );
  }
}

interface ApiResponseLike {
  status(): number;
  headers(): Record<string, string>;
  text(): Promise<string>;
}

export async function readApiBody(
  res: ApiResponseLike,
  url: string,
  context: string,
): Promise<string> {
  const bodyText = await res.text().catch(() => '');
  assertNoAccessWall({ status: res.status(), headers: res.headers(), bodyText, url }, context);
  return bodyText;
}

export function stagingBaseUrl(required: 'skip' | 'fail-closed', context: string): string | null {
  const raw = (process.env.STAGING_BASE_URL || '').trim().replace(/\/+$/, '');
  if (!raw) {
    if (required === 'fail-closed') {
      throw new Error(
        `[${context}] STAGING_BASE_URL is not set. Staging is expected to be ` +
          'configured — refusing to pass silently. See e2e/README.md.',
      );
    }
    return null;
  }
  if (!/^https:\/\//i.test(raw)) {
    throw new Error(
      `[${context}] STAGING_BASE_URL must be an https:// URL, got a non-https value. ` +
        'Refusing to run against a non-TLS staging target.',
    );
  }
  accessHeaders();
  return raw;
}

export interface NntpEndpoint {
  host: string;
  port: number;
  user: string;
  tls: true;
}

export function syntheticNntpEndpoint(): NntpEndpoint & { hasPassword: boolean } {
  const host = (process.env.SYNTHETIC_NNTP_HOST || 'synthetic-nntp').trim();
  const port = Number(process.env.SYNTHETIC_NNTP_PORT || '563');
  const user = (process.env.SYNTHETIC_NNTP_USER || 'e2e').trim();
  const tlsSetting = (process.env.SYNTHETIC_NNTP_TLS || 'on').trim().toLowerCase();
  if (!host) throw new Error('[byop] SYNTHETIC_NNTP_HOST is empty.');
  if (!Number.isInteger(port) || !SUPPORTED_NNTP_PORTS.includes(port)) {
    throw new Error(
      '[byop] SYNTHETIC_NNTP_PORT must be one of the BYOP allowlist ports: 119 or 563. ' +
        'The wizard cannot select any other port — refusing to run against an ' +
        'unrepresentable fixture transport (names only — no values logged).',
    );
  }
  if (tlsSetting === 'off') {
    throw new Error(
      '[byop] SYNTHETIC_NNTP_TLS=off requests a plaintext transport, which the fixture ' +
        'harness does not support: plaintext requires an explicit in-page acknowledgement ' +
        'the fixture is not configured to give. Run the synthetic endpoint with TLS on.',
    );
  }
  if (tlsSetting !== 'on') {
    throw new Error('[byop] SYNTHETIC_NNTP_TLS must be "on" (or unset). See e2e/README.md.');
  }
  return { host, port, user, tls: true, hasPassword: Boolean(process.env.SYNTHETIC_NNTP_PASS) };
}
