//! Rules deciding which addresses belong to a website copy.

use serde::{Deserialize, Serialize};
use url::Url;

/// How far the crawler may move away from the start addresses.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Scope {
    /// Only the folder of the start address and everything below it.
    Folder,
    /// The complete server.
    #[default]
    Host,
    /// The server and its subdomains.
    Domain,
    /// The whole web. Should be combined with a small link depth.
    Everywhere,
}

/// Purpose of a link.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkKind {
    /// Something the user navigates to.
    Page,
    /// Something a page needs to be displayed: images, styles, scripts, frames.
    Asset,
}

/// One filter line in the notation of HTTrack: `+*.png` or `-*/forum/*`.
struct Filter {
    include: bool,
    pattern: String,
}

/// Combines scope and filters.
pub struct Rules {
    scope: Scope,
    external_assets: bool,
    roots: Vec<Url>,
    filters: Vec<Filter>,
}

impl Rules {
    /// Creates the rules. Unusable filter lines are ignored.
    pub fn new(scope: Scope, external_assets: bool, filters: &[String]) -> Self {
        let filters = filters
            .iter()
            .filter_map(|line| {
                let line = line.trim();
                let (include, pattern) = match line.split_at_checked(1)? {
                    ("+", pattern) => (true, pattern),
                    ("-", pattern) => (false, pattern),
                    _ => return None,
                };
                let pattern = pattern.trim().to_lowercase();
                (!pattern.is_empty()).then_some(Filter { include, pattern })
            })
            .collect();
        Self { scope, external_assets, roots: Vec::new(), filters }
    }

    /// Adds a start address. Also used when a start address redirects, because
    /// `example.org` commonly leads to `www.example.org`.
    pub fn add_root(&mut self, url: &Url) {
        self.roots.push(url.clone());
    }

    /// Whether a link may be followed.
    pub fn allows(&self, url: &Url, kind: LinkKind) -> bool {
        // The last matching filter wins, exactly like in HTTrack. This allows
        // "exclude everything, but include …".
        let text = without_scheme(url);
        let matching = self.filters.iter().rev().find(|f| wildcard_match(&f.pattern, &text));
        if let Some(filter) = matching {
            return filter.include;
        }
        (kind == LinkKind::Asset && self.external_assets)
            || self.roots.iter().any(|root| self.within(root, url))
    }

    fn within(&self, root: &Url, url: &Url) -> bool {
        let same_host = root.host_str() == url.host_str() && root.port() == url.port();
        match self.scope {
            Scope::Everywhere => true,
            Scope::Host => same_host,
            Scope::Folder => {
                // "/docs/start.html" and "/docs/" both denote the folder "/docs/".
                let folder = root.path().rfind('/').map_or("/", |end| &root.path()[..=end]);
                same_host && url.path().starts_with(folder)
            }
            Scope::Domain => {
                let (Some(root), Some(host)) = (root.host_str(), url.host_str()) else {
                    return false;
                };
                let domain = root.strip_prefix("www.").unwrap_or(root);
                host == domain
                    || host.strip_suffix(domain).is_some_and(|prefix| prefix.ends_with('.'))
            }
        }
    }
}

/// Address in lower case and without `https://`, the form filters apply to.
fn without_scheme(url: &Url) -> String {
    let text = url.as_str().to_lowercase();
    text.split_once("://").map_or(text.clone(), |(_, rest)| rest.to_owned())
}

/// Matches `text` against a pattern in which `*` stands for any characters.
///
/// Written without regular expressions or recursion, so that hostile input
/// cannot cause exponential run time.
fn wildcard_match(pattern: &str, text: &str) -> bool {
    let mut parts = pattern.split('*');
    // The text before the first `*` is fixed to the beginning …
    let Some(mut rest) = text.strip_prefix(parts.next().unwrap_or_default()) else {
        return false;
    };
    let mut parts: Vec<_> = parts.collect();
    // … and the text after the last one to the end.
    let Some(last) = parts.pop() else {
        return rest.is_empty();
    };
    for part in parts {
        match rest.find(part) {
            Some(position) => rest = &rest[position + part.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url(text: &str) -> Url {
        Url::parse(text).unwrap()
    }

    fn rules(scope: Scope, filters: &[&str]) -> Rules {
        let filters: Vec<_> = filters.iter().map(ToString::to_string).collect();
        let mut rules = Rules::new(scope, true, &filters);
        rules.add_root(&url("https://www.example.org/docs/index.html"));
        rules
    }

    #[test]
    fn wildcards() {
        assert!(wildcard_match("*.png", "example.org/a.png"));
        assert!(!wildcard_match("*.png", "example.org/a.png?x"));
        assert!(wildcard_match("example.org/*/b*", "example.org/a/bc"));
        assert!(!wildcard_match("example.org", "example.org/"));
        assert!(wildcard_match("*a*a*", "aa"));
        assert!(!wildcard_match("ab*ba", "aba"));
        assert!(wildcard_match("*", ""));
    }

    #[test]
    fn scopes() {
        let allows = |scope, target| rules(scope, &[]).allows(&url(target), LinkKind::Page);
        assert!(allows(Scope::Folder, "https://www.example.org/docs/a/b"));
        assert!(!allows(Scope::Folder, "https://www.example.org/blog/"));
        assert!(allows(Scope::Host, "https://www.example.org/blog/"));
        assert!(!allows(Scope::Host, "https://img.example.org/"));
        assert!(allows(Scope::Domain, "https://img.example.org/"));
        assert!(!allows(Scope::Domain, "https://badexample.org/"));
        assert!(allows(Scope::Everywhere, "https://other.net/"));
    }

    #[test]
    fn external_assets_and_filters() {
        let rules = rules(Scope::Host, &["-*.zip", "-*/private/*", "+*/private/ok.html"]);
        let allows = |target, kind| rules.allows(&url(target), kind);
        assert!(allows("https://cdn.net/a.css", LinkKind::Asset));
        assert!(!allows("https://cdn.net/a.css", LinkKind::Page));
        assert!(!allows("https://www.example.org/a.ZIP", LinkKind::Page));
        assert!(!allows("https://www.example.org/private/a.html", LinkKind::Page));
        assert!(allows("https://www.example.org/private/ok.html", LinkKind::Page));
    }
}
