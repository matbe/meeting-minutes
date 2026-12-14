import { expect, test } from 'bun:test';
import { teamsStopOwnsPostProcessing } from '../../src/lib/teams-recording-requests';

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
