//! Access to the credential store of the operating system: Credential Manager
//! (Windows), Keychain (macOS) or Secret Service (Linux).
//!
//! Passwords are never written to files of the program.

use bytestream_core::{Error, ErrorCode, Result};
use keyring::{Entry, Error as KeyringError};

/// Name under which the entries are listed in the credential store.
const SERVICE: &str = "com.autevico.bytestream";

/// Runs a blocking operation on the entry of one site.
///
/// The store may show a dialog and wait for the user (e.g. to unlock the
/// keychain), so it must not run on a thread of the async runtime.
async fn with_entry<T: Send + 'static>(
    site_id: &str,
    operation: impl FnOnce(Entry) -> std::result::Result<T, KeyringError> + Send + 'static,
) -> Result<std::result::Result<T, KeyringError>> {
    let account = format!("site:{site_id}");
    tokio::task::spawn_blocking(move || Entry::new(SERVICE, &account).and_then(operation))
        .await
        .map_err(crate::internal)
}

/// Saves the password of a site.
pub async fn save(site_id: &str, password: String) -> Result<()> {
    with_entry(site_id, move |entry| entry.set_password(&password)).await?.map_err(unavailable)
}

/// Loads the password of a site; `None` if there is none.
pub async fn load(site_id: &str) -> Result<Option<String>> {
    match with_entry(site_id, |entry| entry.get_password()).await? {
        Ok(password) => Ok(Some(password)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(error) => Err(unavailable(error)),
    }
}

/// Deletes the password of a site, if there is one.
pub async fn delete(site_id: &str) -> Result<()> {
    match with_entry(site_id, |entry| entry.delete_credential()).await? {
        Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
        Err(error) => Err(unavailable(error)),
    }
}

fn unavailable(error: KeyringError) -> Error {
    Error::new(ErrorCode::Keyring, error)
}
