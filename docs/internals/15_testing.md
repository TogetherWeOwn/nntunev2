# Testing

## What to test

"Assert what the code's users can observe, so that the test fails when that behavior breaks and keeps passing when only the internals change." ([pstack](https://github.com/backnotprop/pstack/blob/main/skills/principle-test-behavior-not-implementation/SKILL.md))

## Where tests live

Tests sit next to the code they cover; for a full-browser `e2e/` journey, point `E2E_BASE_URL` at a `preview:site` PR preview (there is no staging deploy).

What a listener sees in any client is in the [playback reference](./16_playback_reference.md). Every client runs the same scenarios.
