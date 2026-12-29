//! The error type shared by the whole engine.
//!
//! Errors are shown to users in six languages. The engine therefore never
//! produces finished sentences: it returns a stable, machine readable
//! [`ErrorCode`], which the user interface translates, plus an optional
//! technical detail (for example the reply of the server) that is shown as is.

use serde::{Deserialize, Serialize};

use crate::trust::TrustPrompt;

/// Result alias used throughout the engine.
pub type Result<T, E = Error> = std::result::Result<T, E>;

/// Every category of failure the user interface can translate.
///
/// When adding a variant, add `error.<camelCaseName>` to all language files.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ErrorCode {
    /// Reading or writing a local file failed.
    Io,
    /// The connection could not be established or was lost.
    Connection,
    /// The other side did not answer in time.
    Timeout,
    /// User name, password or key was rejected.
    Auth,
    /// The file or folder does not exist.
    NotFound,
    /// The server or the operating system denied access.
    PermissionDenied,
    /// A file with that name exists already.
    AlreadyExists,
    /// The server answered in an unexpected way.
    Protocol,
    /// The encrypted connection could not be established.
    Tls,
    /// The server certificate is not trusted by the operating system.
    UntrustedCertificate,
    /// The SSH host key has never been seen before.
    UnknownHostKey,
    /// The SSH host key differs from the remembered one.
    HostKeyChanged,
    /// The user supplied an invalid value.
    InvalidInput,
    /// An HTTP server answered with an error status.
    Http,
    /// The downloaded file does not match the expected checksum.
    ChecksumMismatch,
    /// The file changed on the server while it was downloaded.
    RemoteChanged,
    /// The operation was cancelled.
    Cancelled,
    /// The session does not exist (any more).
    NotConnected,
    /// The password store of the operating system is not available.
    Keyring,
    /// A bug or an unforeseen situation.
    Internal,
}

/// An error consisting of a translatable code and a technical detail.
#[derive(Debug, Clone, Serialize, Deserialize, thiserror::Error)]
#[error("{code:?}: {detail}")]
#[serde(rename_all = "camelCase")]
pub struct Error {
    /// Category, translated by the user interface.
    pub code: ErrorCode,
    /// Untranslated technical information; may be empty.
    pub detail: String,
    /// Set when the user can resolve the error by trusting a server identity.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trust: Option<Box<TrustPrompt>>,
}

impl Error {
    /// Creates an error from a code and anything printable.
    pub fn new(code: ErrorCode, detail: impl std::fmt::Display) -> Self {
        Self { code, detail: detail.to_string(), trust: None }
    }

    /// Shorthand for the frequently needed "cancelled" error.
    pub fn cancelled() -> Self {
        Self::new(ErrorCode::Cancelled, "")
    }

    /// Shorthand for invalid user input.
    pub fn invalid(detail: impl std::fmt::Display) -> Self {
        Self::new(ErrorCode::InvalidInput, detail)
    }

    /// Creates an error asking the user to verify a server identity.
    pub fn trust(code: ErrorCode, prompt: TrustPrompt) -> Self {
        Self { code, detail: prompt.reason.clone(), trust: Some(Box::new(prompt)) }
    }

    /// Whether repeating the operation later has a realistic chance of success.
    ///
    /// A wrong password does not become right by trying again – and repeated
    /// attempts may even lock the account – whereas a broken connection often
    /// recovers.
    pub fn is_transient(&self) -> bool {
        matches!(self.code, ErrorCode::Connection | ErrorCode::Timeout)
    }
}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Self {
        use std::io::ErrorKind as Kind;
        let code = match error.kind() {
            Kind::NotFound => ErrorCode::NotFound,
            Kind::PermissionDenied => ErrorCode::PermissionDenied,
            Kind::AlreadyExists => ErrorCode::AlreadyExists,
            Kind::TimedOut => ErrorCode::Timeout,
            Kind::ConnectionRefused
            | Kind::ConnectionReset
            | Kind::ConnectionAborted
            | Kind::BrokenPipe
            | Kind::NotConnected
            | Kind::HostUnreachable
            | Kind::NetworkUnreachable
            | Kind::UnexpectedEof => ErrorCode::Connection,
            _ => ErrorCode::Io,
        };
        Self::new(code, error)
    }
}

impl From<reqwest::Error> for Error {
    fn from(error: reqwest::Error) -> Self {
        let code = if error.is_timeout() {
            ErrorCode::Timeout
        } else if error.is_builder() {
            ErrorCode::InvalidInput
        } else if error.is_status() {
            ErrorCode::Http
        } else {
            ErrorCode::Connection
        };
        // The interesting part ("certificate expired", "dns error") is hidden
        // in the source chain, so the whole chain is joined. The URL is dropped
        // because it may contain access tokens.
        let error = error.without_url();
        let mut detail = error.to_string();
        let mut source = std::error::Error::source(&error);
        while let Some(inner) = source {
            detail = format!("{detail}: {inner}");
            source = inner.source();
        }
        Self::new(code, detail)
    }
}

impl From<url::ParseError> for Error {
    fn from(error: url::ParseError) -> Self {
        Self::invalid(error)
    }
}
