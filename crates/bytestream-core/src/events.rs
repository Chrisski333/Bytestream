//! Notifications sent from the engine to the user interface.

use std::sync::Arc;

use serde::Serialize;

use crate::{download::DownloadItem, mirror::MirrorProgress, transfer::TransferItem};

/// Severity of a log line; also decides its colour in the user interface.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum LogLevel {
    Info,
    Success,
    Error,
}

/// One line of the message log.
///
/// `key` is a translation key (`log.<key>`); `args` are inserted into the
/// translated text. Secrets must never be passed as argument.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub level: LogLevel,
    /// Name of the connection or project the message belongs to.
    pub source: String,
    pub key: &'static str,
    pub args: Vec<String>,
}

/// Everything the engine reports.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum CoreEvent {
    Log(LogEntry),
    /// New or changed entries of the FTP/SFTP transfer queue.
    Transfers(Vec<TransferItem>),
    /// Identifiers of entries removed from the transfer queue.
    TransfersRemoved(Vec<u64>),
    /// New or changed HTTP downloads.
    Downloads(Vec<DownloadItem>),
    /// Progress of a running website copy.
    Mirror(MirrorProgress),
}

/// Cheaply cloneable callback receiving all [`CoreEvent`]s.
#[derive(Clone)]
pub struct EventSink(Arc<dyn Fn(CoreEvent) + Send + Sync>);

impl EventSink {
    /// Wraps a callback. It is called from worker tasks and must not block.
    pub fn new(callback: impl Fn(CoreEvent) + Send + Sync + 'static) -> Self {
        Self(Arc::new(callback))
    }

    /// A sink that discards everything; useful in tests.
    pub fn null() -> Self {
        Self::new(|_| {})
    }

    /// Delivers one event.
    pub fn send(&self, event: CoreEvent) {
        (self.0)(event);
    }

    /// Convenience function for writing to the message log.
    pub fn log(&self, level: LogLevel, source: &str, key: &'static str, args: &[&str]) {
        self.send(CoreEvent::Log(LogEntry {
            level,
            source: source.to_owned(),
            key,
            args: args.iter().map(ToString::to_string).collect(),
        }));
    }
}
