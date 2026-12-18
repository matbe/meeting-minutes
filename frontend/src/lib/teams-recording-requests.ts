/**
 * Hands Teams detection start/stop requests to the home page, which owns the
 * recording flow. A request that arrives while the home page is not mounted
 * is kept until it mounts (the bridge navigates there).
 */

import type { RecordingStatus } from '@/contexts/RecordingStateContext';
import type { StopOutcome } from '@/services/recordingService';

export interface TeamsRecordingRequest {
  action: 'start' | 'stop';
  meetingTitle?: string;
}

type Handler = (request: TeamsRecordingRequest) => void;

let pending: TeamsRecordingRequest | null = null;
let handler: Handler | null = null;

export function dispatchTeamsRecordingRequest(request: TeamsRecordingRequest) {
  if (handler) {
    handler(request);
  } else {
    pending = request;
  }
}

export function registerTeamsRecordingHandler(next: Handler): () => void {
  handler = next;
  if (pending) {
    const request = pending;
    pending = null;
    next(request);
  }
  return () => {
    if (handler === next) handler = null;
  };
}

const SAVING_STATUSES: `${RecordingStatus}`[] = ['stopping', 'processing', 'saving', 'completed'];

/**
 * Whether a start request has to wait: until the previous recording is saved
 * and back to idle, a start would clear its transcript.
 */
export function teamsStartMustWait(status: `${RecordingStatus}`): boolean {
  return SAVING_STATUSES.includes(status);
}

/**
 * Whether a Teams stop request runs the post-stop processing after its
 * `stop_recording` call. Only the call that stopped the recording owns that
 * work: on 'already_stopping' another stop owns it, on 'not_active' there is
 * nothing to process. A call that failed (no outcome) still processes what
 * was recorded.
 */
export function teamsStopOwnsPostProcessing(outcome: StopOutcome | undefined): boolean {
  return outcome === undefined || outcome === 'stopped';
}
