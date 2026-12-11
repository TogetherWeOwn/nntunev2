import { randomUUID } from 'node:crypto';

export const PROVIDER_BUDGET_ENV = 'E2E_NNTP_MAX_CONNECTIONS';

export const PROVIDER_BUDGET_DEFAULT = 2;

/** The provider allows at least 10 connections */
export const PROVIDER_BUDGET_HARD_MAX = 10;

export interface ProviderBudget {
  maxConnections: number;
  requested: number | null;
  clamped: boolean;
}

export function readProviderBudget(
  env: Record<string, string | undefined>,
): ProviderBudget {
  const raw = env[PROVIDER_BUDGET_ENV];
  if (raw === undefined) {
    return { maxConnections: PROVIDER_BUDGET_DEFAULT, requested: null, clamped: false };
  }
  const parsed = Number(raw.trim());
  if (!Number.isInteger(parsed) || parsed <= 0) {
    return { maxConnections: PROVIDER_BUDGET_DEFAULT, requested: null, clamped: true };
  }
  if (parsed > PROVIDER_BUDGET_HARD_MAX) {
    return { maxConnections: PROVIDER_BUDGET_HARD_MAX, requested: parsed, clamped: true };
  }
  return { maxConnections: parsed, requested: parsed, clamped: false };
}

export function mintProbeMessageId(): string {
  return `<e2e-430-probe-${randomUUID()}@nntune.invalid>`;
}

export function isNntpCode(line: string, code: string): boolean {
  return (
    line.length > code.length &&
    line.startsWith(code) &&
    (line[code.length] === ' ' || line[code.length] === '-')
  );
}
