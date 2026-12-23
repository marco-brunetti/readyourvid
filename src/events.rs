//! Typed pipeline events, the contract shared by the CLI and the SSE endpoint.
//!
//! Names follow `SPEC.md` section 9: `stage`, `summary`, `key_points`, `section`, `done`, plus
//! `error`. The pipeline emits them in order as each piece becomes available; a consumer renders
//! or forwards them without touching the generation code.

use serde::{Deserialize, Serialize};

use crate::article::Usage;

/// The channel a generator uses to report progress.
pub type EventSender = tokio::sync::mpsc::UnboundedSender<Event>;

/// One phase of the pipeline, reported before its work starts.
///
/// Each variant serializes to a stable snake_case string so a page can map it to a label. The
/// order matches the pipeline: read, structure, summary, key points, sections, ready.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Fetching the video metadata and captions.
    ReadingTranscript,
    /// Asking the model to propose the section structure.
    ProposingStructure,
    /// Writing the summary.
    Summarising,
    /// Writing the key points.
    KeyPoints,
    /// Writing the per-section prose.
    WritingSections,
    /// The article is complete.
    Ready,
}

/// One observable step of article generation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum Event {
    /// The pipeline reached a new stage. The work for that stage starts after this event.
    Stage { stage: Stage },
    /// The article summary is ready.
    Summary { summary: String },
    /// The article key points are ready.
    KeyPoints { key_points: Vec<String> },
    /// One section's prose is ready. `index` is one-based and `total` is the section count.
    Section {
        index: usize,
        total: usize,
        title: String,
        start: f64,
        end: f64,
        prose: String,
    },
    /// Every section finished successfully. `usage` is this article's usage; `session` is the
    /// process-wide total across completed generations.
    Done { usage: Usage, session: Usage },
    /// Generation failed. The message is a browser-safe text, free of local paths and raw child
    /// output; the CLI prints the verbatim error instead.
    Error { message: String },
}

impl Event {
    /// True for the events that end a generation, successfully or not.
    pub fn is_terminal(&self) -> bool {
        matches!(self, Self::Done { .. } | Self::Error { .. })
    }
}
