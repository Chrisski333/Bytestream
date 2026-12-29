//! # Bytestream core
//!
//! The GUI independent engine of AUTEVICO Bytestream. It contains
//!
//! * [`remote`]   – FTP, FTPS and SFTP clients behind one common interface,
//! * [`transfer`] – the queue that uploads and downloads files over those protocols,
//! * [`download`] – the segmented HTTP(S) download manager,
//! * [`mirror`]   – the website copier (offline browser),
//! * [`trust`]    – remembered TLS certificates and SSH host keys.
//!
//! Nothing in this crate knows about Tauri. The engine reports everything that
//! happens through [`events::EventSink`], a plain callback. This keeps the
//! engine testable without a window and would allow other front ends.

pub mod download;
pub mod error;
pub mod events;
pub mod mirror;
pub mod names;
pub mod policy;
pub mod rate;
pub mod remote;
pub mod settings;
pub mod store;
pub mod transfer;
pub mod trust;

pub use error::{Error, ErrorCode, Result};

/// The `User-Agent` sent with HTTP requests unless a mirror project overrides it.
pub const USER_AGENT: &str = concat!("Bytestream/", env!("CARGO_PKG_VERSION"));

/// Selects the process wide TLS implementation.
///
/// Must be called once before any network function is used. Calling it again
/// is harmless; the first registration simply stays active.
pub fn init_crypto() {
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
}
