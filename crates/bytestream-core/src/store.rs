//! Loading and saving of small JSON files.

use std::{fs, io::Write, path::Path};

use serde::{Serialize, de::DeserializeOwned};

use crate::Result;

/// Writes `value` atomically.
///
/// The data goes to a temporary file first, which then replaces the old one.
/// A crash or power failure can therefore never leave a half written file.
pub fn save_json<T: Serialize + ?Sized>(path: &Path, value: &T) -> Result<()> {
    let folder = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(folder)?;
    // `tempfile` creates files readable by the current user only.
    let mut file = tempfile::NamedTempFile::new_in(folder)?;
    let json = serde_json::to_vec_pretty(value)
        .map_err(|e| crate::Error::new(crate::ErrorCode::Internal, e))?;
    file.write_all(&json)?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Reads a JSON file, falling back to the default value.
///
/// An unreadable file is renamed to `*.bak` instead of being overwritten by the
/// next save, so that a user can still recover its content by hand.
pub fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(bytes) = fs::read(path) else {
        return T::default();
    };
    serde_json::from_slice(&bytes).unwrap_or_else(|error| {
        log::warn!("ignoring damaged file {}: {error}", path.display());
        let _ = fs::rename(path, path.with_extension("bak"));
        T::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip_and_damaged_files() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("sub/data.json");
        assert_eq!(load_json::<Vec<u8>>(&path), Vec::<u8>::new());
        save_json(&path, &vec![1u8, 2]).unwrap();
        assert_eq!(load_json::<Vec<u8>>(&path), vec![1, 2]);
        fs::write(&path, "{broken").unwrap();
        assert_eq!(load_json::<Vec<u8>>(&path), Vec::<u8>::new());
        assert!(path.with_extension("bak").exists());
    }
}
