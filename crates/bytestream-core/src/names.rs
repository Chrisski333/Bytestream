//! Safe handling of file names and remote paths.
//!
//! File names received from servers are untrusted. A malicious server could
//! send names like `../../.bashrc` to write outside of the chosen folder, or
//! names that are special on Windows (`NUL`, `file:stream`). Everything that
//! becomes part of a local path has to pass [`sanitize_component`] first.

use std::path::{Path, PathBuf};

/// Longest file name that is produced, in bytes.
///
/// Common file systems allow 255; the difference leaves room for suffixes such
/// as ` (12)` or the extension of partial files.
const MAX_COMPONENT_BYTES: usize = 200;

/// Names Windows reserves for devices, with or without an extension.
const RESERVED: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM0", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7",
    "COM8", "COM9", "LPT0", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Turns an untrusted name into a single, harmless path component.
///
/// The same rules are applied on every operating system so that a mirrored
/// website or a downloaded folder can be copied to another computer.
pub fn sanitize_component(name: &str) -> String {
    let mut clean: String = name
        .chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c if c.is_control() => '_',
            c => c,
        })
        .collect();

    // Shorten long names but keep the extension, since it decides which
    // program opens the file.
    if clean.len() > MAX_COMPONENT_BYTES {
        let extension = match clean.rfind('.') {
            Some(dot) if dot > 0 && clean.len() - dot <= 16 => clean.split_off(dot),
            _ => String::new(),
        };
        let mut end = MAX_COMPONENT_BYTES - extension.len();
        while !clean.is_char_boundary(end) {
            end -= 1;
        }
        clean.truncate(end);
        clean.push_str(&extension);
    }

    // Windows silently drops trailing dots and spaces. Doing the same here also
    // neutralises "." and "..", which become empty.
    let trimmed = clean.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return "_".to_owned();
    }

    let stem = trimmed.split('.').next().unwrap_or(trimmed).trim_end();
    if RESERVED.iter().any(|reserved| reserved.eq_ignore_ascii_case(stem)) {
        return format!("_{trimmed}");
    }
    trimmed.to_owned()
}

/// Whether a name from a remote directory listing denotes a real entry.
///
/// Names with a slash are rejected: they would let a server redirect recursive
/// operations (including deleting!) to a completely different folder.
pub fn is_valid_remote_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains(['/', '\0', '\r', '\n'])
}

/// Joins a remote folder and a name with exactly one slash.
pub fn remote_join(folder: &str, name: &str) -> String {
    if folder.is_empty() {
        name.to_owned()
    } else if folder.ends_with('/') {
        format!("{folder}{name}")
    } else {
        format!("{folder}/{name}")
    }
}

/// Returns the folder containing `path`; the root is its own parent.
pub fn remote_parent(path: &str) -> String {
    match path.trim_end_matches('/').rfind('/') {
        None | Some(0) => "/".to_owned(),
        Some(slash) => path[..slash].to_owned(),
    }
}

/// Finds a path that does not exist yet by appending ` (1)`, ` (2)`, …
///
/// `taken` allows the caller to exclude names that are reserved by other jobs
/// whose files have not been created yet.
pub fn unique_path(path: &Path, taken: impl Fn(&Path) -> bool) -> PathBuf {
    numbered_names(path.file_name().and_then(|n| n.to_str()).unwrap_or("file"))
        .map(|name| path.with_file_name(name))
        .find(|candidate| !candidate.exists() && !taken(candidate))
        .expect("the iterator is endless")
}

/// Endless sequence `name.ext`, `name (1).ext`, `name (2).ext`, …
pub fn numbered_names(name: &str) -> impl Iterator<Item = String> {
    let (stem, extension) = match name.rfind('.') {
        Some(dot) if dot > 0 => name.split_at(dot),
        _ => (name, ""),
    };
    let (name, stem, extension) = (name.to_owned(), stem.to_owned(), extension.to_owned());
    std::iter::once(name).chain((1u64..).map(move |n| format!("{stem} ({n}){extension}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn traversal_and_special_names_are_neutralised() {
        assert_eq!(sanitize_component(".."), "_");
        assert_eq!(sanitize_component("."), "_");
        assert_eq!(sanitize_component(""), "_");
        assert_eq!(sanitize_component("../../etc/passwd"), ".._.._etc_passwd");
        assert_eq!(sanitize_component("a\\b:c"), "a_b_c");
        assert_eq!(sanitize_component("nul.txt"), "_nul.txt");
        assert_eq!(sanitize_component("console.txt"), "console.txt");
        assert_eq!(sanitize_component("name. . "), "name");
        assert_eq!(sanitize_component(".htaccess"), ".htaccess");
        assert_eq!(sanitize_component("Übersicht 2024.pdf"), "Übersicht 2024.pdf");
    }

    #[test]
    fn long_names_keep_their_extension() {
        let name = sanitize_component(&format!("{}.jpeg", "ü".repeat(300)));
        assert!(name.len() <= MAX_COMPONENT_BYTES);
        assert!(name.ends_with(".jpeg"));
    }

    #[test]
    fn remote_paths() {
        assert_eq!(remote_join("/", "a"), "/a");
        assert_eq!(remote_join("/a", "b"), "/a/b");
        assert_eq!(remote_parent("/a/b"), "/a");
        assert_eq!(remote_parent("/a/b/"), "/a");
        assert_eq!(remote_parent("/a"), "/");
        assert_eq!(remote_parent("/"), "/");
        assert!(!is_valid_remote_name("../x"));
        assert!(!is_valid_remote_name(".."));
        assert!(is_valid_remote_name("..x"));
    }

    #[test]
    fn numbering_respects_extensions() {
        let names: Vec<_> = numbered_names("a.tar.gz").take(3).collect();
        assert_eq!(names, ["a.tar.gz", "a.tar (1).gz", "a.tar (2).gz"]);
        assert_eq!(numbered_names(".env").nth(1).unwrap(), ".env (1)");
    }
}
