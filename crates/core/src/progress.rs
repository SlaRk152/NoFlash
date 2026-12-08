use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// The step of the whole process that is running now. The UI shows these in order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stage {
    Downloading,
    Verifying,
    Inspecting,
    CheckingSystem,
    ShrinkingVolume,
    CreatingPartition,
    Formatting,
    Extracting,
    ConfiguringBoot,
    Done,
}

#[derive(Debug, Clone)]
pub struct ProgressEvent {
    pub stage: Stage,
    /// Units done so far (usually bytes).
    pub done: u64,
    /// Total units, when known.
    pub total: Option<u64>,
    /// Short human-readable detail, in English.
    pub message: Option<String>,
}

impl ProgressEvent {
    pub fn new(stage: Stage) -> Self {
        Self { stage, done: 0, total: None, message: None }
    }

    pub fn with_progress(mut self, done: u64, total: Option<u64>) -> Self {
        self.done = done;
        self.total = total;
        self
    }

    pub fn with_message(mut self, message: impl Into<String>) -> Self {
        self.message = Some(message.into());
        self
    }
}

/// Receives progress from long operations. Called from worker threads.
pub trait ProgressSink: Send + Sync {
    fn report(&self, event: ProgressEvent);
}

/// A sink that ignores everything; handy in tests.
pub struct NoProgress;

impl ProgressSink for NoProgress {
    fn report(&self, _event: ProgressEvent) {}
}

impl<F: Fn(ProgressEvent) + Send + Sync> ProgressSink for F {
    fn report(&self, event: ProgressEvent) {
        self(event)
    }
}

/// Cooperative cancellation. Long operations check it between chunks and
/// return [`crate::Error::Cancelled`] once it is set.
#[derive(Debug, Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// Returns `Err(Cancelled)` if cancellation was requested.
    pub fn check(&self) -> crate::Result<()> {
        if self.is_cancelled() { Err(crate::Error::Cancelled) } else { Ok(()) }
    }
}
