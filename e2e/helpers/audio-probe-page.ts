import type { Page } from '@playwright/test';
import { POLL_MS, type Probe, type ProbeEvent } from './audio-probe.js';

const KEY = '__nntuneAudioProbe';

/**
 * Taps whatever reaches an AudioContext destination and logs its level every few milliseconds, with
 * the playing, pause and ended events of every audio element. Elements the player keeps out of Web
 * Audio never reach a destination, so `probe.taps` is how a spec proves the graph carried the sound.
 */
export async function installAudioProbe(page: Page) {
  await page.addInitScript(({ key, poll }) => {
    const probe: Probe = { taps: 0, windowMs: 0, samples: [], events: [] };
    Object.assign(window, { [key]: probe });
    const sinks = new WeakMap<BaseAudioContext, GainNode>();
    const original = AudioNode.prototype.connect as (this: AudioNode, ...args: unknown[]) => unknown;
    AudioNode.prototype.connect = function (this: AudioNode, ...args: unknown[]) {
      const result = original.apply(this, args);
      const [target] = args;
      if (!(target instanceof AudioDestinationNode)) return result;
      const context = target.context;
      let sink = sinks.get(context);
      if (!sink) {
        sink = context.createGain();
        const analyser = context.createAnalyser();
        analyser.fftSize = 1024;
        original.call(sink, analyser);
        sinks.set(context, sink);
        probe.windowMs = (analyser.fftSize / context.sampleRate) * 1000;
        const data = new Float32Array(analyser.fftSize);
        setInterval(() => {
          if (context.state !== 'running') return;
          analyser.getFloatTimeDomainData(data);
          let sum = 0, peak = 0;
          for (const value of data) { sum += value * value; peak = Math.max(peak, Math.abs(value)); }
          probe.samples.push({ t: performance.now(), rms: Math.sqrt(sum / data.length), peak });
        }, poll);
      }
      original.call(this, sink);
      probe.taps++;
      return result;
    } as typeof AudioNode.prototype.connect;
    for (const type of ['playing', 'pause', 'ended'] as const) {
      document.addEventListener(type, (event) => {
        if (event.target instanceof HTMLAudioElement) probe.events.push({ t: performance.now(), type, src: event.target.currentSrc });
      }, true);
    }
  }, { key: KEY, poll: POLL_MS });
}

export const readAudioProbe = (page: Page) =>
  page.evaluate((key) => (window as unknown as Record<string, Probe>)[key]!, KEY);

export async function audioEvent(page: Page, type: ProbeEvent['type'], src: string, timeout = 30_000) {
  const found = await page.waitForFunction(
    ({ key, type, src }) => (window as unknown as Record<string, Probe>)[key]!.events.find((event) => event.type === type && event.src === src),
    { key: KEY, type, src },
    { timeout }
  );
  return (await found.jsonValue()) as ProbeEvent;
}

/** `t` is on the page's own clock, the one every probe sample and event carries. */
export const waitForPageTime = (page: Page, t: number, timeout = 60_000) =>
  page.waitForFunction((until) => performance.now() >= until, t, { timeout });
