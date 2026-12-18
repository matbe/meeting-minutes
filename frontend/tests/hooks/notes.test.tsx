import { afterAll, afterEach, beforeEach, describe, expect, mock, test } from 'bun:test';
import { act, create, type ReactTestRenderer } from 'react-test-renderer';

type Saved = { meetingId: string; notesMarkdown: string | null };
let saved: Saved[] = [];
let saveNotesCommand: (args: Saved) => Promise<void>;
const originalCore = { ...await import('@tauri-apps/api/core') };
afterAll(() => { mock.module('@tauri-apps/api/core', () => originalCore); });
mock.module('@tauri-apps/api/core', () => ({
  ...originalCore,
  invoke: async (command: string, args: Record<string, unknown>) => {
    if (command === 'api_get_meeting_notes') {
      return { meeting_id: args.meetingId, notes_markdown: null, notes_json: null };
    }
    if (command === 'api_save_meeting_notes') return saveNotesCommand(args as Saved);
    throw new Error(`Unexpected command: ${command}`);
  },
}));
const { useNotes } = await import('../../src/hooks/useNotes');

let notes: ReturnType<typeof useNotes>;
function Notes({ meetingId }: { meetingId: string }) {
  notes = useNotes({ meetingId, autoSaveDelay: 60_000 });
  return <output>{notes.notesMarkdown}</output>;
}

let renderer: ReactTestRenderer;
async function show(meetingId: string) {
  await act(async () => {
    const view = <Notes meetingId={meetingId} />;
    if (renderer) renderer.update(view); else renderer = create(view);
  });
}
beforeEach(async () => {
  saved = [];
  saveNotesCommand = async args => { saved.push(args); };
  renderer = undefined as unknown as ReactTestRenderer;
  await show('meeting-a');
});
afterEach(async () => { await act(async () => renderer.unmount()); });

describe('notes waiting for the autosave', () => {
  test('are saved by a flush without waiting for the delay', async () => {
    await act(async () => notes.updateNotes('Ask about licensing'));
    expect(saved).toHaveLength(0);

    let result: boolean | undefined;
    await act(async () => { result = await notes.flushNotes(); });

    expect(result).toBe(true);
    expect(saved.map(s => s.notesMarkdown)).toEqual(['Ask about licensing']);
  });

  test('a flush with nothing to save does not write', async () => {
    await act(async () => { await notes.flushNotes(); });
    expect(saved).toHaveLength(0);
  });

  test('are saved when the page closes', async () => {
    await act(async () => notes.updateNotes('Typed just before leaving'));
    await act(async () => renderer.unmount());
    expect(saved.map(s => s.notesMarkdown)).toEqual(['Typed just before leaving']);
  });

  test('stay with their own meeting when another one is opened', async () => {
    await act(async () => notes.updateNotes('Belongs to A'));
    await show('meeting-b');
    expect(saved.map(s => [s.meetingId, s.notesMarkdown])).toEqual([['meeting-a', 'Belongs to A']]);
  });

  test('a flush waits for a running save and then writes the newer text', async () => {
    let finishFirst!: () => void;
    saveNotesCommand = args => new Promise(resolve => {
      finishFirst = () => { saved.push(args); resolve(); };
    });
    await act(async () => notes.updateNotes('first'));
    let first!: Promise<boolean>;
    await act(async () => { first = notes.flushNotes(); });

    saveNotesCommand = async args => { saved.push(args); };
    await act(async () => notes.updateNotes('second'));
    await act(async () => {
      const second = notes.flushNotes();
      finishFirst();
      await Promise.all([first, second]);
    });

    expect(saved.map(s => s.notesMarkdown)).toEqual(['first', 'second']);
    expect(JSON.stringify(renderer.toJSON())).toContain('second');
  });

  test('a failed save is reported and tried again by the next flush', async () => {
    const consoleError = console.error;
    console.error = () => {};
    saveNotesCommand = async () => { throw new Error('Database is locked'); };
    await act(async () => notes.updateNotes('Keep me'));
    let result: boolean | undefined;
    await act(async () => { result = await notes.flushNotes(); });
    console.error = consoleError;
    expect(result).toBe(false);

    saveNotesCommand = async args => { saved.push(args); };
    await act(async () => { result = await notes.flushNotes(); });
    expect(result).toBe(true);
    expect(saved.map(s => s.notesMarkdown)).toEqual(['Keep me']);
  });
});
