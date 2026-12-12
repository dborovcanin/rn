//! Web search: the engines of `[web]`, each opened as `<prefix>: query`,
//! the default one also as `web: query`. Return opens the engine's search
//! page for the query in the browser.

use crate::config::{Engine, Web};
use crate::views::VIEWS;

/// Opens the default engine.
pub const DEFAULT_PREFIX: &str = "web";

/// The search page of `engine` for `query`.
pub fn url(engine: &Engine, query: &str) -> String {
    engine.url.replace("{query}", &encode(query.trim()))
}

/// Percent-encodes all but RFC 3986's unreserved characters.
pub fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Each prefix that opens an engine, by index into `web.engines`: `web` for
/// the default engine, then each engine's own. A prefix a view or an
/// earlier engine has, or that cannot be typed, is dropped with a warning.
pub fn prefixes(web: &Web) -> (Vec<(String, usize)>, Vec<String>) {
    let default = web.engines.iter().position(|e| e.id == web.default);
    let mut warnings = Vec::new();
    if default.is_none() && !web.engines.is_empty() {
        warnings.push(format!(
            "[web] default = {:?} is no engine's id; web: opens nothing",
            web.default
        ));
    }
    let wanted = default
        .map(|i| (DEFAULT_PREFIX.to_string(), i))
        .into_iter()
        .chain(
            web.engines
                .iter()
                .enumerate()
                .filter_map(|(i, e)| Some((e.prefix.clone()?, i))),
        );
    let mut found: Vec<(String, usize)> = Vec::new();
    for (prefix, i) in wanted {
        let name = &web.engines[i].name;
        let typeable = !prefix.is_empty()
            && !prefix.contains(|c: char| c == ':' || c == '=' || c.is_whitespace());
        if !typeable {
            warnings.push(format!(
                "{name}: prefix {prefix:?} cannot be typed; it is ignored"
            ));
        } else if let Some(view) = VIEWS.iter().find(|v| v.prefix == Some(prefix.as_str())) {
            warnings.push(format!(
                "{name}: prefix {prefix}: belongs to the {} view; it is ignored",
                view.name
            ));
        } else if let Some((_, other)) = found.iter().find(|(p, _)| *p == prefix) {
            warnings.push(format!(
                "{name}: prefix {prefix}: belongs to {}; it is ignored",
                web.engines[*other].name
            ));
        } else {
            found.push((prefix, i));
        }
    }
    (found, warnings)
}

/// The engine whose prefix starts `query`, and the rest of the query
/// without the space after the colon.
pub fn split_prefix<'q>(prefixes: &[(String, usize)], query: &'q str) -> Option<(usize, &'q str)> {
    let (prefix, rest) = query.split_once(':')?;
    let (_, i) = prefixes.iter().find(|(p, _)| p == prefix)?;
    Some((*i, rest.strip_prefix(' ').unwrap_or(rest)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_are_percent_encoded_into_the_url() {
        let web = Web::default();
        assert_eq!(
            url(&web.engines[0], " rust & gtk4 ć/? "),
            "https://duckduckgo.com/?q=rust%20%26%20gtk4%20%C4%87%2F%3F"
        );
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn prefixes_skip_views_and_repeats() {
        let mut web = Web::default();
        web.engines[2].prefix = Some("a".into()); // the apps view's
        web.engines[3].prefix = Some("gh".into()); // GitHub's
        let (prefixes, warnings) = prefixes(&web);
        assert_eq!(prefixes, [("web".to_string(), 0), ("gh".to_string(), 1)]);
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(
            split_prefix(&prefixes, "web: gtk list"),
            Some((0, "gtk list"))
        );
        assert_eq!(split_prefix(&prefixes, "gh:rn"), Some((1, "rn")));
        assert_eq!(split_prefix(&prefixes, "aw: sway"), None);

        web.default = "none".into();
        let (prefixes, warnings) = super::prefixes(&web);
        assert_eq!(prefixes, [("gh".to_string(), 1)]);
        assert!(warnings[0].contains("no engine"), "{warnings:?}");
    }
}
