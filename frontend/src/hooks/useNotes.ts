import { useState, useCallback, useRef, useEffect } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Block } from '@blocknote/core';

interface MeetingNotesResponse {
  meeting_id: string;
  notes_markdown: string | null;
  notes_json: string | null;
}

interface UseNotesProps {
  meetingId: string | null;
  autoSaveDelay?: number; // debounce ms, default 1500
}

interface PendingNotes {
  meetingId: string;
  markdown: string;
  blocks?: Block[];
}

interface UseNotesReturn {
  notesMarkdown: string;
  notesBlocks: Block[] | null;
  isLoading: boolean;
  isSaving: boolean;
  isDirty: boolean;
  saveNotes: (markdown: string, blocks?: Block[], targetMeetingId?: string) => Promise<boolean>;
  updateNotes: (markdown: string, blocks?: Block[]) => void;
  /** Saves edits still waiting for the autosave now. Resolves to false when they could not be saved. */
  flushNotes: () => Promise<boolean>;
}

export function useNotes({ meetingId, autoSaveDelay = 1500 }: UseNotesProps): UseNotesReturn {
  const [notesMarkdown, setNotesMarkdown] = useState<string>('');
  const [notesBlocks, setNotesBlocks] = useState<Block[] | null>(null);
  const [isLoading, setIsLoading] = useState(false);
  const [isSaving, setIsSaving] = useState(false);
  const [isDirty, setIsDirty] = useState(false);

  const saveTimerRef = useRef<NodeJS.Timeout | null>(null);
  const currentMeetingIdRef = useRef<string | null>(null);
  const latestBlocksRef = useRef<Block[] | null>(null);
  // Edits not saved yet, with the meeting they belong to
  const pendingNotesRef = useRef<PendingNotes | null>(null);
  // Saves run one after another, so an older text can never land on top of a newer one
  const saveQueueRef = useRef<Promise<boolean>>(Promise.resolve(true));

  // Load notes when meetingId changes
  useEffect(() => {
    if (!meetingId) {
      if (saveTimerRef.current) {
        clearTimeout(saveTimerRef.current);
        saveTimerRef.current = null;
      }
      setNotesMarkdown('');
      setNotesBlocks(null);
      setIsDirty(false);
      currentMeetingIdRef.current = null;
      return;
    }

    // Don't reload if same meeting
    if (currentMeetingIdRef.current === meetingId) return;
    currentMeetingIdRef.current = meetingId;

    const loadNotes = async () => {
      setIsLoading(true);
      try {
        const response = await invoke<MeetingNotesResponse>('api_get_meeting_notes', {
          meetingId,
        });

        if (response.notes_json) {
          try {
            const blocks = JSON.parse(response.notes_json) as Block[];
            setNotesBlocks(blocks);
            latestBlocksRef.current = blocks;
          } catch {
            setNotesBlocks(null);
            latestBlocksRef.current = null;
          }
        } else {
          setNotesBlocks(null);
          latestBlocksRef.current = null;
        }

        setNotesMarkdown(response.notes_markdown ?? '');
        setIsDirty(false);
      } catch (error) {
        console.error('Failed to load meeting notes:', error);
        // Not a fatal error - just means no notes yet
        setNotesMarkdown('');
        setNotesBlocks(null);
        latestBlocksRef.current = null;
      } finally {
        setIsLoading(false);
      }
    };

    loadNotes();
  }, [meetingId]);

  // Save notes to database
  const saveNotes = useCallback(async (markdown: string, blocks?: Block[], targetMeetingId?: string) => {
    // Allow saving to a specific meeting ID (for recording notes that need to go to a specific meeting)
    // Falls back to the hook's meetingId if no target is specified
    const idToSaveTo = targetMeetingId || meetingId;
    if (!idToSaveTo) return false;

    setIsSaving(true);
    try {
      await invoke('api_save_meeting_notes', {
        meetingId: idToSaveTo,
        notesMarkdown: markdown || null,
        notesJson: blocks ? JSON.stringify(blocks) : null,
      });

      // Keep what the user typed while this save was running
      if (!pendingNotesRef.current) {
        if (currentMeetingIdRef.current === idToSaveTo) {
          setNotesMarkdown(markdown);
          setNotesBlocks(blocks ?? null);
          latestBlocksRef.current = blocks ?? null;
        }
        setIsDirty(false);
      }
      console.log('📝 Notes saved for meeting:', idToSaveTo);
      return true;
    } catch (error) {
      console.error('Failed to save meeting notes:', error);
      return false;
    } finally {
      setIsSaving(false);
    }
  }, [meetingId]);

  const flushNotes = useCallback((): Promise<boolean> => {
    if (saveTimerRef.current) {
      clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }

    const save = saveQueueRef.current.then(async () => {
      const pending = pendingNotesRef.current;
      if (!pending) return true;

      pendingNotesRef.current = null;
      const saved = await saveNotes(pending.markdown, pending.blocks, pending.meetingId);
      if (!saved && !pendingNotesRef.current) {
        pendingNotesRef.current = pending; // the next flush tries again
      }
      return saved;
    });
    saveQueueRef.current = save;
    return save;
  }, [saveNotes]);

  // Save what is still waiting when the meeting changes or the page closes
  useEffect(() => {
    return () => {
      void flushNotes();
    };
  }, [flushNotes]);

  // Update notes with debounced auto-save
  const updateNotes = useCallback((markdown: string, blocks?: Block[]) => {
    setNotesMarkdown(markdown);
    if (blocks) {
      setNotesBlocks(blocks);
      latestBlocksRef.current = blocks;
    }
    if (!meetingId) return;

    pendingNotesRef.current = {
      meetingId,
      markdown,
      blocks: latestBlocksRef.current ?? undefined,
    };
    setIsDirty(true);

    // Debounced auto-save
    if (saveTimerRef.current) {
      clearTimeout(saveTimerRef.current);
    }

    saveTimerRef.current = setTimeout(() => {
      void flushNotes();
    }, autoSaveDelay);
  }, [meetingId, flushNotes, autoSaveDelay]);

  return {
    notesMarkdown,
    notesBlocks,
    isLoading,
    isSaving,
    isDirty,
    saveNotes,
    updateNotes,
    flushNotes,
  };
}
