'use client';

import { useEffect, useRef } from 'react';
import { usePathname, useRouter } from 'next/navigation';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { toast } from 'sonner';
import { useRecordingState } from '@/contexts/RecordingStateContext';
import {
  dispatchTeamsRecordingRequest,
  teamsStartMustWait,
  type TeamsRecordingRequest,
} from '@/lib/teams-recording-requests';

interface RecordingRequestPayload {
  action: 'start' | 'stop';
  meeting_title?: string | null;
}

/**
 * App-wide link between the Rust Teams detector and the recording flow.
 * Detection and the popup run in Rust; this only starts detection when the
 * preference is on and forwards the popup's start/stop requests to the home
 * page, navigating there if another page is open. A start waits until the
 * previous recording is saved.
 */
export function TeamsDetectionBridge() {
  const router = useRouter();
  const pathname = usePathname();
  const pathnameRef = useRef(pathname);
  pathnameRef.current = pathname;
  const { status } = useRecordingState();
  const statusRef = useRef(status);
  statusRef.current = status;
  const waitingStartRef = useRef<TeamsRecordingRequest | null>(null);

  useEffect(() => {
    const init = async () => {
      try {
        const { Store } = await import('@tauri-apps/plugin-store');
        const store = await Store.load('preferences.json');
        if ((await store.get<boolean>('teams_detection_enabled')) ?? false) {
          await invoke('start_teams_detection');
        }
      } catch (err) {
        console.error('Failed to start Teams detection:', err);
      }
    };
    init();
  }, []);

  useEffect(() => {
    let cancelled = false;
    const unlisteners: (() => void)[] = [];
    const keep = (unlisten: () => void) => {
      if (cancelled) unlisten();
      else unlisteners.push(unlisten);
    };

    listen<RecordingRequestPayload>('teams-recording-request', (event) => {
      const request: TeamsRecordingRequest = {
        action: event.payload.action,
        meetingTitle: event.payload.meeting_title ?? undefined,
      };
      if (request.action === 'start' && teamsStartMustWait(statusRef.current)) {
        waitingStartRef.current = request;
        toast.info('Recording starts as soon as the previous meeting is saved');
        return;
      }
      dispatchTeamsRecordingRequest(request);
      if (pathnameRef.current !== '/') {
        router.push('/');
      }
    }).then(keep);

    // Nothing left to record
    listen('teams-meeting-ended', () => {
      waitingStartRef.current = null;
    }).then(keep);

    return () => {
      cancelled = true;
      unlisteners.forEach((unlisten) => unlisten());
    };
  }, [router]);

  useEffect(() => {
    const request = waitingStartRef.current;
    if (!request || teamsStartMustWait(status)) return;
    waitingStartRef.current = null;
    dispatchTeamsRecordingRequest(request);
    // Always: the finished recording is just opening its meeting page
    router.push('/');
  }, [status, router]);

  return null;
}
