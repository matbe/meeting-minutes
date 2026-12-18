//! What the summarizer gets: the corrected transcript and the user's notes.
//!
//! The inputs are read from the database, so every run (generate, regenerate,
//! automatic) uses the same ones whatever the frontend sends.

use crate::database::repositories::{notes::NotesRepository, vocabulary::VocabularyRepository};
use crate::vocabulary_correction::apply_vocabulary_corrections;
use log::{error, info};
use sqlx::SqlitePool;

/// Holds private meeting content and has no `Debug` on purpose: log lengths only.
pub(crate) struct SummaryInputs {
    /// The transcript with the user's vocabulary corrections, as the transcript view shows it.
    pub transcript: String,
    /// The user's own notes as Markdown, empty when there are none.
    pub notes: String,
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

    info!(
        "Summary inputs for meeting_id {}: notes {} chars, vocabulary {} entries",
        meeting_id,
        notes.chars().count(),
        vocabulary.len()
    );

    Ok(SummaryInputs { transcript, notes })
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

        assert_eq!(inputs.notes, "- Ask about licensing");
    }

    #[tokio::test]
    async fn a_meeting_without_notes_gives_empty_notes() {
        let pool = pool_with_meeting().await;

        let inputs = load_summary_inputs(&pool, "meeting-1", "").await.unwrap();

        assert_eq!(inputs.notes, "");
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
