-- Index transcripts by meeting so per-meeting lookups and the paginated
-- ORDER BY audio_start_time query no longer scan and sort the whole table.
CREATE INDEX IF NOT EXISTS idx_transcripts_meeting_start ON transcripts(meeting_id, audio_start_time);
