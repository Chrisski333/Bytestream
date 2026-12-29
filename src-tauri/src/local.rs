//! Functions for the list of local files.
//!
//! All functions block and are meant to be called via [`blocking`].

use std::{
    fs,
    path::{Path, PathBuf},
    time::UNIX_EPOCH,
};

use bytestream_core::{
    Error, ErrorCode, Result,
    remote::{EntryKind, FileEntry},
};
use serde::Serialize;

/// Content of a local folder.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Listing {
    /// Absolute path of the folder.
    path: PathBuf,
    /// Parent folder, if there is one.
    parent: Option<PathBuf>,
    /// Path separator of the operating system.
    separator: char,
    entries: Vec<FileEntry>,
}

/// Runs a blocking function without disturbing the async runtime.
pub async fn blocking<T: Send + 'static>(
    function: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    tokio::task::spawn_blocking(function).await.map_err(crate::internal)?
}

/// Lists a folder. Entries that cannot be read are left out.
pub fn list(path: &Path, show_hidden: bool) -> Result<Listing> {
    if !path.is_absolute() {
        return Err(Error::invalid(path.display()));
    }
    let mut entries = Vec::new();
    for item in fs::read_dir(path)?.flatten() {
        // Names that are not valid Unicode could not be passed back by the
        // user interface without damage.
        let Ok(name) = item.file_name().into_string() else { continue };
        let Ok(own) = item.metadata() else { continue };
        if !show_hidden && is_hidden(&name, &own) {
            continue;
        }
        let is_link = own.is_symlink();
        // For links the properties of the target are more interesting.
        let metadata = if is_link { fs::metadata(item.path()).unwrap_or(own) } else { own };
        let kind = match (metadata.is_dir(), is_link) {
            (true, false) => EntryKind::Directory,
            (true, true) => EntryKind::DirectoryLink,
            (false, true) => EntryKind::FileLink,
            (false, false) if metadata.is_file() => EntryKind::File,
            _ => EntryKind::Other,
        };
        let modified = metadata.modified().ok().and_then(|time| {
            time.duration_since(UNIX_EPOCH).ok().map(|duration| duration.as_secs() as i64)
        });
        entries.push(FileEntry {
            name,
            kind,
            size: (!metadata.is_dir()).then_some(metadata.len()),
            modified,
            permissions: permissions(&metadata),
        });
    }
    Ok(Listing {
        path: path.to_owned(),
        parent: path.parent().map(Path::to_owned),
        separator: std::path::MAIN_SEPARATOR,
        entries,
    })
}

#[cfg(windows)]
fn is_hidden(name: &str, metadata: &fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    /// `FILE_ATTRIBUTE_HIDDEN` of the Windows API.
    const HIDDEN: u32 = 0x2;
    name.starts_with('.') || metadata.file_attributes() & HIDDEN != 0
}

#[cfg(not(windows))]
fn is_hidden(name: &str, _metadata: &fs::Metadata) -> bool {
    name.starts_with('.')
}

#[cfg(unix)]
fn permissions(metadata: &fs::Metadata) -> Option<u32> {
    use std::os::unix::fs::PermissionsExt;
    Some(metadata.permissions().mode() & 0o7777)
}

#[cfg(not(unix))]
fn permissions(_metadata: &fs::Metadata) -> Option<u32> {
    None
}

/// Entry points of the file system: drives on Windows, otherwise the root and
/// the usual folders for removable media.
pub fn roots() -> Vec<PathBuf> {
    if cfg!(windows) {
        ('A'..='Z')
            .map(|letter| PathBuf::from(format!("{letter}:\\")))
            .filter(|drive| drive.exists())
            .collect()
    } else {
        ["/", "/Volumes", "/media", "/mnt"]
            .into_iter()
            .map(PathBuf::from)
            .filter(|folder| folder.is_dir())
            .collect()
    }
}

/// Joins a folder and a name entered by the user.
fn child(folder: &Path, name: &str) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty() || matches!(name, "." | "..") || name.contains(['/', '\\', '\0']) {
        return Err(Error::invalid(name));
    }
    Ok(folder.join(name))
}

pub fn create_dir(folder: &Path, name: &str) -> Result<()> {
    Ok(fs::create_dir(child(folder, name)?)?)
}

/// Renames an entry without ever replacing another one.
pub fn rename(folder: &Path, from: &str, to: &str) -> Result<()> {
    let (source, target) = (child(folder, from)?, child(folder, to)?);
    // Changing only the case of a name is legitimate, although the "other" file
    // seems to exist on systems that ignore case.
    if target.exists() && from.to_lowercase() != to.to_lowercase() {
        return Err(Error::new(ErrorCode::AlreadyExists, to));
    }
    Ok(fs::rename(source, target)?)
}

/// Moves files and folders to the recycle bin.
pub fn delete(paths: Vec<PathBuf>) -> Result<()> {
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut))]
    let mut trash = trash::TrashContext::new();
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        // The default controls the Finder, which requires a special permission.
        trash.set_delete_method(DeleteMethod::NsFileManager);
    }
    trash.delete_all(paths).map_err(|error| Error::new(ErrorCode::Io, error))
}
