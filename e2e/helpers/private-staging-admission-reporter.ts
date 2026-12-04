import { appendFileSync, mkdirSync, writeFileSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import type { FullResult, Reporter, TestCase, TestResult, TestStep } from '@playwright/test/reporter';
import {
  INVITE_TO_FIRST_AUDIO_LIMIT_MS, INVITE_TO_FIRST_AUDIO_MS, isPrivatePhase, PRIVATE_STAGING_DIAGNOSTICS, type PrivatePhase,
} from './private-staging-diagnostics.js';

const identities = ['build-identity', 'build-identity-final'];
const proofs = {
  'invite-acceptance': [],
  'upload-to-library': ['private-publication', 'private-library'],
  play: ['private-play'],
  seek: [],
  queue: [],
  'anonymous-refused': ['private-anonymous-refusal'],
  'unlisted-refused': ['private-unlisted-refusal'],
  'revoked-or-expired-refused': ['private-cutoff-refusal'],
  'video-off': [],
};
const sha = /^[0-9a-f]{40}$/;
const digest = /^[0-9a-f]{64}$/;
const uuid = /^[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}$/;
const decimal = /^[1-9][0-9]{0,15}$/;
const isoTime = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d\.\d{3}Z$/;
const actionKinds = [
  [/^(Click |locator\.click\b)/, 'click'], [/^(Wait for response|page\.waitForResponse\b)/, 'wait-response'],
  [/^(Close |browserContext\.close\b)/, 'close'], [/^(Navigate |page\.goto\b)/, 'navigate'],
  [/^(Evaluate |(?:page|locator)\.evaluate\b)/, 'evaluate'],
] as const;

function* journeySteps(steps: TestStep[]): Generator<TestStep> {
  for (const step of steps) {
    if (step.category === 'test.step') yield step;
    yield* journeySteps(step.steps);
  }
}

function exactlyOne<T>([value, ...rest]: T[]): T {
  if (value === undefined || rest.length !== 0) throw new Error();
  return value;
}

function properties(result: TestResult, type: string, fields: Record<string, RegExp>) {
  return result.annotations.filter((annotation) => annotation.type === type).map(({ description }) => {
    if (!description || description.length > 1024) throw new Error();
    const observed: Record<string, unknown> = JSON.parse(description);
    return Object.fromEntries(Object.entries(fields).map(([key, shape]) => {
      const value = observed[key];
      if (typeof value !== 'string' || !shape.test(value)) throw new Error();
      return [key, value];
    }));
  });
}

function property(name: string, value: Record<string, string>) {
  const encoded = JSON.stringify(value).replaceAll('&', '&amp;').replaceAll('"', '&quot;')
    .replaceAll('<', '&lt;').replaceAll('>', '&gt;');
  return `<property name="${name}" value="${encoded}"/>`;
}

export default class PrivateStagingAdmissionReporter implements Reporter {
  private results: { test: TestCase; result: TestResult }[] = [];
  private trace: { phase: PrivatePhase; kind: string; event: string; at: string }[] = [];

  // Playwright otherwise adds a default reporter that prints failure details.
  printsToStdio() { return true; }

  onBegin() {
    mkdirSync(PRIVATE_STAGING_DIAGNOSTICS, { recursive: true, mode: 0o700 });
    writeFileSync(`${PRIVATE_STAGING_DIAGNOSTICS}/phases.log`, '', { mode: 0o600 });
  }

  onStepBegin(_test: TestCase, _result: TestResult, step: TestStep) {
    this.recordStep(step, 'started');
  }

  onStepEnd(_test: TestCase, _result: TestResult, step: TestStep) {
    this.recordStep(step, step.error ? 'failed' : 'ended');
  }

  private recordStep(step: TestStep, event: 'started' | 'failed' | 'ended') {
    const at = new Date().toISOString();
    let enclosing: TestStep | undefined = step;
    while (enclosing && !(enclosing.category === 'test.step' && isPrivatePhase(enclosing.title))) {
      enclosing = enclosing.parent;
    }
    if (!enclosing || !isPrivatePhase(enclosing.title)) return;
    const phase = enclosing.title;
    if (step === enclosing) {
      appendFileSync(`${PRIVATE_STAGING_DIAGNOSTICS}/phases.log`, `${at} ${event} ${phase}\n`);
    }
    // Playwright titles, errors, locations and attachments can contain credentials.
    // Only the fixed phase and event classifications enter the action trace.
    const kind = step === enclosing ? 'phase' : step.category === 'expect' ? 'assertion' :
      actionKinds.find(([pattern]) => pattern.test(step.title))?.[1] ?? 'action';
    if (this.trace.length === 512) this.trace.shift();
    this.trace.push({ phase, kind, event, at });
  }

  onTestEnd(test: TestCase, result: TestResult) {
    this.results.push({ test, result });
  }

  async onEnd(run: FullResult): Promise<{ status: 'failed' } | void> {
    try {
      const annotations = this.results.length === 1 ? this.results[0]!.result.annotations : [];
      const [timing, ...duplicates] = annotations.filter(({ type }) => type === INVITE_TO_FIRST_AUDIO_MS);
      const elapsedMs = Number(timing?.description);
      const validTiming = !duplicates.length && Number.isSafeInteger(elapsedMs) && elapsedMs > 0 &&
        String(elapsedMs) === timing?.description;
      this.writeTrace(validTiming ? elapsedMs : null);
      if (run.status !== 'passed') return;
      if (!validTiming || elapsedMs > INVITE_TO_FIRST_AUDIO_LIMIT_MS) throw new Error();

      const { test, result } = exactlyOne(this.results);
      if (test.expectedStatus !== 'passed' || result.status !== 'passed' || result.retry !== 0) throw new Error();
      const steps = [...journeySteps(result.steps)];
      const trackFields = { track_id: uuid, sha256: digest, build_sha: sha, run_id: decimal, run_attempt: decimal };
      const observed = properties(result, 'candidate-identity', {
        phase: /^(build-identity|build-identity-final)$/, web: sha, api: sha, expected: sha, observed_at: isoTime,
      });
      if (observed.length !== identities.length) throw new Error();

      const cases = [...identities, ...Object.keys(proofs)].map((name) => {
        const title = name === 'invite-acceptance' ? 'invite redemption and Library arrival' : name;
        const step = exactlyOne(steps.filter((step) => step.title === title));
        if (step.error || step.duration < 0 || step.annotations.some(({ type }) => type === 'skip')) throw new Error();
        const annotations = [];
        if (identities.includes(name)) {
          const identity = exactlyOne(observed.filter(({ phase }) => phase === name));
          annotations.push(property('candidate-identity', identity));
        }
        for (const proof of proofs[name as keyof typeof proofs] ?? []) {
          const fields = proof === 'private-cutoff-refusal'
            ? { ...trackFields, cutoff_listener: uuid, refused_listener: uuid }
            : trackFields;
          const value = exactlyOne(properties(result, proof, fields));
          annotations.push(property(proof, value));
        }
        const evidence = annotations.length ? `<properties>${annotations.join('')}</properties>` : '';
        return `<testcase classname="private-music" name="${name}" retry="${result.retry}">${evidence}</testcase>`;
      });

      const directory = new URL('../private-staging-results/', import.meta.url);
      mkdirSync(directory, { recursive: true });
      writeFileSync(fileURLToPath(new URL('admission.xml', directory)), `<testsuite>${cases.join('')}</testsuite>\n`, { mode: 0o600 });
    } catch {
      if (run.status !== 'passed') return;
      process.stderr.write('Private staging admission evidence is incomplete.\n');
      return { status: 'failed' };
    }
  }

  private writeTrace(elapsedMs: number | null) {
    const trace = elapsedMs === null ? this.trace : [
      ...this.trace, { phase: 'play', kind: 'metric', event: 'observed', [INVITE_TO_FIRST_AUDIO_MS]: elapsedMs },
    ];
    if (elapsedMs !== null) {
      appendFileSync(`${PRIVATE_STAGING_DIAGNOSTICS}/phases.log`, `${INVITE_TO_FIRST_AUDIO_MS}=${elapsedMs}\n`);
    }
    writeFileSync(`${PRIVATE_STAGING_DIAGNOSTICS}/playwright-trace.json`, JSON.stringify(trace), { mode: 0o600 });
  }
}
