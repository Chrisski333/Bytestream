//! Remembered server identities.
//!
//! * TLS certificates are normally checked against the certificate store of the
//!   operating system. Certificates that fail this check (self-signed ones are
//!   common on FTP servers) can be accepted explicitly by the user.
//! * SSH has no certificate authorities. The first connection asks the user to
//!   confirm the key ("trust on first use"); later connections must present the
//!   same key.
//!
//! In both cases only the SHA-256 fingerprint is stored.

use std::{collections::BTreeMap, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

use crate::{Result, store};

/// Which kind of identity a prompt is about.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum TrustKind {
    Certificate,
    HostKey,
}

/// Information the user needs to decide whether to trust a server.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TrustPrompt {
    pub kind: TrustKind,
    /// Key under which the decision is stored, see [`endpoint`].
    pub endpoint: String,
    /// SHA-256 fingerprint of the presented certificate or key.
    pub fingerprint: String,
    /// Fingerprint trusted so far, if it differs from the presented one.
    pub previous: Option<String>,
    /// Certificate owner or key algorithm.
    pub subject: String,
    /// Certificate issuer; empty for SSH keys.
    pub issuer: String,
    /// Validity period of a certificate as Unix time.
    pub valid_from: Option<i64>,
    pub valid_until: Option<i64>,
    /// Why the automatic check failed (technical, untranslated).
    pub reason: String,
}

/// Builds the storage key, e.g. `tls:example.org:21` or `ssh:example.org:22`.
pub fn endpoint(scheme: &str, host: &str, port: u16) -> String {
    format!("{scheme}:{}:{port}", host.to_ascii_lowercase())
}

/// Persistent map from endpoint to trusted fingerprint.
pub struct TrustStore {
    path: Option<PathBuf>,
    entries: Mutex<BTreeMap<String, String>>,
}

impl TrustStore {
    /// Loads the store from a file, which may not exist yet.
    pub fn load(path: PathBuf) -> Self {
        Self { entries: Mutex::new(store::load_json(&path)), path: Some(path) }
    }

    /// Creates a store that is not saved; for tests.
    pub fn in_memory() -> Self {
        Self { entries: Mutex::default(), path: None }
    }

    /// Returns the trusted fingerprint of an endpoint.
    pub fn get(&self, endpoint: &str) -> Option<String> {
        self.entries.lock().unwrap().get(endpoint).cloned()
    }

    /// Remembers a fingerprint, replacing a previous one.
    pub fn trust(&self, endpoint: &str, fingerprint: &str) -> Result<()> {
        let mut entries = self.entries.lock().unwrap();
        entries.insert(endpoint.to_owned(), fingerprint.to_owned());
        match &self.path {
            Some(path) => store::save_json(path, &*entries),
            None => Ok(()),
        }
    }
}
