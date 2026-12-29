//! Finds and replaces links in HTML and CSS.
//!
//! The same functions serve both steps of a website copy: first the crawler
//! collects all links (the resolver records them and changes nothing), later
//! the links are replaced by relative ones pointing to local files.

use std::{
    borrow::Cow,
    cell::{Cell, RefCell},
    sync::LazyLock,
};

use encoding_rs::{Encoding, UTF_8};
use lol_html::{
    AsciiCompatibleEncoding, HtmlRewriter, Settings, doc_text, element,
    html_content::{ContentType, Element},
    text,
};
use regex::{Captures, Regex};
use url::Url;

use super::scope::LinkKind;
use crate::{Error, ErrorCode, Result};

/// Receives every link as absolute address and returns its replacement, or
/// `None` to leave it unchanged.
pub type Resolver<'a> = dyn FnMut(LinkKind, &Url) -> Option<String> + 'a;

/// CSS selector, attribute and purpose of simple links.
const LINK_ATTRIBUTES: &[(&str, &str, LinkKind)] = &[
    ("a[href]", "href", LinkKind::Page),
    ("area[href]", "href", LinkKind::Page),
    // Forms need a server; the link is only made absolute, see the crawler.
    ("form[action]", "action", LinkKind::Page),
    ("link[href]", "href", LinkKind::Asset),
    ("img[src]", "src", LinkKind::Asset),
    // Widely used by scripts that load images late.
    ("img[data-src]", "data-src", LinkKind::Asset),
    ("script[src]", "src", LinkKind::Asset),
    ("iframe[src]", "src", LinkKind::Asset),
    ("frame[src]", "src", LinkKind::Asset),
    ("embed[src]", "src", LinkKind::Asset),
    ("object[data]", "data", LinkKind::Asset),
    ("audio[src]", "src", LinkKind::Asset),
    ("video[src]", "src", LinkKind::Asset),
    ("video[poster]", "poster", LinkKind::Asset),
    ("source[src]", "src", LinkKind::Asset),
    ("track[src]", "src", LinkKind::Asset),
    ("input[src]", "src", LinkKind::Asset),
    ("body[background]", "background", LinkKind::Asset),
    ("image[href]", "href", LinkKind::Asset),
    ("use[href]", "href", LinkKind::Asset),
];

/// `rel` values of `<link>` that are not needed to display a page.
const LINK_REL_PAGES: &[&str] =
    &["canonical", "alternate", "next", "prev", "author", "license", "help", "search", "shortlink"];
/// `rel` values that only announce a server.
const LINK_REL_IGNORED: &[&str] = &["preconnect", "dns-prefetch", "pingback", "edituri"];

/// Matches `url(…)` and `@import "…"` in style sheets.
static CSS_LINK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?i)url\(\s*(?:"([^"]*)"|'([^']*)'|([^"'()\s]+))\s*\)|@import\s+(?:"([^"]*)"|'([^']*)')"#,
    )
    .expect("the pattern is valid")
});

/// Returns the fragment if it selects a page rather than a section.
///
/// Some applications running in the browser put the name of the current page
/// behind the `#`, as in `/#/products` or `/#!/products`. Such a fragment is part
/// of the address, although it is never sent to the server.
pub fn route_fragment(url: &Url) -> Option<&str> {
    url.fragment().filter(|fragment| is_route(fragment))
}

fn is_route(fragment: &str) -> bool {
    fragment.starts_with('/') || fragment.starts_with("!/")
}

/// Removes the fragment unless it selects a page, see [`route_fragment`].
pub fn strip_section(url: &mut Url) {
    if route_fragment(url).is_none() {
        url.set_fragment(None);
    }
}

/// Resolves a link and keeps its fragment (`#section`).
///
/// Returns `None` if the link should stay as it is.
fn resolve(link: &str, kind: LinkKind, base: &Url, resolver: &mut Resolver) -> Option<String> {
    let link = link.trim();
    // Links within the same page work without changes.
    if link.is_empty() || link.strip_prefix('#').is_some_and(|fragment| !is_route(fragment)) {
        return None;
    }
    let mut url = base.join(link).ok()?;
    if !matches!(url.scheme(), "http" | "https") {
        // mailto:, javascript:, data: …
        return None;
    }
    // A route stays in the address, the resolver has to deal with it.
    let fragment = match route_fragment(&url) {
        Some(_) => None,
        None => url.fragment().map(str::to_owned),
    };
    strip_section(&mut url);
    let mut replacement = resolver(kind, &url)?;
    if let Some(fragment) = fragment {
        replacement = format!("{replacement}#{fragment}");
    }
    Some(replacement)
}

/// Processes all links of a style sheet.
pub fn process_css<'a>(css: &'a str, base: &Url, resolver: &mut Resolver) -> Cow<'a, str> {
    CSS_LINK.replace_all(css, |captures: &Captures| {
        let whole = &captures[0];
        let link = (1..=5).find_map(|index| captures.get(index)).map_or("", |m| m.as_str());
        match resolve(link, LinkKind::Asset, base, resolver) {
            Some(link) => {
                // The link becomes part of a quoted string.
                let link = link.replace('\\', "%5C").replace('"', "%22").replace('\n', "");
                if whole.starts_with('@') {
                    format!("@import \"{link}\"")
                } else {
                    format!("url(\"{link}\")")
                }
            }
            None => whole.to_owned(),
        }
    })
}

/// Processes a list of images with sizes: `a.png 1x, b.png 2x`.
fn process_srcset(srcset: &str, base: &Url, resolver: &mut Resolver) -> String {
    let mut candidates = Vec::new();
    let mut rest = srcset;
    loop {
        rest = rest.trim_start_matches(|c: char| c.is_whitespace() || c == ',');
        if rest.is_empty() {
            return candidates.join(", ");
        }
        // An address ends at white space, not at a comma, because it may
        // contain commas itself.
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        let (mut link, mut descriptor) = (&rest[..end], "");
        rest = &rest[end..];
        if let Some(stripped) = link.strip_suffix(',') {
            link = stripped;
        } else {
            let end = rest.find(',').unwrap_or(rest.len());
            descriptor = rest[..end].trim();
            rest = &rest[end..];
        }
        let link = resolve(link, LinkKind::Asset, base, resolver)
            .map_or(Cow::Borrowed(link), |link| Cow::Owned(link.replace(' ', "%20")));
        candidates.push(format!("{link} {descriptor}").trim_end().to_owned());
    }
}

/// Reads an attribute and replaces character references such as `&amp;`.
fn attribute(element: &Element, name: &str) -> Option<String> {
    let value = element.get_attribute(name)?;
    Some(html_escape::decode_html_entities(&value).into_owned())
}

/// Writes an attribute. Quotes are escaped by the library.
fn set_attribute(element: &mut Element, name: &str, value: &str) {
    // This can only fail for invalid attribute names; ours are constant.
    let _ = element.set_attribute(name, &value.replace('&', "&amp;"));
}

/// Processes all links of an HTML page.
///
/// `charset` is the character set announced by the server. As the copy is
/// opened without a server, this information is stored in the page itself.
pub fn process_html(
    html: &[u8],
    charset: Option<&'static Encoding>,
    page: &Url,
    resolver: &mut Resolver,
) -> Result<Vec<u8>> {
    // A byte order mark outranks everything else.
    let charset = Encoding::for_bom(html).map(|(encoding, _)| encoding).or(charset);
    // The rewriter needs an encoding that contains ASCII unchanged. The rare
    // exceptions (UTF-16) are converted to UTF-8.
    let (html, charset) = match charset {
        Some(encoding) if AsciiCompatibleEncoding::new(encoding).is_none() => {
            (Cow::Owned(encoding.decode(html).0.into_owned().into_bytes()), Some(UTF_8))
        }
        other => (Cow::Borrowed(html), other),
    };
    let encoding = charset
        .and_then(AsciiCompatibleEncoding::new)
        .unwrap_or_else(AsciiCompatibleEncoding::utf_8);

    // The handlers below all need access to the same state. They are never
    // active at the same time, so the borrow checks cannot fail.
    let base = RefCell::new(page.clone());
    let resolver = RefCell::new(resolver);
    let style = RefCell::new(String::new());
    let has_base = Cell::new(false);
    let link =
        |value: &str, kind| resolve(value, kind, &base.borrow(), &mut **resolver.borrow_mut());

    let mut settings = Settings::new()
        .with_encoding(encoding)
        .with_adjust_charset_on_meta_tag(charset.is_none())
        // Broken HTML is common and must not abort the copy.
        .with_strict(false);

    if let Some(charset) = charset {
        settings = settings
            .append_element_content_handler(element!("meta[charset]", |el| {
                el.remove();
                Ok(())
            }))
            .append_element_content_handler(element!("head", move |el| {
                let tag = format!("<meta charset=\"{}\">", charset.name());
                el.prepend(&tag, ContentType::Html);
                Ok(())
            }));
    }

    settings = settings
        .append_element_content_handler(element!("base", |el| {
            // Only the first <base> counts. It is removed, since all links are
            // rewritten to not depend on it.
            if let Some(href) = attribute(el, "href")
                && !has_base.replace(true)
                && let Ok(url) = page.join(href.trim())
            {
                *base.borrow_mut() = url;
            }
            el.remove();
            Ok(())
        }))
        .append_element_content_handler(element!("meta[http-equiv]", |el| {
            let kind = attribute(el, "http-equiv").unwrap_or_default().to_ascii_lowercase();
            match kind.as_str() {
                // Such policies refer to the original server and would block
                // the local files.
                "content-security-policy" => el.remove(),
                // Contradicts the character set determined above.
                "content-type" if charset.is_some() => el.remove(),
                "refresh" => {
                    let content = attribute(el, "content").unwrap_or_default();
                    if let Some((delay, target)) = content.split_once(';')
                        && let Some(position) = target.to_ascii_lowercase().find("url=")
                    {
                        let target = target[position + 4..].trim().trim_matches(['"', '\'']);
                        if let Some(target) = link(target, LinkKind::Page) {
                            set_attribute(el, "content", &format!("{delay}; url={target}"));
                        }
                    }
                }
                _ => {}
            }
            Ok(())
        }));

    for &(selector, name, default_kind) in LINK_ATTRIBUTES {
        let link = &link;
        settings = settings.append_element_content_handler(element!(selector, move |el| {
            let mut kind = default_kind;
            if el.tag_name() == "link" {
                let rel = attribute(el, "rel").unwrap_or_default().to_ascii_lowercase();
                let has = |list: &[&str]| rel.split_whitespace().any(|word| list.contains(&word));
                if has(LINK_REL_IGNORED) {
                    return Ok(());
                }
                // "alternate stylesheet" is a style sheet nevertheless.
                if has(LINK_REL_PAGES) && !has(&["stylesheet"]) {
                    kind = LinkKind::Page;
                }
            }
            let Some(value) = attribute(el, name) else { return Ok(()) };
            if let Some(target) = link(&value, kind) {
                set_attribute(el, name, &target);
                // Style sheets are modified, so their checksums do not match
                // any more, and local files do not support CORS.
                el.remove_attribute("integrity");
                el.remove_attribute("crossorigin");
            }
            Ok(())
        }));
    }

    for (selector, name) in [("[srcset]", "srcset"), ("[data-srcset]", "data-srcset")] {
        let (base, resolver) = (&base, &resolver);
        settings = settings.append_element_content_handler(element!(selector, move |el| {
            if let Some(value) = attribute(el, name) {
                let value = process_srcset(&value, &base.borrow(), &mut **resolver.borrow_mut());
                set_attribute(el, name, &value);
            }
            Ok(())
        }));
    }

    settings = settings
        .append_element_content_handler(element!("[style]", |el| {
            if let Some(value) = attribute(el, "style")
                && let Cow::Owned(value) =
                    process_css(&value, &base.borrow(), &mut **resolver.borrow_mut())
            {
                set_attribute(el, "style", &value);
            }
            Ok(())
        }))
        .append_element_content_handler(text!("style", |chunk| {
            // The text may arrive in several pieces that could split a link;
            // collect everything and output it with the last piece.
            style.borrow_mut().push_str(chunk.as_str());
            if chunk.last_in_text_node() {
                let css = std::mem::take(&mut *style.borrow_mut());
                let css = process_css(&css, &base.borrow(), &mut **resolver.borrow_mut());
                chunk.replace(&css, ContentType::Html);
            } else {
                chunk.remove();
            }
            Ok(())
        }));

    let mut output = Vec::with_capacity(html.len());
    let failed = |error| Error::new(ErrorCode::Protocol, format!("HTML: {error}"));
    let mut rewriter = HtmlRewriter::new(settings, |bytes: &[u8]| output.extend_from_slice(bytes));
    rewriter.write(&html).map_err(failed)?;
    rewriter.end().map_err(failed)?;
    Ok(output)
}

/// Counts the visible characters of a page, not including white space.
pub fn visible_text(html: &[u8]) -> Result<usize> {
    let (all, hidden) = (Cell::new(0), Cell::new(0));
    let count = |text: &str| text.chars().filter(|c| !c.is_whitespace()).count();
    let settings = Settings::new()
        .with_strict(false)
        .append_document_content_handler(doc_text!(|chunk| {
            all.set(all.get() + count(chunk.as_str()));
            Ok(())
        }))
        .append_element_content_handler(text!("script, style, noscript, title", |chunk| {
            hidden.set(hidden.get() + count(chunk.as_str()));
            Ok(())
        }));
    let failed = |error| Error::new(ErrorCode::Protocol, format!("HTML: {error}"));
    let mut rewriter = HtmlRewriter::new(settings, |_: &[u8]| {});
    rewriter.write(html).map_err(failed)?;
    rewriter.end().map_err(failed)?;
    Ok(all.get() - hidden.get())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Processes a page, replacing every link by `[P|A:address]`.
    fn rewrite(html: &str) -> String {
        let page = Url::parse("https://a.org/dir/page.html").unwrap();
        let mut resolver = |kind, url: &Url| {
            Some(format!("{}:{url}", if kind == LinkKind::Page { "P" } else { "A" }))
        };
        String::from_utf8(process_html(html.as_bytes(), None, &page, &mut resolver).unwrap())
            .unwrap()
    }

    #[test]
    fn simple_links() {
        assert_eq!(
            rewrite(r#"<a href="x?a=1&amp;b=2#f">t</a>"#),
            r#"<a href="P:https://a.org/dir/x?a=1&amp;b=2#f">t</a>"#
        );
        assert_eq!(rewrite("<img src=/i.png>"), r#"<img src="A:https://a.org/i.png">"#);
        let unchanged = r##"<a href="#top"></a><a href="mailto:x@y"></a><img src="data:,x">"##;
        assert_eq!(rewrite(unchanged), unchanged);
    }

    #[test]
    fn routes_are_part_of_the_address() {
        assert_eq!(
            rewrite(r##"<a href="#/x">"##),
            r#"<a href="P:https://a.org/dir/page.html#/x">"#
        );
        assert_eq!(rewrite(r#"<a href="/b#!/y">"#), r#"<a href="P:https://a.org/b#!/y">"#);
    }

    #[test]
    fn invisible_text_is_not_counted() {
        let html = "<title>t</title><style>a{}</style><p>a b<script>x()</script></p>\u{e4}";
        assert_eq!(visible_text(html.as_bytes()).unwrap(), 3);
    }

    #[test]
    fn base_element_changes_relative_links() {
        assert_eq!(
            rewrite(r#"<base href="/other/"><a href="x">t</a>"#),
            r#"<a href="P:https://a.org/other/x">t</a>"#
        );
    }

    #[test]
    fn link_elements_depend_on_rel() {
        assert!(rewrite(r#"<link rel="canonical" href="/">"#).contains("P:"));
        assert!(rewrite(r#"<link rel=stylesheet href="/s.css">"#).contains("A:"));
        let hint = r#"<link rel="preconnect" href="https://b.org">"#;
        assert_eq!(rewrite(hint), hint);
        let with_checksum = r#"<link rel="stylesheet" href="s.css" integrity="x" crossorigin>"#;
        assert!(!rewrite(with_checksum).contains("integrity"));
    }

    #[test]
    fn srcset_and_styles() {
        assert_eq!(
            rewrite(r#"<img srcset="a,b.png 1x, c.png 2x">"#),
            r#"<img srcset="A:https://a.org/dir/a,b.png 1x, A:https://a.org/dir/c.png 2x">"#
        );
        assert_eq!(
            rewrite(r#"<p style="background:url(&quot;x.png&quot;)">"#),
            r#"<p style="background:url(&quot;A:https://a.org/dir/x.png&quot;)">"#
        );
        assert_eq!(
            rewrite("<style>@import 'a.css'; b{c:url( d.png )}</style>"),
            "<style>@import \"A:https://a.org/dir/a.css\"; b{c:url(\"A:https://a.org/dir/d.png\")}</style>"
        );
    }

    #[test]
    fn meta_refresh() {
        assert_eq!(
            rewrite(r#"<meta http-equiv="Refresh" content="3; URL='next.html'">"#),
            r#"<meta http-equiv="Refresh" content="3; url=P:https://a.org/dir/next.html">"#
        );
    }

    #[test]
    fn announced_charset_is_written_into_the_page() {
        let page = Url::parse("https://a.org/").unwrap();
        let html = b"<head><meta charset=utf-8></head><a href=\"\xfc\">\xfc</a>";
        let mut links = Vec::new();
        let mut resolver = |_, url: &Url| {
            links.push(url.to_string());
            None
        };
        let output =
            process_html(html, Some(encoding_rs::WINDOWS_1252), &page, &mut resolver).unwrap();
        assert_eq!(
            output,
            b"<head><meta charset=\"windows-1252\"></head><a href=\"\xfc\">\xfc</a>"
        );
        assert_eq!(links, ["https://a.org/%C3%BC"]);
    }
}
