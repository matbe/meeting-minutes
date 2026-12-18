//! Manual comparison of summary quality on real meetings.
//!
//! Runs the same inputs and the same pipeline as the app, reads a copy of the
//! database and writes every summary to a folder. It never changes the database.
//! The output holds meeting content, so keep the folder out of the repository.
//!
//! ```text
//! MEETILY_EVAL_DB         copy of meeting_minutes.sqlite
//! MEETILY_EVAL_APP_DATA   app data folder that holds models/summary
//! MEETILY_EVAL_MEETINGS   meeting ids, separated by commas
//! MEETILY_EVAL_OUT        output folder
//! MEETILY_EVAL_MODEL      optional, default: the model in the settings
//! MEETILY_EVAL_THRESHOLD  optional, tokens above which the transcript is split
//! MEETILY_EVAL_RUNS       optional, runs per meeting, default 2
//! MEETILY_LLAMA_HELPER    the llama-helper binary to use
//!
//! cargo test --release --features cuda --lib evaluate_summaries -- --ignored --nocapture
//! ```
//!
//! llama-helper prints token counts, speed and GPU layers to stderr.

use super::inputs::load_summary_inputs;
use super::language_detection::detect_summary_language;
use super::llm_client::LLMProvider;
use super::processor::{generate_meeting_summary, report_prompt_overhead};
use super::service::builtin_token_threshold;
use super::summary_engine::client::force_shutdown_sidecar;
use super::templates;
use crate::database::repositories::setting::SettingsRepository;
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::SqlitePool;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Instant;

fn required(name: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| panic!("{name} is not set"))
}

fn optional<T: std::str::FromStr>(name: &str) -> Option<T> {
    let value = std::env::var(name).ok()?;
    Some(value.parse().unwrap_or_else(|_| panic!("{name} is not valid")))
}

/// The template of the stored summary, so a run is comparable with what the app produced.
async fn stored_template_id(pool: &SqlitePool, meeting_id: &str) -> Option<String> {
    let result: Option<String> =
        sqlx::query_scalar("SELECT result FROM summary_processes WHERE meeting_id = ?")
            .bind(meeting_id)
            .fetch_optional(pool)
            .await
            .unwrap()
            .flatten();
    let result: serde_json::Value = serde_json::from_str(&result?).ok()?;
    Some(result.pointer("/english_cache/source/template_id")?.as_str()?.to_string())
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "manual: needs a database copy, a downloaded model and llama-helper"]
async fn evaluate_summaries() {
    let out = PathBuf::from(required("MEETILY_EVAL_OUT"));
    let app_data_dir = PathBuf::from(required("MEETILY_EVAL_APP_DATA"));
    let meetings = required("MEETILY_EVAL_MEETINGS");
    let runs = optional("MEETILY_EVAL_RUNS").unwrap_or(2);

    std::fs::create_dir_all(&out).unwrap();
    templates::set_bundled_templates_dir(
        Path::new(env!("CARGO_MANIFEST_DIR")).join("templates-generated"),
    );
    let pool = SqlitePoolOptions::new()
        .connect_with(
            SqliteConnectOptions::new()
                .filename(required("MEETILY_EVAL_DB"))
                .read_only(true)
                .immutable(true),
        )
        .await
        .unwrap();

    let model = match optional("MEETILY_EVAL_MODEL") {
        Some(model) => model,
        None => SettingsRepository::get_model_config(&pool).await.unwrap().unwrap().model,
    };
    let runs_path = out.join("runs.csv");
    let is_new = !runs_path.exists();
    let mut runs_file =
        std::fs::OpenOptions::new().create(true).append(true).open(&runs_path).unwrap();
    if is_new {
        writeln!(
            runs_file,
            "meeting,run,model,template,threshold,transcript_chars,notes_chars,chunks,seconds,summary_chars"
        )
        .unwrap();
    }

    for meeting_id in meetings.split(',').map(str::trim).filter(|id| !id.is_empty()) {
        // The text the app sent to the summarizer the last time
        let text: String =
            sqlx::query_scalar("SELECT transcript_text FROM transcript_chunks WHERE meeting_id = ?")
                .bind(meeting_id)
                .fetch_one(&pool)
                .await
                .unwrap();
        let template_id = stored_template_id(&pool, meeting_id)
            .await
            .unwrap_or_else(|| "standard_meeting".to_string());
        let template = templates::get_template(&template_id).unwrap();
        let inputs = load_summary_inputs(&pool, meeting_id, &text).await.unwrap();
        let language = detect_summary_language(&[inputs.transcript.clone()]).language;

        let threshold = optional("MEETILY_EVAL_THRESHOLD").unwrap_or_else(|| {
            builtin_token_threshold(&model, report_prompt_overhead(&template, &inputs.context, ""))
        });

        for run in 1..=runs {
            eprintln!("=== {meeting_id} run {run}/{runs}: {model}, {template_id}, threshold {threshold}");
            let start = Instant::now();
            let summary = generate_meeting_summary(
                &reqwest::Client::new(),
                &LLMProvider::BuiltInAI,
                &model,
                "",
                &inputs.transcript,
                &inputs.context,
                "",
                &template_id,
                &template,
                threshold,
                None,
                None,
                None,
                None,
                None,
                Some(&app_data_dir),
                None,
                None,
                language.as_deref(),
                None,
            )
            .await
            .unwrap();

            std::fs::write(out.join(format!("{meeting_id}-{run}.md")), &summary.final_markdown)
                .unwrap();
            writeln!(
                runs_file,
                "{meeting_id},{run},{model},{template_id},{threshold},{},{},{},{:.1},{}",
                inputs.transcript.chars().count(),
                inputs.context.notes.chars().count(),
                summary.successful_chunk_count,
                start.elapsed().as_secs_f64(),
                summary.final_markdown.chars().count()
            )
            .unwrap();
        }
    }

    force_shutdown_sidecar().await.unwrap();
}
