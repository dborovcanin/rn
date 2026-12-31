//! Searches for other programs: what `rn api`'s `search` and `rn query`
//! answer. The same providers as the window, read-only: the stores and the
//! caches are only read, nothing is fetched, launched or opened. Each item
//! carries what a caller needs to act itself.

use crate::clipboard::{self, Store};
use crate::config::Config;
use crate::files::{self, FileIndex};
use crate::frecency::Frecency;
use crate::planner::{self, Planner};
use crate::rank::{self, Ranker, Weights};
use crate::views::{self, Kind, ROOT_APPS_FIRST, ROOT_FILES_FROM, VIEWS};
use crate::{apps, calc, calendar, emoji, weather, web};
use serde::Serialize;
use std::cell::LazyCell;
use std::path::Path;

#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Item {
    pub view: String,
    pub provider: &'static str,
    pub title: String,
    pub subtitle: String,
    pub icon: String,
    /// `app`, `file`, `calc`, `weather`, `calendar`, `reminder`, `note`,
    /// `emoji`, `web` or `clipboard`.
    pub kind: &'static str,
    /// What to act on: a desktop-entry id, an absolute path, a result, a
    /// reading, a planner item's local day and time, an emoji, a URL, or a
    /// clipboard entry's id.
    pub value: String,
}

/// A view as the API lists it.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct ViewInfo {
    pub name: String,
    pub title: String,
    pub prefix: Option<String>,
}

/// The views a search can name, then each web search engine.
pub fn views(config: &Config) -> Vec<ViewInfo> {
    let (view_prefixes, _) = config.prefixes();
    let built_in = VIEWS
        .iter()
        .enumerate()
        // A translation would have to be fetched.
        .filter(|(_, v)| !matches!(v.kind, Kind::Ai | Kind::Scripts | Kind::Translate))
        .map(|(i, v)| ViewInfo {
            name: v.name.into(),
            title: v.title.into(),
            prefix: view_prefixes.get(i).map(Into::into),
        });
    let (prefixes, _) = web::prefixes(&config.web, &view_prefixes);
    let engines = prefixes.into_iter().map(|(prefix, i)| ViewInfo {
        name: prefix.clone(),
        title: config.web.engines[i].name.clone(),
        prefix: Some(prefix),
    });
    built_in.chain(engines).collect()
}

/// The best `limit` items for `query` in `view` (`root`, any view's name,
/// or a web prefix). A prefix typed in `query` switches as in the window.
pub fn search(
    config: &Config,
    data: &Path,
    view: &str,
    query: &str,
    limit: usize,
) -> Result<Vec<Item>, String> {
    let (view_prefixes, _) = config.prefixes();
    let (prefixes, _) = web::prefixes(&config.web, &view_prefixes);
    let engine = |name: &str| prefixes.iter().find(|(p, _)| p == name).map(|(_, i)| *i);
    let (mut view, mut query) = (view.to_string(), query);
    if view == views::ROOT {
        if let Some((i, rest)) = view_prefixes.split(query) {
            (view, query) = (VIEWS[i].name.into(), rest);
        } else if let Some((prefix, rest)) = query.split_once(':')
            && engine(prefix).is_some()
        {
            (view, query) = (prefix.into(), rest);
        }
    }
    let mut search = Search {
        config,
        data,
        view: &view,
        query: query.trim(),
        limit,
        ranker: Ranker::default(),
        frecency: LazyCell::new(Box::new(|| Frecency::open_read_only(data))),
        items: Vec::new(),
    };
    if let Some(i) = engine(&view) {
        search.web(i);
        return Ok(search.items);
    }
    match views::index(&view).map(|i| VIEWS[i].kind) {
        Some(Kind::Root) => {
            if !search.conversion() {
                search.calc(false);
            }
            let calc_count = search.items.len();
            let apps_by_name = search.apps(!search.query.is_empty());
            if search.query.chars().count() >= ROOT_FILES_FROM {
                let split = calc_count + apps_by_name.min(ROOT_APPS_FIRST).min(limit);
                let trailing_apps = search.items.split_off(split);
                search.files();
                search.items.extend(trailing_apps);
            }
        }
        Some(Kind::Apps) => {
            search.apps(false);
        }
        Some(Kind::Files) => search.files(),
        Some(Kind::Clipboard) => search.clipboard(),
        Some(Kind::Calc) => search.calc(true),
        Some(Kind::Weather) => search.weather(),
        Some(Kind::Calendar) => search.calendar(),
        Some(Kind::Reminders) => search.reminders()?,
        Some(Kind::Emoji) => search.emoji(),
        _ => return Err(format!("no view {view:?} to search")),
    }
    search.items.truncate(limit);
    Ok(search.items)
}

struct Search<'a> {
    config: &'a Config,
    data: &'a Path,
    view: &'a str,
    query: &'a str,
    limit: usize,
    ranker: Ranker,
    /// Read once something is ranked by it: after years of use that takes
    /// longer than most searches.
    frecency: LazyCell<Frecency, Box<dyn FnOnce() -> Frecency + 'a>>,
    items: Vec<Item>,
}

impl Search<'_> {
    fn push(&mut self, provider: &'static str, kind: &'static str, parts: [String; 4]) {
        let [title, subtitle, icon, value] = parts;
        self.items.push(Item {
            view: self.view.into(),
            provider,
            title,
            subtitle,
            icon,
            kind,
            value,
        });
    }

    fn apps(&mut self, names_first: bool) -> usize {
        let apps = apps::load();
        let now = clipboard::now();
        let frecency = &self.frecency;
        let limit = if names_first { usize::MAX } else { self.limit };
        let order = self.ranker.rank_by(&apps, self.query, limit, |i| {
            rank::boost(&frecency.signals(&apps[i].key()), Weights::APPS, now)
        });
        let (order, names) = if names_first {
            self.ranker.names_first(&apps, self.query, order)
        } else {
            (order, 0)
        };
        for i in order.into_iter().take(self.limit) {
            let app = &apps[i];
            let id = app.key()["app:".len()..].to_string();
            let parts = [app.name.clone(), app.subtitle.clone(), app.icon.clone(), id];
            self.push("apps", "app", parts);
        }
        names
    }

    fn files(&mut self) {
        if self.query.is_empty() {
            return;
        }
        let index = FileIndex::open(&crate::index::path());
        let hits = index
            .search(
                self.query,
                self.limit.saturating_mul(files::CANDIDATES_PER_RESULT),
                &|| false,
            )
            .unwrap_or_default();
        let (ranked, _) = files::rank_with_history(
            files::with_times(hits, &|| false).unwrap_or_default(),
            self.query,
            &self.frecency,
            clipboard::now(),
            self.limit,
            &|| false,
        )
        .unwrap_or_default();
        for c in ranked {
            let (dir, name) = c.hit.path.rsplit_once('/').unwrap_or(("", &c.hit.path));
            let icon = if c.hit.is_dir {
                "folder"
            } else if c.executable.is_some() {
                "application-x-executable"
            } else {
                "text-x-generic"
            };
            let dir = crate::dirs::tilde(if dir.is_empty() { "/" } else { dir });
            let parts = [name.to_string(), dir, icon.into(), c.hit.path.clone()];
            self.push("files", "file", parts);
        }
    }

    fn calc(&mut self, eager: bool) {
        for answer in calc::answers(self.query, eager) {
            if answer.error {
                continue;
            }
            let parts = [
                answer.title,
                answer.subtitle,
                "accessories-calculator".into(),
                answer.copy,
            ];
            self.push("calc", "calc", parts);
        }
    }

    fn clipboard(&mut self) {
        let Some(store) = Store::open_read_only(self.data) else {
            return;
        };
        let entries = store.list().unwrap_or_default();
        let now = clipboard::now();
        let order =
            clipboard::rank_entries(&entries, &mut self.ranker, self.query, self.limit, now);
        for i in order.into_iter().take(self.limit) {
            let e = &entries[i];
            let age = clipboard::age_long(now - e.used_at);
            let icon = match e.kind {
                clipboard::Kind::Text => "text-x-generic",
                clipboard::Kind::Link => "text-html",
                clipboard::Kind::File => "folder",
                clipboard::Kind::Image => "image-x-generic",
            };
            let parts = [e.preview.clone(), age, icon.into(), e.id.to_string()];
            self.push("clipboard", "clipboard", parts);
        }
    }

    /// The cached forecasts, home first: those whose place matches the
    /// query, or all of them. Places not cached are not looked up.
    fn weather(&mut self) {
        let now = clipboard::now();
        let wanted = self.query.to_lowercase();
        let forecasts = weather::cached()
            .into_iter()
            .chain(weather::cached_places());
        let mut seen = Vec::new();
        for f in forecasts {
            if seen.contains(&f.place.name) || !f.place.name.to_lowercase().contains(&wanted) {
                continue;
            }
            seen.push(f.place.name.clone());
            let icon = weather::icon(f.now.code, f.now.day);
            let parts = [f.place.name.clone(), f.summary(now), icon, f.summary(now)];
            self.push("weather", "weather", parts);
        }
    }

    fn calendar_row(&mut self, row: calendar::Answer) {
        let icon = calendar::ICON.into();
        let parts = [row.value.clone(), row.description, icon, row.value];
        self.push("calendar", "calendar", parts);
    }

    /// Root's time conversion; false when the query is not one.
    fn conversion(&mut self) -> bool {
        let format = &self.config.footer.date_format;
        let answer = calendar::conversion(self.query, chrono::Local::now(), format);
        let found = answer.is_some();
        if let Some(found) = answer {
            self.calendar_row(found.answer);
        }
        found
    }

    fn calendar(&mut self) {
        match calendar::evaluate(
            self.query,
            chrono::Local::now(),
            &self.config.footer.date_format,
        ) {
            Some(calendar::ResultView::Rows(rows)) => {
                for row in rows {
                    self.calendar_row(row);
                }
            }
            Some(calendar::ResultView::Date(date)) => {
                let parts = [
                    date.format("%A, %B %-d, %Y").to_string(),
                    String::new(),
                    calendar::ICON.into(),
                    date.to_string(),
                ];
                self.push("calendar", "calendar", parts);
            }
            _ => {}
        }
    }

    fn reminders(&mut self) -> Result<(), String> {
        let ((items, texts), now) = (Planner::read(self.data)?, clipboard::now());
        let found = planner::agenda(&items, &texts, self.query, now, &mut self.ranker)?;
        for listed in found.into_iter().take(self.limit) {
            let (item, day) = (listed.item, listed.day);
            let overdue = if listed.overdue { "Overdue" } else { "" };
            let mut subtitle = vec![
                overdue.into(),
                listed.when(),
                listed.about(&texts, self.query, now, 1),
            ];
            subtitle.retain(|text| !text.is_empty());
            let (kind, icon, value) = match item.time {
                Some(time) => {
                    let at = day.and_time(time).format("%Y-%m-%d %H:%M");
                    ("reminder", "alarm-symbolic", at.to_string())
                }
                None => ("note", "text-x-generic-symbolic", day.to_string()),
            };
            let parts = [item.title.clone(), subtitle.join(" · "), icon.into(), value];
            self.push("planner", kind, parts);
        }
        Ok(())
    }

    fn emoji(&mut self) {
        let now = clipboard::now();
        let frecency = &self.frecency;
        let found = emoji::search(&mut self.ranker, self.query, self.limit, |e| {
            rank::boost(&frecency.signals(&e.key()), Weights::APPS, now)
        });
        for e in found {
            let parts = [e.title(), e.group.into(), e.emoji.into(), e.emoji.into()];
            self.push("emoji", "emoji", parts);
        }
    }

    fn web(&mut self, engine: usize) {
        if self.query.is_empty() {
            return;
        }
        let engine = &self.config.web.engines[engine];
        let url = web::url(engine, self.query);
        let parts = [
            format!("Search {} for {}", engine.name, self.query),
            url.clone(),
            "web-browser".into(),
            url,
        ];
        self.push("web", "web", parts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("rn-query-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn prefixes_in_root_switch_to_their_view() {
        let (config, dir) = (Config::default(), data("prefix"));
        let calc = search(&config, &dir, "root", "= 2^10", 5).unwrap();
        assert_eq!((calc[0].view.as_str(), calc[0].kind), ("calc", "calc"));
        assert_eq!(calc[0].value, "1024");
        let emoji = search(&config, &dir, "root", "e: rocket", 5).unwrap();
        assert_eq!((emoji[0].view.as_str(), emoji[0].kind), ("emoji", "emoji"));
        assert_eq!(
            (emoji[0].title.as_str(), emoji[0].value.as_str()),
            ("Rocket", "🚀")
        );
        let web = search(&config, &dir, "root", "gh: gtk4 layer", 5).unwrap();
        assert_eq!((web[0].view.as_str(), web[0].kind), ("gh", "web"));
        assert!(
            web[0]
                .value
                .starts_with("https://github.com/search?q=gtk4%20layer")
        );
        assert!(search(&config, &dir, "web", "", 5).unwrap().is_empty());
        assert!(search(&config, &dir, "nope", "x", 5).is_err());
        assert!(
            search(&config, &dir, "ai", "x", 5).is_err(),
            "the chat is not searched"
        );
        assert!(
            search(&config, &dir, "root", "l: hello", 5).is_err(),
            "nothing is fetched"
        );
    }

    #[test]
    fn root_converts_times_and_leaves_the_rest_to_the_calculator() {
        let (config, dir) = (Config::default(), data("time"));
        let first = |query| search(&config, &dir, "root", query, 5).unwrap().remove(0);
        let time = first("2026-12-14 3pm GMT to CET");
        assert_eq!(
            (time.view.as_str(), time.kind, time.value.as_str()),
            ("root", "calendar", "2026-12-14 16:00:00")
        );
        let units = first("90 min to hours");
        assert_eq!((units.kind, units.value.as_str()), ("calc", "1.5 hours"));
    }

    #[test]
    fn the_clipboard_is_searched_without_writing() {
        let (config, dir) = (Config::default(), data("clip"));
        assert!(
            search(&config, &dir, "clipboard", "", 5)
                .unwrap()
                .is_empty()
        );
        assert!(!dir.exists(), "nothing created");
        let mut store = Store::open(&dir).unwrap();
        let limits = clipboard::Limits {
            max_entries: 0,
            max_total: 0,
        };
        store.insert("text/plain", b"apple pie", 1, limits).unwrap();
        let id = store
            .insert("text/plain", b"banana", 2, limits)
            .unwrap()
            .unwrap();
        let found = search(&config, &dir, "clipboard", "banana", 5).unwrap();
        assert_eq!(found.len(), 1);
        assert_eq!(
            (found[0].kind, found[0].value.clone()),
            ("clipboard", id.to_string())
        );
        assert!(!dir.join("frecency.db").exists(), "no use table made");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn views_list_the_searchable_ones_and_the_engines() {
        let names: Vec<String> = views(&Config::default())
            .into_iter()
            .map(|v| v.name)
            .collect();
        assert!(names.starts_with(&["root".into(), "apps".into(), "files".into()]));
        assert!(names.contains(&"web".into()) && names.contains(&"gh".into()));
        for name in ["ai", "scripts", "translate"] {
            assert!(!names.contains(&name.into()), "{name}");
        }
    }
}
