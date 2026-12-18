import { afterEach, beforeEach, describe, expect, test } from 'bun:test';
import {
  clearRecordingNotes, getUnsavedRecordingNotes, markRecordingNotesSaved, saveRecordingNotes,
} from '../../src/lib/recording-notes';

type SaveArgs = { meetingId: string; notesMarkdown: string; notesJson: string | null };
let saved: SaveArgs[] = [];
let failSave = false;
const originals = ['sessionStorage', 'window'].map(name =>
  [name, Object.getOwnPropertyDescriptor(globalThis, name)] as const);
const define = (name: string, value: unknown) =>
  Object.defineProperty(globalThis, name, { configurable: true, writable: true, value });

beforeEach(() => {
  const values = new Map<string, string>();
  define('sessionStorage', {
    getItem: (key: string) => values.get(key) ?? null,
    setItem: (key: string, value: string) => { values.set(key, value); },
    removeItem: (key: string) => { values.delete(key); },
  });
  // Stub Tauri itself: module mocks are shared between test files and can be bound already
  define('window', { __TAURI_INTERNALS__: {
    invoke: async (command: string, args: SaveArgs) => {
      if (command !== 'api_save_meeting_notes') throw new Error(`Unexpected command: ${command}`);
      if (failSave) throw new Error('Database is locked');
      saved.push(args);
    },
  } });
  saved = [];
  failSave = false;
});
afterEach(() => {
  for (const [name, descriptor] of originals) {
    if (descriptor) Object.defineProperty(globalThis, name, descriptor);
    else Reflect.deleteProperty(globalThis, name);
  }
});
const type = (markdown: string) => sessionStorage.setItem('recording_notes_markdown', markdown);

describe('recording notes', () => {
  test('are saved to the new meeting when the recording stops', async () => {
    type('Ask about licensing');
    sessionStorage.setItem('recording_notes_blocks', '[{"id":"1"}]');
    await saveRecordingNotes('meeting-a');

    expect(saved).toEqual([
      { meetingId: 'meeting-a', notesMarkdown: 'Ask about licensing', notesJson: '[{"id":"1"}]' },
    ]);
  });

  test('are not offered again after they were saved', async () => {
    type('Ask about licensing');
    await saveRecordingNotes('meeting-a');
    expect(getUnsavedRecordingNotes('meeting-a')).toBeNull();
  });

  test('typed after the stop are still picked up, once', async () => {
    type('Before the stop');
    await saveRecordingNotes('meeting-a');
    type('Before the stop, and after');

    expect(getUnsavedRecordingNotes('meeting-a')?.markdown).toBe('Before the stop, and after');
    markRecordingNotesSaved('Before the stop, and after');
    expect(getUnsavedRecordingNotes('meeting-a')).toBeNull();
  });

  test('are kept for the next try when saving fails', async () => {
    type('Keep me');
    failSave = true;
    await expect(saveRecordingNotes('meeting-a')).rejects.toThrow('Database is locked');
    expect(getUnsavedRecordingNotes('meeting-a')?.markdown).toBe('Keep me');
  });

  test('never go to another meeting', async () => {
    type('Belongs to A');
    await saveRecordingNotes('meeting-a');
    type('Belongs to A, changed');
    expect(getUnsavedRecordingNotes('meeting-b')).toBeNull();
  });

  test('of a running recording belong to no meeting yet', () => {
    type('Still recording');
    expect(getUnsavedRecordingNotes('meeting-a')).toBeNull();
  });

  test('with the same text as the previous recording are saved again', async () => {
    type('Agenda');
    await saveRecordingNotes('meeting-a');
    clearRecordingNotes();
    type('Agenda');
    await saveRecordingNotes('meeting-b');
    expect(saved.map(s => s.meetingId)).toEqual(['meeting-a', 'meeting-b']);
  });

  test('that are empty are not saved', async () => {
    type('  \n');
    await saveRecordingNotes('meeting-a');
    expect(saved).toHaveLength(0);
  });
});
