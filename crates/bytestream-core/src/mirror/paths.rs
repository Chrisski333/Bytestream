//! Maps web addresses to local file names.

use std::collections::{HashMap, HashSet};

use percent_encoding::{AsciiSet, CONTROLS, percent_decode_str, utf8_percent_encode};
use sha2::{Digest, Sha256};
use url::Url;

use super::content::route_fragment;
use crate::names::sanitize_component;

/// Longest directory or file name. Kept short because Windows limits complete
/// paths to 260 characters by default.
const MAX_NAME_CHARS: usize = 80;

/// Characters that have a special meaning in links.
const LINK_ESCAPES: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'\'')
    .add(b'(')
    .add(b')')
    .add(b'&')
    .add(b'\\');

/// Suitable extensions per media type; the first one is used by default.
///
/// A copied page is opened without a web server, so programs can recognise the
/// type of a file only by its extension.
const EXTENSIONS: &[(&str, &[&str])] = &[
    ("text/html", &["html", "htm", "xhtml"]),
    ("application/xhtml+xml", &["xhtml", "html", "htm"]),
    ("text/css", &["css"]),
    ("text/javascript", &["js", "mjs"]),
    ("application/javascript", &["js", "mjs"]),
    ("application/x-javascript", &["js", "mjs"]),
    ("application/json", &["json", "webmanifest", "map"]),
    ("application/pdf", &["pdf"]),
    ("image/png", &["png"]),
    ("image/jpeg", &["jpg", "jpeg", "jpe", "jfif"]),
    ("image/gif", &["gif"]),
    ("image/webp", &["webp"]),
    ("image/avif", &["avif"]),
    ("image/svg+xml", &["svg"]),
    ("image/x-icon", &["ico"]),
    ("image/vnd.microsoft.icon", &["ico"]),
    ("font/woff", &["woff"]),
    ("font/woff2", &["woff2"]),
    ("video/mp4", &["mp4", "m4v"]),
    ("video/webm", &["webm"]),
    ("audio/mpeg", &["mp3"]),
];

/// Assigns every address a unique relative path.
///
/// Paths always use `/` as separator. Comparisons ignore upper and lower case
/// because `Logo.png` and `logo.png` are the same file on Windows and macOS.
#[derive(Default)]
pub struct PathRegistry {
    files: HashMap<String, String>,
    folders: HashSet<String>,
}

impl PathRegistry {
    /// Registers a path that is known from an earlier run.
    pub fn reserve(&mut self, url: &str, path: &str) {
        let key = path.to_lowercase();
        let ends = key.match_indices('/').map(|(position, _)| position);
        self.folders.extend(ends.map(|end| key[..end].to_owned()));
        self.files.insert(key, url.to_owned());
    }

    /// Chooses the path for an address.
    pub fn assign(&mut self, url: &Url, media_type: &str) -> String {
        let mut path = preferred_path(url, media_type);
        if self.conflicts(&path) {
            // E.g. "/a" is a file while "/a/b" needs a folder "a". The hash of
            // the address is unique and stays the same in later runs.
            let extension = path.rsplit('/').next().and_then(|name| name.rsplit_once('.'));
            let extension = extension.map(|(_, e)| format!(".{e}")).unwrap_or_default();
            let host = path.split('/').next().unwrap_or("_");
            path = format!("{host}/_/{}{extension}", short_hash(url.as_str(), 16));
        }
        self.reserve(url.as_str(), &path);
        path
    }

    fn conflicts(&self, path: &str) -> bool {
        let key = path.to_lowercase();
        self.files.contains_key(&key)
            || self.folders.contains(&key)
            || key.match_indices('/').any(|(end, _)| self.files.contains_key(&key[..end]))
    }
}

/// The path that resembles the address as closely as possible.
fn preferred_path(url: &Url, media_type: &str) -> String {
    let mut host = url.host_str().unwrap_or("_").to_owned();
    if let Some(port) = url.port() {
        host = format!("{host}_{port}");
    }
    let mut parts = vec![sanitize_component(&host)];
    let segments: Vec<_> = url.path_segments().map(Iterator::collect).unwrap_or_default();
    let (name, folders) = segments.split_last().unwrap_or((&"", &[]));
    parts.extend(
        folders.iter().filter(|folder| !folder.is_empty()).map(|folder| local_name(folder)),
    );

    let mut name = if name.is_empty() { "index.html".to_owned() } else { local_name(name) };
    // Different parameters mean different content, and so do different routes.
    let query = url.query().unwrap_or_default();
    let variant = match route_fragment(url) {
        Some(route) => format!("{query}#{route}"),
        None => query.to_owned(),
    };
    if !variant.is_empty() {
        let hash = short_hash(&variant, 8);
        name = match name.rsplit_once('.') {
            Some((stem, extension)) => format!("{stem}_{hash}.{extension}"),
            None => format!("{name}_{hash}"),
        };
    }
    if let Some((_, allowed)) = EXTENSIONS.iter().find(|(kind, _)| *kind == media_type) {
        let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase());
        if !extension.is_some_and(|extension| allowed.contains(&extension.as_str())) {
            name = format!("{name}.{}", allowed[0]);
        }
    }
    parts.push(name);
    parts.join("/")
}

/// Decodes and cleans one part of a URL path.
fn local_name(segment: &str) -> String {
    let name = sanitize_component(&percent_decode_str(segment).decode_utf8_lossy());
    if name.chars().count() <= MAX_NAME_CHARS {
        return name;
    }
    // Shortened names could coincide, hence the hash of the full one.
    let hash = short_hash(segment, 8);
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if extension.len() <= 8 => (stem, format!(".{extension}")),
        _ => (name.as_str(), String::new()),
    };
    let stem: String = stem.chars().take(MAX_NAME_CHARS - 20).collect();
    format!("{stem}_{hash}{extension}")
}

/// The first `digits` hexadecimal digits of the SHA-256 value of a text.
pub fn short_hash(text: &str, digits: usize) -> String {
    let mut hash = hex::encode(Sha256::digest(text.as_bytes()));
    hash.truncate(digits);
    hash
}

/// Creates a relative link from one copied file to another.
pub fn relative_link(from: &str, to: &str) -> String {
    let from: Vec<_> = from.split('/').collect();
    let to: Vec<_> = to.split('/').collect();
    let from_folders = &from[..from.len() - 1];
    let common = from_folders.iter().zip(&to[..to.len() - 1]).take_while(|(a, b)| a == b).count();
    let mut link = "../".repeat(from_folders.len() - common);
    let rest: Vec<_> = to[common..]
        .iter()
        .map(|part| utf8_percent_encode(part, LINK_ESCAPES).to_string())
        .collect();
    link.push_str(&rest.join("/"));
    // "a:b.html" would be mistaken for an address with the scheme "a".
    if link.split('/').next().is_some_and(|first| first.contains(':')) {
        link.insert_str(0, "./");
    }
    link
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(url: &str, media_type: &str) -> String {
        PathRegistry::default().assign(&Url::parse(url).unwrap(), media_type)
    }

    #[test]
    fn readable_names() {
        assert_eq!(path("https://a.org/", "text/html"), "a.org/index.html");
        assert_eq!(path("https://a.org/x/", "text/html"), "a.org/x/index.html");
        assert_eq!(path("https://a.org:81/x.php", "text/html"), "a.org_81/x.php.html");
        assert_eq!(path("https://a.org/logo", "image/png"), "a.org/logo.png");
        assert_eq!(path("https://a.org/b.JPEG", "image/jpeg"), "a.org/b.JPEG");
        assert!(path("https://a.org/s.css?v=1", "text/css").starts_with("a.org/s_"));
        // Encoded slashes must not create or leave folders.
        assert_eq!(path("https://a.org/..%2F..%2Fx.png", "image/png"), "a.org/.._.._x.png");
    }

    #[test]
    fn conflicts_are_resolved() {
        let mut registry = PathRegistry::default();
        let mut assign = |url: &str| registry.assign(&Url::parse(url).unwrap(), "font/x");
        assert_eq!(assign("https://a.org/a"), "a.org/a");
        assert!(assign("https://a.org/a/b").starts_with("a.org/_/"));
        assert!(assign("https://a.org/A").starts_with("a.org/_/"));
        assert_eq!(assign("https://a.org/c/d"), "a.org/c/d");
        assert!(assign("https://a.org/c").starts_with("a.org/_/"));
    }

    #[test]
    fn links_are_relative_and_escaped() {
        assert_eq!(relative_link("a/index.html", "a/b/c d.html"), "b/c%20d.html");
        assert_eq!(relative_link("a/b/c/x.html", "a/y.html"), "../../y.html");
        assert_eq!(relative_link("a/x.html", "b/100%.png"), "../b/100%25.png");
        assert_eq!(relative_link("a/x.html", "a/x.html"), "x.html");
    }
}
