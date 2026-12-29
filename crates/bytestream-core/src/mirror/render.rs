//! Copying pages whose content is created by scripts.
//!
//! Many websites deliver an almost empty page that JavaScript fills in the
//! browser. The crawler alone would only see the empty page. Such pages are
//! therefore opened in a real browser engine, and the finished document is
//! stored instead.
//!
//! The engine has no user interface and thus no browser. The program provides
//! one by implementing [`PageRenderer`].

use std::collections::HashSet;

use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use url::Url;

use crate::Result;

/// When pages are opened in a browser engine.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum RenderMode {
    /// Never; pages are stored exactly as the server sends them.
    Off,
    /// All pages containing scripts are opened, but the result only replaces the
    /// original if the scripts have added content. Other pages stay interactive.
    #[default]
    Auto,
    /// The result is always used for pages containing scripts.
    Always,
}

/// A page after its scripts have been executed.
#[derive(Debug, Clone)]
pub struct RenderedPage {
    /// Address at the end; scripts can forward to other pages.
    pub url: Url,
    /// The complete document without its scripts. They have done their work and
    /// would run a second time in the copy, where their data is missing.
    pub html: String,
}

/// Opens pages in a browser engine.
pub trait PageRenderer: Send + Sync {
    /// Opens `url` and returns the document once it does not change any more.
    /// An empty `user_agent` stands for the one of the browser engine.
    ///
    /// Dropping the future must stop the work, because a copy can be cancelled
    /// at any time.
    fn render<'a>(
        &'a self,
        url: &'a Url,
        user_agent: &'a str,
    ) -> BoxFuture<'a, Result<RenderedPage>>;
}

/// Measurable content of a page, used for comparing it before and after the
/// execution of scripts.
pub(super) struct PageContent {
    /// Number of visible characters except white space.
    pub text: usize,
    /// All links and embedded files.
    pub links: HashSet<Url>,
}

impl PageContent {
    /// Whether scripts have added something worth copying to `original`.
    pub fn adds_to(&self, original: &Self, page: &Url) -> bool {
        // Small differences are normal, for example a date or a cookie notice.
        let more_text = self.text > original.text + original.text / 5 + 50;
        // Advertising and statistics also add links, but to other servers.
        let own = |link: &&Url| link.host_str() == page.host_str();
        more_text || self.links.difference(&original.links).any(|link| own(&link))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content(text: usize, links: &[&str]) -> PageContent {
        let links = links.iter().map(|link| Url::parse(link).unwrap()).collect();
        PageContent { text, links }
    }

    #[test]
    fn only_relevant_additions_count() {
        let page = Url::parse("https://a.org/").unwrap();
        let original = content(1000, &["https://a.org/x"]);
        assert!(!content(1040, &["https://ads.net/pixel"]).adds_to(&original, &page));
        assert!(content(1300, &[]).adds_to(&original, &page));
        assert!(content(1000, &["https://a.org/y"]).adds_to(&original, &page));
        assert!(content(80, &[]).adds_to(&content(0, &[]), &page));
    }
}
