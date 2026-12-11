import type { Locator, Page } from '@playwright/test';
import { PENDING_TESTIDS, TESTIDS } from './contract.js';

export interface TimedPlayer {
  currentTime: number;
  duration: number;
  paused: boolean;
}

export type SeekSurface = 'custom' | 'native';

export interface SeekTarget {
  fraction: number;
  surface: SeekSurface;
}

interface Box {
  x: number;
  y: number;
  width: number;
  height: number;
}

/**
 * the native timeline does not span the full element width
 * (play button and time labels flank it), so an exact timestamp cannot be
 * assumed from the click fraction.
 */
export function seekProofRegion(
  duration: number,
  fraction: number,
): { min: number; max: number } {
  return {
    min: duration * Math.max(0, fraction - 0.25),
    max: duration * Math.min(0.95, fraction + 0.4),
  };
}

export function resumeFloorAfterSeek(soughtPosition: number, duration: number): number {
  return Math.max(0, soughtPosition - duration * 0.05);
}

export function seekProofFailure(
  state: TimedPlayer,
  fraction: number,
  sawSeekedEvent: boolean,
): string | null {
  if (!sawSeekedEvent) {
    return (
      'No "seeked" event fired after acting on the player UI seek control ' +
      '(the seek did not happen, or playback did not reach a seekable position)'
    );
  }
  if (!state.paused) {
    return 'Playback did not stay paused after the seek — the state does not prove the sought position';
  }
  const region = seekProofRegion(state.duration, fraction);
  if (state.currentTime < region.min || state.currentTime > region.max) {
    return (
      `Post-seek position ${state.currentTime.toFixed(1)}s is outside the expected region ` +
      `${region.min.toFixed(1)}s..${region.max.toFixed(1)}s of a ${state.duration.toFixed(1)}s ` +
      `track for a ${fraction} seek`
    );
  }
  return null;
}

export function chooseSeekSurface(
  seekSliderUsable: boolean,
  nativeControlsPresent: boolean,
): SeekSurface | null {
  if (seekSliderUsable) return 'custom';
  if (nativeControlsPresent) return 'native';
  return null;
}

export function seekSurfaceFailure(
  seekSliderVisible: boolean,
  nativeControlsPresent: boolean,
): string {
  return (
    'No seekable player UI: the custom player-seek slider is unavailable ' +
    `(visible=${seekSliderVisible}) and the audio element renders no native ` +
    `controls (controls=${nativeControlsPresent}) — a non-seekable player ` +
    'cannot pass the play/seek milestone'
  );
}

export function fractionClickPoint(
  box: Box,
  fraction: number,
): { x: number; y: number } {
  const clamped = Math.min(0.98, Math.max(0.02, fraction));
  const maxInset = Math.max(0, box.width - 2);
  return {
    x: box.x + 1 + Math.min(maxInset, Math.round(box.width * clamped)),
    y: box.y + box.height / 2,
  };
}

/**
 * Native-controls toggle point: 16px in from the left edge (the
 * play/pause button in Chromium's audio controls), vertically centred.
 * Clicking a control element directly (`player.click()` at the centre)
 * lands on the CONTROL at that point — for the native player Playwright's
 * default centre point is on the timeline, NOT the play button, and only
 * seeks.
 */
export function nativeToggleClickPoint(box: Box): { x: number; y: number } {
  return { x: box.x + 16, y: box.y + box.height / 2 };
}

async function playerState(player: Locator): Promise<TimedPlayer> {
  return player.evaluate((el) => {
    const a = el as HTMLAudioElement;
    return { currentTime: a.currentTime, duration: a.duration, paused: a.paused };
  });
}

export async function waitForPaused(
  player: Locator,
  paused: boolean,
  timeout: number,
  message: string,
): Promise<TimedPlayer> {
  const start = Date.now();
  for (;;) {
    const state = await playerState(player);
    if (state.paused === paused) return state;
    if (Date.now() - start > timeout) {
      throw new Error(
        `${message} (paused=${state.paused}, position=${state.currentTime.toFixed(1)}s ` +
          `of ${state.duration.toFixed(1)}s)`,
      );
    }
    await new Promise((resolve) => setTimeout(resolve, 200));
  }
}

export async function togglePlayViaPlayerUi(page: Page, player: Locator): Promise<void> {
  const playPause = page.getByTestId(PENDING_TESTIDS.playerPlayPause);
  if ((await playPause.count()) > 0 && (await playPause.isVisible())) {
    await playPause.click();
    return;
  }
  const hasControls = await player.evaluate((el) => (el as HTMLAudioElement).controls);
  if (!hasControls) {
    throw new Error(seekSurfaceFailure(false, false));
  }
  await player.scrollIntoViewIfNeeded();
  const box = await player.boundingBox();
  if (!box) {
    throw new Error('The audio element has no bounding box — native transport controls are not rendered');
  }
  const point = nativeToggleClickPoint(box);
  await page.mouse.click(point.x, point.y);
}

export async function seekViaPlayerUi(
  page: Page,
  player: Locator,
  fraction: number,
): Promise<SeekTarget> {
  const slider = page.getByTestId(TESTIDS.playerSeek);
  const sliderVisible =
    (await slider.count()) > 0 ? await slider.isVisible() : false;
  const sliderEnabled = sliderVisible && (await slider.isEnabled());
  const hasControls = await player.evaluate((el) => (el as HTMLAudioElement).controls);
  const surface = chooseSeekSurface(sliderEnabled, hasControls);
  if (surface === null) {
    throw new Error(`${seekSurfaceFailure(sliderVisible, hasControls)} Custom slider enabled=${sliderEnabled}.`);
  }
  const target: SeekTarget = { fraction, surface };
  const seekControl = surface === 'custom' ? slider : player;
  await seekControl.scrollIntoViewIfNeeded();
  const box = await seekControl.boundingBox();
  if (!box) {
    throw new Error(`The ${surface} seek control has no bounding box — it is not rendered`);
  }
  const point = fractionClickPoint(box, fraction);
  await page.mouse.click(point.x, point.y);
  return target;
}
