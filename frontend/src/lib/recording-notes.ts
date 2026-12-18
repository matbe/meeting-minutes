import { invoke } from '@tauri-apps/api/core';
import type { Block } from '@blocknote/core';

/**
 * Notes typed while recording live in sessionStorage until the meeting exists in
 * the database. They stay there afterwards, because the home page keeps showing
 * them until the next recording starts. The text that was saved last is kept next
 * to them, so old recording notes never overwrite later edits on the meeting page.
 */
const NOTES_MARKDOWN = 'recording_notes_markdown';
const NOTES_BLOCKS = 'recording_notes_blocks';
const MEETING_ID = 'current_recording_meeting_id';
const SAVED_MARKDOWN = 'recording_notes_saved_markdown';

export interface RecordingNotes {
  markdown: string;
  blocks?: Block[];
}

function readRecordingNotes(): RecordingNotes | null {
  const markdown = sessionStorage.getItem(NOTES_MARKDOWN);
  if (!markdown?.trim()) return null;

  let blocks: Block[] | undefined;
  try {
    blocks = JSON.parse(sessionStorage.getItem(NOTES_BLOCKS) ?? 'null') ?? undefined;
  } catch {
    // The Markdown is enough
  }
  return { markdown, blocks };
}

/** The recording notes of this meeting that are not in the database yet. */
export function getUnsavedRecordingNotes(meetingId: string): RecordingNotes | null {
  if (sessionStorage.getItem(MEETING_ID) !== meetingId) return null;
  const notes = readRecordingNotes();
  return notes && notes.markdown !== sessionStorage.getItem(SAVED_MARKDOWN) ? notes : null;
}

export function markRecordingNotesSaved(markdown: string): void {
  sessionStorage.setItem(SAVED_MARKDOWN, markdown);
}

/** Links the recording notes to the meeting that was just created and saves them. */
export async function saveRecordingNotes(meetingId: string): Promise<void> {
  sessionStorage.setItem(MEETING_ID, meetingId);
  const notes = getUnsavedRecordingNotes(meetingId);
  if (!notes) return;

  await invoke('api_save_meeting_notes', {
    meetingId,
    notesMarkdown: notes.markdown,
    notesJson: notes.blocks ? JSON.stringify(notes.blocks) : null,
  });
  markRecordingNotesSaved(notes.markdown);
}

export function clearRecordingNotes(): void {
  for (const key of [NOTES_MARKDOWN, NOTES_BLOCKS, MEETING_ID, SAVED_MARKDOWN]) {
    sessionStorage.removeItem(key);
  }
}
