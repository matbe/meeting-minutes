import { expect, test } from 'bun:test';
import { teamsStartMustWait, teamsStopOwnsPostProcessing } from '../../src/lib/teams-recording-requests';

test('a Teams stop post-processes only the recording it stopped', () => {
  expect(teamsStopOwnsPostProcessing('stopped')).toBe(true);
  // Another stop (button, tray, device loss) owns the shutdown and its processing.
  expect(teamsStopOwnsPostProcessing('already_stopping')).toBe(false);
  // Nothing is recording: nothing to process.
  expect(teamsStopOwnsPostProcessing('not_active')).toBe(false);
});

test('a Teams stop whose stop_recording call failed still processes what was recorded', () => {
  expect(teamsStopOwnsPostProcessing(undefined)).toBe(true);
});

test('a Teams start waits while the previous recording is being saved', () => {
  for (const status of ['stopping', 'processing', 'saving', 'completed'] as const) {
    expect(teamsStartMustWait(status)).toBe(true);
  }
  for (const status of ['idle', 'starting', 'recording', 'error'] as const) {
    expect(teamsStartMustWait(status)).toBe(false);
  }
});
