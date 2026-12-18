//! What the summarizer gets: the corrected transcript, the user's notes and the meeting facts.
//!
//! The inputs are read from the database, so every run (generate, regenerate,
//! automatic) uses the same ones whatever the frontend sends.

use crate::database::repositories::{
    meeting::MeetingsRepository, notes::NotesRepository, vocabulary::VocabularyRepository,
};
use crate::summary::metadata::is_imported_recording;
use crate::vocabulary_correction::apply_vocabulary_corrections;
use chrono::Local;
use log::{error, info};
use sqlx::SqlitePool;
use std::path::Path;

/// Part of the cache key: raise it when the summary prompts change.
const PROMPT_VERSION: u32 = 1;

/// Keeps a large vocabulary from crowding out the transcript.
const MAX_GLOSSARY_TERMS: usize = 100;

/// Holds private meeting content and has no `Debug` on purpose: log lengths only.
pub(crate) struct SummaryInputs {
    /// The transcript with the user's vocabulary corrections, as the transcript view shows it.
    pub transcript: String,
    pub context: MeetingContext,
}

/// What is known about the meeting besides the transcript. Empty parts are left out of the prompt.
#[derive(Default)]
pub(crate) struct MeetingContext {
    /// Date and duration, one per line.
    pub info: String,
    /// The user's own notes as Markdown.
    pub notes: String,
    /// Correct spellings from the vocabulary, separated by commas.
    pub glossary: String,
}

impl MeetingContext {
    pub fn to_prompt_blocks(&self) -> String {
        let mut blocks = String::new();
        push_prompt_block(&mut blocks, "meeting_info", &self.info);
        push_prompt_block(&mut blocks, "meeting_notes", &self.notes);
        push_prompt_block(&mut blocks, "glossary", &self.glossary);
        blocks
    }

    /// Changes whenever the prompt would, so a cached summary is never reused for other inputs.
    pub fn cache_key(&self) -> String {
        format!("v{PROMPT_VERSION}\n{}", self.to_prompt_blocks())
    }
}

pub(crate) fn push_prompt_block(prompt: &mut String, tag: &str, content: &str) {
    if !content.is_empty() {
        prompt.push_str(&format!("<{tag}>\n{content}\n</{tag}>\n\n"));
    }
}

async fn read_meeting_info(pool: &SqlitePool, meeting_id: &str) -> Result<String, sqlx::Error> {
    let mut lines = Vec::new();

    // The title is left out: after a summary it is the model's own earlier title
    if let Some(meeting) = MeetingsRepository::get_meeting_metadata(pool, meeting_id).await? {
        let imported = meeting
            .folder_path
            .is_some_and(|folder| is_imported_recording(Path::new(&folder)));
        if !imported {
            let date = meeting.created_at.0.with_timezone(&Local);
            lines.push(format!("Date: {}", date.format("%A, %-d %B %Y")));
        }
    }

    let seconds: Option<f64> =
        sqlx::query_scalar("SELECT MAX(audio_end_time) FROM transcripts WHERE meeting_id = ?")
            .bind(meeting_id)
            .fetch_one(pool)
            .await?;
    if let Some(seconds) = seconds.filter(|seconds| *seconds > 0.0) {
        lines.push(format!("Duration: {} minutes", (seconds / 60.0).round().max(1.0)));
    }

    Ok(lines.join("\n"))
}

pub(crate) async fn load_summary_inputs(
    pool: &SqlitePool,
    meeting_id: &str,
    transcript: &str,
) -> Result<SummaryInputs, String> {
    let notes = NotesRepository::get_notes(pool, meeting_id)
        .await
        .map_err(|e| {
            error!("Failed to read notes for meeting_id {}: {}", meeting_id, e);
            "Could not read the meeting notes. Please try again.".to_string()
        })?
        .and_then(|note| note.notes_markdown)
        .map(|markdown| markdown.trim().to_string())
        .unwrap_or_default();

    let vocabulary = VocabularyRepository::get_all_enabled_entries(pool)
        .await
        .map_err(|e| {
            error!("Failed to read the vocabulary: {}", e);
            "Could not read the vocabulary. Please try again.".to_string()
        })?;
    let transcript = apply_vocabulary_corrections(transcript, &vocabulary);

    let info = read_meeting_info(pool, meeting_id).await.map_err(|e| {
        error!("Failed to read meeting details for meeting_id {}: {}", meeting_id, e);
        "Could not read the meeting details. Please try again.".to_string()
    })?;
    let glossary = vocabulary
        .iter()
        .take(MAX_GLOSSARY_TERMS)
        .map(|entry| entry.term.trim())
        .filter(|term| !term.is_empty())
        .collect::<Vec<_>>()
        .join(", ");

    info!(
        "Summary inputs for meeting_id {}: notes {} chars, vocabulary {} entries",
        meeting_id,
        notes.chars().count(),
        vocabulary.len()
    );

    Ok(SummaryInputs {
        transcript,
        context: MeetingContext { info, notes, glossary },
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn pool_with_meeting() -> SqlitePool {
        // One connection: every connection to `:memory:` is its own database
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect("sqlite::memory:")
            .await
            .unwrap();
        sqlx::migrate!("./migrations").run(&pool).await.unwrap();
        sqlx::query("INSERT INTO meetings (id, title, created_at, updated_at) VALUES (?, ?, ?, ?)")
            .bind("meeting-1")
            .bind("Test meeting")
            .bind("2026-01-01T10:00:00+00:00")
            .bind("2026-01-01T10:00:00+00:00")
            .execute(&pool)
            .await
            .unwrap();
        pool
    }

    #[tokio::test]
    async fn inputs_contain_the_saved_notes() {
        let pool = pool_with_meeting().await;
        NotesRepository::save_notes(&pool, "meeting-1", Some("\n- Ask about licensing\n"), None)
            .await
            .unwrap();

        let inputs = load_summary_inputs(&pool, "meeting-1", "").await.unwrap();

        assert_eq!(inputs.context.notes, "- Ask about licensing");
    }

    #[tokio::test]
    async fn a_meeting_without_notes_gives_empty_notes() {
        let pool = pool_with_meeting().await;

        let inputs = load_summary_inputs(&pool, "meeting-1", "").await.unwrap();

        assert_eq!(inputs.context.notes, "");
        assert!(!inputs.context.to_prompt_blocks().contains("meeting_notes"));
    }

    #[tokio::test]
    async fn the_context_has_date_duration_and_glossary() {
        let pool = pool_with_meeting().await;
        sqlx::query(
            "INSERT INTO transcripts (id, meeting_id, transcript, timestamp, audio_end_time) \
             VALUES ('t1', 'meeting-1', 'Hello', '00:00', 2581.0)",
        )
        .execute(&pool)
        .await
        .unwrap();
        let set = VocabularyRepository::create_set(&pool, "Products", None, true).await.unwrap();
        for (id, term) in [("1", "Kubernetes"), ("2", "OAuth")] {
            sqlx::query(
                "INSERT INTO vocabulary_entries (id, vocabulary_set_id, term, enabled) VALUES (?, ?, ?, 1)",
            )
            .bind(id)
            .bind(&set)
            .bind(term)
            .execute(&pool)
            .await
            .unwrap();
        }

        let blocks = load_summary_inputs(&pool, "meeting-1", "")
            .await
            .unwrap()
            .context
            .to_prompt_blocks();

        assert!(blocks.contains("January 2026"), "{blocks}");
        assert!(blocks.contains("Duration: 43 minutes"), "{blocks}");
        assert!(blocks.contains("<glossary>\nKubernetes, OAuth\n</glossary>"), "{blocks}");
        assert!(!blocks.contains("Test meeting"), "{blocks}");
    }

    #[tokio::test]
    async fn an_imported_recording_has_no_meeting_date() {
        let pool = pool_with_meeting().await;
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("metadata.json"), r#"{"source":"import"}"#).unwrap();
        sqlx::query("UPDATE meetings SET folder_path = ?")
            .bind(folder.path().to_string_lossy().to_string())
            .execute(&pool)
            .await
            .unwrap();

        let inputs = load_summary_inputs(&pool, "meeting-1", "").await.unwrap();

        assert_eq!(inputs.context.info, "");
    }

    #[test]
    fn the_cache_key_follows_every_part_of_the_context() {
        let key = |info: &str, notes: &str, glossary: &str| {
            MeetingContext {
                info: info.to_string(),
                notes: notes.to_string(),
                glossary: glossary.to_string(),
            }
            .cache_key()
        };
        let base = key("a", "b", "c");
        assert_ne!(base, key("x", "b", "c"));
        assert_ne!(base, key("a", "x", "c"));
        assert_ne!(base, key("a", "b", "x"));
    }

    #[tokio::test]
    async fn the_transcript_gets_the_vocabulary_corrections() {
        let pool = pool_with_meeting().await;
        let set = VocabularyRepository::create_set(&pool, "Products", None, true).await.unwrap();
        sqlx::query(
            "INSERT INTO vocabulary_entries (id, vocabulary_set_id, term, alternatives, enabled) \
             VALUES ('1', ?, 'Kubernetes', '[\"cooper netties\"]', 1)",
        )
        .bind(&set)
        .execute(&pool)
        .await
        .unwrap();

        let inputs = load_summary_inputs(&pool, "meeting-1", "[00:01] Cooper Netties is down")
            .await
            .unwrap();

        assert_eq!(inputs.transcript, "[00:01] Kubernetes is down");
    }
}
