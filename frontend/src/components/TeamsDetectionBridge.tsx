'use client';

import { useEffect, useRef } from 'react';
import { usePathname, useRouter } from 'next/navigation';
import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { dispatchTeamsRecordingRequest } from '@/lib/teams-recording-requests';

interface RecordingRequestPayload {
  action: 'start' | 'stop';
  meeting_title?: string | null;
}

/**
 * App-wide link between the Rust Teams detector and the recording flow.
 * Detection and the popup run in Rust; this only starts detection when the
 * preference is on and forwards the popup's start/stop requests to the home
 * page, navigating there if another page is open.
 */
export function TeamsDetectionBridge() {
  const router = useRouter();
  const pathname = usePathname();
  const pathnameRef = useRef(pathname);
  pathnameRef.current = pathname;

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
    let unlisten: (() => void) | undefined;

    listen<RecordingRequestPayload>('teams-recording-request', (event) => {
      dispatchTeamsRecordingRequest({
        action: event.payload.action,
        meetingTitle: event.payload.meeting_title ?? undefined,
      });
      if (pathnameRef.current !== '/') {
        router.push('/');
      }
    }).then((fn) => {
      if (cancelled) fn();
      else unlisten = fn;
    });

    return () => {
      cancelled = true;
      unlisten?.();
    };
  }, [router]);

  return null;
}
