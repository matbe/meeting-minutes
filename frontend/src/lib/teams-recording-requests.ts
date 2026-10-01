/**
 * Hands Teams detection start/stop requests to the home page, which owns the
 * recording flow. A request that arrives while the home page is not mounted
 * is kept until it mounts (the bridge navigates there).
 */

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
