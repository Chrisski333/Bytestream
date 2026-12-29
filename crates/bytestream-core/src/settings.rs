//! User preferences that influence the engine.

use std::{path::PathBuf, sync::RwLock, time::Duration};

use serde::{Deserialize, Serialize};

use crate::rate::RateLimiter;

/// All preferences. Missing fields in older files are filled with defaults.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    /// Two letter language code or `auto` to follow the operating system.
    pub language: String,
    /// `system`, `light` or `dark`.
    pub theme: String,
    /// Simultaneous FTP/SFTP transfers.
    pub max_transfers: usize,
    /// Simultaneous HTTP downloads.
    pub max_downloads: usize,
    /// Default number of connections per HTTP download.
    pub download_connections: usize,
    /// How often a transfer is repeated after a connection problem.
    pub max_retries: u32,
    /// Seconds without any data before a connection is considered dead.
    pub timeout_seconds: u64,
    /// Limits in KiB/s; 0 = unlimited.
    pub download_limit_kib: u64,
    pub upload_limit_kib: u64,
    /// Copy the modification time of the source to the target file.
    pub preserve_timestamps: bool,
    /// Show files that are hidden by convention in the local list.
    pub show_hidden_files: bool,
    /// Target folder of new HTTP downloads and website copies.
    pub download_folder: PathBuf,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            theme: "system".into(),
            max_transfers: 2,
            max_downloads: 3,
            download_connections: 4,
            max_retries: 3,
            timeout_seconds: 30,
            download_limit_kib: 0,
            upload_limit_kib: 0,
            preserve_timestamps: true,
            show_hidden_files: false,
            download_folder: PathBuf::new(),
        }
    }
}

impl Settings {
    /// Forces all numbers into a sensible range.
    ///
    /// The file may have been edited by hand; zero transfers would silently
    /// block the queue and hundreds of connections would look like an attack.
    pub fn sanitized(mut self) -> Self {
        self.max_transfers = self.max_transfers.clamp(1, 10);
        self.max_downloads = self.max_downloads.clamp(1, 10);
        self.download_connections = self.download_connections.clamp(1, 16);
        self.max_retries = self.max_retries.min(99);
        self.timeout_seconds = self.timeout_seconds.clamp(5, 600);
        // 1 TiB/s as upper bound also rules out overflows in the conversion.
        self.download_limit_kib = self.download_limit_kib.min(1 << 30);
        self.upload_limit_kib = self.upload_limit_kib.min(1 << 30);
        self
    }

    /// The idle timeout as [`Duration`].
    pub fn timeout(&self) -> Duration {
        Duration::from_secs(self.timeout_seconds)
    }
}

/// Settings plus the bandwidth limiters derived from them, shared by all parts
/// of the engine.
pub struct SharedSettings {
    current: RwLock<Settings>,
    /// Limits everything received (FTP, HTTP and mirroring together).
    pub download_limiter: RateLimiter,
    /// Limits everything sent.
    pub upload_limiter: RateLimiter,
}

impl SharedSettings {
    pub fn new(settings: Settings) -> Self {
        let settings = settings.sanitized();
        Self {
            download_limiter: RateLimiter::new(settings.download_limit_kib * 1024),
            upload_limiter: RateLimiter::new(settings.upload_limit_kib * 1024),
            current: RwLock::new(settings),
        }
    }

    /// Returns a copy of the current settings.
    pub fn get(&self) -> Settings {
        self.current.read().unwrap().clone()
    }

    /// Replaces the settings; limits take effect immediately. Returns the
    /// values actually in use after range checks.
    pub fn set(&self, settings: Settings) -> Settings {
        let settings = settings.sanitized();
        self.download_limiter.set_limit(settings.download_limit_kib * 1024);
        self.upload_limiter.set_limit(settings.upload_limit_kib * 1024);
        *self.current.write().unwrap() = settings.clone();
        settings
    }
}
