//! The window: a search field and a list, on a layer surface above other
//! windows, plus a preview pane in the clipboard and files views. Hidden between uses,
//! not destroyed, so showing it is instant; and showing it again on the same
//! view and query rebuilds nothing.

use crate::actions::{Actions, choice, has_actions, keys};
use crate::background::{Background, ClipState};
use crate::calendar::{Calendar, Move as CalendarMove};
use crate::chat::Chat;
use crate::copy::{Completion, Copies, CopyRequest};
use crate::daemon;
use crate::details::Details;
use crate::dialog::Dialog;
use crate::favicons::Favicons;
use crate::footer::{Footer, Hint, hint};
use crate::icons;
use crate::item_search::ItemSearch;
use crate::loader::Loader;
use crate::output::Output;
use crate::prefault;
use crate::preview::{Preview, Source};
use crate::reminders::Reminders;
use crate::rows::{
    Action, Card, Headings, Icon, ItemChange, More, PINNED_STAR, Row, RowList, Tool,
};
use crate::search::{FileSearch, Found};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use rn::apps::{self, App};
use rn::calc::{self, Answer};
use rn::calendar;
use rn::clipboard::{
    self, Edit as ClipEdit, History as ClipHistory, Kind as ClipKind, PendingEdit,
};
use rn::config::Engine;
use rn::emoji;
use rn::files;
use rn::frecency::Frecency;
use rn::ipc::ClipOp;
use rn::process::{self, Event, Input, Limit, Outcome, Phase, Running};
use rn::quick;
use rn::rank::{self, Ranker, Weights};
use rn::scripts::{ArgMemory, Mode, Script, ScriptRow, Scripts};
use rn::shell::{self, Shell};
use rn::theme::Color;
use rn::translate::{self, Language, Translated};
use rn::views::{self, Kind, Prefixes, ROOT_APP_CANDIDATES, ROOT_FILES_FROM, VIEWS};
use rn::weather::{self, Forecast, Place};
use std::borrow::Cow;
use std::cell::{Cell, OnceCell, RefCell};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

mod planner;

/// The footer's share of the height, under the list.
const FOOTER_HEIGHT: i32 = 32;
/// The list's width beside the preview.
const PREVIEWED_LIST_WIDTH: i32 = 380;
/// Apps listed for a query in the apps view.
const MAX_APPS: usize = 50;
const ROOT_FILES: usize = 100;
/// Files listed in `f:` at first, and added by each "Show more".
const FILES_LIMIT: usize = 1000;
/// Emoji listed at once; typing narrows the rest.
const MAX_EMOJI: usize = 100;
/// Rows a list or live script may print in one run.
const SCRIPT_ROWS: usize = 2000;
/// How long Return and Ctrl+C are ignored on a row that took the selection
/// from a countdown that ended: they were meant for the one before.
const MOVED_GRACE: Duration = Duration::from_millis(500);
/// How often `@every` scripts are checked for being due.
const EVERY_TICK: Duration = Duration::from_secs(60);
/// A live script runs this long after the last key.
const LIVE_DEBOUNCE: Duration = Duration::from_millis(120);
/// Root before anything is typed, when not compact: the apps and scripts
/// used most, then apps by name, this many: more than the list shows at any
/// font size, so it is never left half empty; the rest scrolls.
const ROOT_TOP: usize = MAX_APPS;
/// A place typed in `w:`, or a text in `l:`, is looked up this long after
/// the last key.
const LOOKUP_DEBOUNCE: Duration = Duration::from_millis(400);
/// Clipboard entries listed; a query searches all of them.
const CLIP_ROWS: usize = 100;
/// Root, while typing, keeps the last query's file rows until the new ones
/// arrive, so they do not drop out on every key; files slower than this
/// leave the apps alone.
const APPS_ALONE_AFTER: Duration = Duration::from_millis(200);
/// How often the footer's number grows while files are counted: counting
/// 890k paths takes 40 to 190 ms.
const COUNT_TICK: Duration = Duration::from_millis(40);

/// Reads `config.toml` for what the window shows: the footer's formats and
/// whether anything moves. The rest is for the caller.
fn apply_config(footer: &Footer, loaders: &[&Loader]) -> rn::config::Config {
    let config = rn::config::load();
    footer.set_formats(&config.footer);
    for loader in loaders {
        loader.set_animate(config.window.animations);
    }
    if let Some(settings) = gtk::Settings::default() {
        settings.set_gtk_enable_animations(config.window.animations);
    }
    config
}

/// Loads `theme.toml` into `css` and sets its icon theme; returns the colour
/// of matches and the text's scale.
fn apply_theme(css: &gtk::CssProvider) -> (Color, f32) {
    let theme = rn::theme::load();
    icons::set_theme(&theme.window.icon_theme);
    css.load_from_string(&theme.css());
    (theme.colors.clipboard_match, theme.font.scale())
}

struct Menu {
    client: async_channel::Sender<Option<String>>,
    rows: Arc<[ScriptRow]>,
    /// With `--preview`: the folder the rows' relative paths start from.
    preview: Option<PathBuf>,
}

/// How long the window is hidden before `drop_caches`; tests do not wait.
const IDLE: Duration = Duration::from_secs(if cfg!(debug_assertions) { 2 } else { 60 });

pub struct Launcher {
    window: gtk::Window,
    /// When the window was hidden, as `prefault::since_boot`.
    hidden_since: Cell<Duration>,
    /// Keep keyboard focus until Escape is up so the next window never
    /// receives a held Escape when the compositor restores focus.
    hide_on_escape_release: Cell<bool>,
    /// The C of a Ctrl+C that cancels is still down.
    cancel_held: Cell<bool>,
    css: gtk::CssProvider,
    clipboard_match: Cell<Color>,
    text_scale: Cell<f32>,
    entry: gtk::Entry,
    /// The rest of a command from the shell's history, after the text typed.
    suggestion: gtk::Label,
    chip: gtk::Label,
    bar: gtk::Box,
    /// "Ask AI Tab", right of the field in root.
    ask: gtk::Box,
    /// The bar and the list, hidden while the chat shows.
    search: gtk::Box,
    chat: Chat,
    /// The line under the chat's header, sliding while a reply waits.
    chat_loader: Rc<Loader>,
    ai_config: RefCell<rn::config::Ai>,
    /// `[files] terminal`, for Shift+Return on a file or folder.
    terminal: RefCell<String>,
    /// The chat's backends, made when the chat first opens, and the one
    /// the conversation is with.
    backends: RefCell<Vec<rn::ai::Named>>,
    active: Cell<usize>,
    /// The conversation, and whether a reply is being written.
    history: RefCell<Vec<rn::ai::Message>>,
    replying: Cell<bool>,
    /// Counts conversations, so a reply to an old one is dropped.
    chat_generation: Cell<u64>,
    /// The backend's models, once listed; while they are listed, and while
    /// the pickers are filled in, which is not a pick.
    models: RefCell<Vec<(usize, rn::ai::Model)>>,
    models_loading: Cell<bool>,
    models_generation: Cell<u64>,
    filling_picks: Cell<bool>,
    /// The effort last picked, kept for the next model that takes it.
    effort_picked: RefCell<Option<String>>,
    /// A script view's `@arg` fields, after the search field.
    fields: RefCell<Vec<gtk::Entry>>,
    /// The argument index and path fixed by a folder result.
    folder_scope: RefCell<Option<(usize, String)>>,
    folder_pill: gtk::Label,
    /// Beside the calendar's chip, while its field searches.
    search_pill: gtk::Label,
    directory_picker: RefCell<Option<gio::Cancellable>>,
    arg_memory: RefCell<ArgMemory>,
    body: gtk::Box,
    rows: Rc<RowList>,
    /// The footer shows the number of results.
    counted: Cell<bool>,
    /// Matches past the most rows the view lists.
    unlisted: Cell<usize>,
    /// Every file the query finds, once counted (see `count_files`).
    files_total: Cell<Option<usize>>,
    /// The files counted so far, until then.
    files_counted: Cell<usize>,
    actions: Actions,
    preview: Rc<Preview>,
    calendar: OnceCell<Calendar>,
    /// The day last selected in it, shown again once the field is empty.
    calendar_day: Cell<chrono::NaiveDate>,
    /// How many of the rows are items of the day shown.
    day_items: Cell<usize>,
    /// The keys are for the list of that day's items, not for the month.
    in_day: Cell<bool>,
    /// The calendar's field searches the planner's items.
    searching: Cell<bool>,
    /// The item the dialog asks about, its day, and the change.
    asked_item: Cell<Option<(i64, chrono::NaiveDate, ItemChange)>>,
    /// The user changed an item in `rem:`, which is not listed again yet.
    item_changed: Cell<bool>,
    details: OnceCell<Details>,
    output: Output,
    footer: Footer,
    /// Asks before a quick action with a `warning`.
    dialog: Rc<Dialog>,
    loader: Rc<Loader>,
    /// The view shown, an index into `VIEWS`.
    view: Cell<usize>,
    /// Which of `VIEWS` are the field alone until something is typed.
    compact: Cell<[bool; VIEWS.len()]>,
    /// `[shell]`: what runs `!` commands, and the commands in its history
    /// while the window needs them.
    shell: Cell<Shell>,
    shell_config: RefCell<rn::config::Shell>,
    commands: RefCell<Option<Vec<String>>>,
    commands_loading: Cell<bool>,
    /// Counts what `forget_commands` dropped, reads under way among it.
    commands_forgotten: Cell<u64>,
    /// Ctrl+R: the rows are commands of the history, not the one typed.
    recalling: Cell<bool>,
    /// The prefixes that open `VIEWS`.
    prefixes: RefCell<Prefixes>,
    /// The width and full height now.
    window_size: Cell<(i32, i32)>,
    /// Those of each of `VIEWS`, and of what is not in it.
    view_sizes: Cell<[(i32, i32); VIEWS.len()]>,
    general_size: Cell<(i32, i32)>,
    /// `--size` for what is shown, and for the view about to be.
    call_size: Cell<Option<(i32, i32)>>,
    next_size: Cell<Option<(i32, i32)>>,
    /// Set while the field's text is changed from here, not typed.
    quiet: Cell<bool>,
    /// Counts refreshes; results for an older one are dropped.
    generation: Cell<u64>,
    calculating: Cell<bool>,
    calc_running: Cell<bool>,
    calc_pending: RefCell<Option<(u64, String)>>,
    apps: RefCell<Vec<App>>,
    pub(super) app_watch: crate::app_watch::AppWatch,
    ranker: Rc<RefCell<Ranker>>,
    frecency: RefCell<Frecency>,
    files: FileSearch,
    items: ItemSearch,
    scripts: RefCell<Scripts>,
    /// The scripts folder as it was read (`scripts::stamp`).
    scripts_stamp: Cell<u64>,
    /// The script whose view is shown, over `view`.
    script: RefCell<Option<Script>>,
    /// `[web]`'s engines, and the prefixes that open them.
    engines: RefCell<Vec<Engine>>,
    engine_prefixes: RefCell<Vec<(String, usize)>>,
    /// The web search engine whose view is shown, over `view`.
    engine: Cell<Option<usize>>,
    /// `[quick]`'s menus, and the one shown, over `view`.
    quick_menus: RefCell<Vec<quick::Menu>>,
    quick: RefCell<Option<QuickView>>,
    /// `[weather]`, the home forecast fetched last and why the last fetch
    /// failed; when a fetch last started, in unix seconds.
    weather: RefCell<rn::config::Weather>,
    forecast: RefCell<Option<Forecast>>,
    /// `[weather] places`' forecasts, fetched with home's.
    place_forecasts: RefCell<Vec<Forecast>>,
    weather_error: RefCell<Option<String>>,
    weather_tried: Cell<i64>,
    /// `w: <place>`: the places found and the first one's forecast, or why
    /// not.
    places: RefCell<Option<PlaceLookup>>,
    /// `[translate] languages`, and what `l:` asked for last with the answer.
    languages: RefCell<Vec<Language>>,
    translation: RefCell<Option<(translate::Request, Result<Translated, String>)>>,
    /// Counts what `w:` and `l:` look up, so an older lookup is dropped; the
    /// one waiting for typing to pause.
    lookup_generation: Cell<u64>,
    lookup_wait: RefCell<Option<glib::SourceId>>,
    running: RefCell<Option<Running>>,
    /// Counts runs; events of an older one are dropped.
    run_generation: Cell<u64>,
    /// The limit the newest run's output passed, and whether that stopped it.
    output_cut: RefCell<Option<(String, bool)>>,
    /// The index was rebuilt or the apps changed while the action menu was
    /// open; the list is searched again once it closes.
    refresh_waiting: Cell<bool>,
    /// What a list or live script printed.
    script_rows: RefCell<Vec<ScriptRow>>,
    /// The next line of a live run replaces the rows of the last one, so
    /// they stay until the new ones come.
    rows_fresh: Cell<bool>,
    /// A live run waiting for the next key.
    live_wait: RefCell<Option<glib::SourceId>>,
    countdown_tick: RefCell<Option<glib::SourceId>>,
    /// Script and value of each countdown being cancelled.
    cancelling: RefCell<Vec<(PathBuf, String)>>,
    /// Values cancelled since the shown list's run started, which that run
    /// may still print.
    cancelled: RefCell<Vec<String>>,
    /// When a countdown's end moved the selection, and to which row.
    selection_moved: Cell<Option<(Instant, Option<usize>)>>,
    dmenu: RefCell<Option<Menu>>,
    menu_pending: RefCell<Option<(u64, String)>>,
    menu_running: Cell<bool>,
    menu_searching: Cell<bool>,
    menu_pick_pending: Cell<bool>,
    /// When each `@every` script last started, by name.
    every_ran: RefCell<std::collections::HashMap<String, Instant>>,
    /// Root: the rows ranked at once (calculator, then apps) for the current
    /// query; the files go below them.
    root_apps: RefCell<Vec<Row>>,
    /// Root shows file rows of the last query, or only its rows, until the
    /// files of this one arrive (see `APPS_ALONE_AFTER`).
    root_wait: RefCell<Option<glib::SourceId>>,
    /// Every row shown is the last query's: this one's files or script have
    /// yet to answer. In root, when nothing matched it by name either.
    rows_stale: Cell<bool>,
    /// The key pressed on such a row: it acts on the first row of the query
    /// typed once that is known.
    first_pick: Cell<Option<Pick>>,
    /// Keep the same action when rescanning or adding files to the same query.
    root_keep_selection: Cell<bool>,
    files_pending: Cell<bool>,
    /// Files `f:` lists for the query: `FILES_LIMIT` more each time its
    /// last row is picked, back to `FILES_LIMIT` with every new query.
    files_shown: Cell<usize>,
    /// Whether every result of the newest query is listed: a window hidden
    /// before its files came lists the query again when shown.
    settled: Cell<bool>,
    /// The view whose rows are listed now.
    listed: Cell<Kind>,
    me: std::rc::Weak<Self>,
    clip: RefCell<Option<ClipHistory>>,
    /// Edits to the history not stored yet, oldest first.
    clip_writes: RefCell<VecDeque<PendingEdit>>,
    copies: Copies,
    copy_done: RefCell<Option<async_channel::Receiver<Completion>>>,
    favicons_enabled: bool,
    favicons: RefCell<Option<Favicons>>,
    favicon_wait: RefCell<Option<(gdk::FrameClock, glib::SignalHandlerId)>>,
    /// The watcher, to pause and resume the clipboard history.
    background: RefCell<Option<Rc<Background>>>,
    reminders: OnceCell<Rc<Reminders>>,
}

/// A key that acts on the selected row.
#[derive(Clone, Copy)]
enum Pick {
    Return,
    CtrlReturn,
    ShiftReturn,
    CopyPath,
    Actions,
    /// Edits an item of the planner.
    Edit,
}

/// A quick action menu as shown, and the action its warning is about.
struct QuickView {
    menu: quick::Menu,
    list: Option<Script>,
    asked: Option<usize>,
}

struct QuickDetails<'a> {
    title: &'a str,
    subtitle: &'a str,
    icon: &'a str,
    available: bool,
}

impl Launcher {
    pub fn new() -> Rc<Self> {
        let display = gdk::Display::default().expect("GTK is initialised");
        let css = gtk::CssProvider::new();
        let (clipboard_match, text_scale) = apply_theme(&css);
        // Above the user's own ~/.config/gtk-4.0/gtk.css, which colours every
        // list and scrolled window and would square off the frame's insides.
        gtk::style_context_add_provider_for_display(
            &display,
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_USER + 1,
        );

        let window = gtk::Window::new();
        window.add_css_class("rn");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        window.set_namespace(Some("rn"));
        window.set_anchor(Edge::Top, true);
        // As small as the content: the field alone, or the field and the
        // list. A resizable window keeps the size it was first shown at.
        window.set_resizable(false);

        let chip = gtk::Label::new(None);
        chip.add_css_class("chip");
        chip.set_visible(false);
        let entry = gtk::Entry::new();
        entry.set_hexpand(true);
        entry.set_placeholder_text(Some("Search"));
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
        bar.add_css_class("bar");
        let suggestion = gtk::Label::new(None);
        suggestion.add_css_class("suggestion");
        suggestion.set_halign(gtk::Align::Start);
        suggestion.set_valign(gtk::Align::Start);
        suggestion.set_single_line_mode(true);
        suggestion.set_ellipsize(gtk::pango::EllipsizeMode::End);
        suggestion.set_can_target(false);
        suggestion.set_visible(false);
        let field = gtk::Overlay::new();
        field.set_child(Some(&entry));
        field.add_overlay(&suggestion);
        let search_pill = gtk::Label::new(Some("Search"));
        search_pill.add_css_class("search-pill");
        search_pill.set_visible(false);
        bar.append(&chip);
        bar.append(&search_pill);
        bar.append(&field);
        // Right of the field in root: Tab opens the chat, as in vicinae.
        let ask = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        ask.add_css_class("ask-ai");
        ask.set_valign(gtk::Align::Center);
        ask.append(&gtk::Label::new(Some("Ask AI")));
        let tab = gtk::Label::new(Some("Tab"));
        tab.add_css_class("keycap");
        ask.append(&tab);
        bar.append(&ask);
        let folder_pill = gtk::Label::new(None);
        folder_pill.add_css_class("folder-pill");
        folder_pill.set_valign(gtk::Align::Center);
        folder_pill.set_single_line_mode(true);
        folder_pill.set_ellipsize(gtk::pango::EllipsizeMode::Start);
        folder_pill.set_max_width_chars(32);
        folder_pill.set_visible(false);
        bar.append(&folder_pill);

        let rows = RowList::new();
        let ranker = Rc::new(RefCell::new(Ranker::default()));
        let preview = Preview::new(ranker.clone(), clipboard_match);
        preview.root.set_visible(false);
        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.add_css_class("body");
        body.set_vexpand(true);
        body.append(&rows.scroller);
        body.append(&preview.root);
        let output = Output::new();
        body.append(&output.root);
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 0);
        frame.add_css_class("frame");
        // Children are clipped to the rounded corners.
        frame.set_overflow(gtk::Overflow::Hidden);
        let loader = Loader::new();
        // The field and the list, or the chat in their place.
        let search = gtk::Box::new(gtk::Orientation::Vertical, 0);
        search.set_vexpand(true);
        search.append(&bar);
        search.append(&loader.root);
        search.append(&body);
        frame.append(&search);
        let chat_loader = Loader::new();
        let chat = Chat::new(&chat_loader.root);
        frame.append(&chat.root);
        let footer = Footer::new();
        let config = apply_config(&footer, &[&loader, &chat_loader]);
        preview.set_sizes_kept(config.files.folder_sizes);
        let compact = config.compact();
        let prefixes = view_prefixes(&config);
        let shell = configured_shell(&config.shell);
        let view_sizes = config.sizes();
        let (width, height) = view_sizes[0];
        window.set_default_size(width, if compact[0] { 1 } else { height });
        footer.root.set_size_request(-1, FOOTER_HEIGHT);
        frame.append(&footer.root);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&frame));
        let actions = Actions::new(FOOTER_HEIGHT);
        overlay.add_overlay(&actions.root);
        window.set_child(Some(&overlay));

        let (files, found) = FileSearch::new(rn::index::path());
        let (items, items_found) = ItemSearch::new();
        let (apps, app_dirs) = apps::scan();
        let launcher = Rc::new_cyclic(|me: &std::rc::Weak<Self>| Self {
            window,
            hidden_since: Cell::new(prefault::since_boot()),
            hide_on_escape_release: Cell::new(false),
            cancel_held: Cell::new(false),
            css,
            clipboard_match: Cell::new(clipboard_match),
            text_scale: Cell::new(text_scale),
            entry,
            suggestion,
            chip,
            bar,
            ask,
            search,
            chat,
            chat_loader,
            ai_config: RefCell::new(config.ai),
            terminal: RefCell::new(config.files.terminal),
            backends: RefCell::default(),
            active: Cell::new(0),
            history: RefCell::default(),
            replying: Cell::new(false),
            chat_generation: Cell::new(0),
            models: RefCell::default(),
            models_loading: Cell::new(false),
            models_generation: Cell::new(0),
            filling_picks: Cell::new(false),
            effort_picked: RefCell::default(),
            fields: RefCell::default(),
            folder_scope: RefCell::default(),
            folder_pill,
            search_pill,
            directory_picker: RefCell::default(),
            arg_memory: RefCell::new(ArgMemory::load(ArgMemory::path())),
            body,
            rows,
            counted: Cell::new(false),
            unlisted: Cell::new(0),
            files_total: Cell::new(None),
            files_counted: Cell::new(0),
            actions,
            preview,
            calendar: OnceCell::new(),
            calendar_day: Cell::new(calendar::today()),
            day_items: Cell::new(0),
            in_day: Cell::new(false),
            searching: Cell::new(false),
            asked_item: Cell::new(None),
            item_changed: Cell::new(false),
            details: OnceCell::new(),
            output,
            footer,
            dialog: {
                let me = me.clone();
                Dialog::new(move |run| {
                    if let Some(this) = me.upgrade() {
                        this.answer_warning(run);
                    }
                })
            },
            loader,
            view: Cell::new(0),
            compact: Cell::new(compact),
            window_size: Cell::new(view_sizes[0]),
            view_sizes: Cell::new(view_sizes),
            general_size: Cell::new((config.window.width, config.window.height)),
            call_size: Cell::new(None),
            next_size: Cell::new(None),
            quiet: Cell::new(false),
            generation: Cell::new(0),
            calculating: Cell::new(false),
            calc_running: Cell::new(false),
            calc_pending: RefCell::default(),
            apps: RefCell::new(apps),
            app_watch: Default::default(),
            ranker,
            frecency: RefCell::new(Frecency::open(&rn::dirs::data())),
            files,
            items,
            scripts: RefCell::default(),
            scripts_stamp: Cell::new(0),
            script: RefCell::default(),
            shell: Cell::new(shell),
            shell_config: RefCell::new(config.shell),
            commands: RefCell::default(),
            commands_loading: Cell::new(false),
            commands_forgotten: Cell::new(0),
            recalling: Cell::new(false),
            prefixes: RefCell::new(prefixes),
            engines: RefCell::default(),
            engine_prefixes: RefCell::default(),
            engine: Cell::new(None),
            quick_menus: RefCell::default(),
            quick: RefCell::default(),
            forecast: RefCell::new(weather::cached()),
            place_forecasts: RefCell::new(weather::cached_places()),
            weather: RefCell::new(config.weather),
            weather_error: RefCell::default(),
            weather_tried: Cell::new(0),
            places: RefCell::default(),
            languages: RefCell::default(),
            translation: RefCell::default(),
            lookup_generation: Cell::new(0),
            lookup_wait: RefCell::default(),
            running: RefCell::default(),
            run_generation: Cell::new(0),
            output_cut: RefCell::default(),
            refresh_waiting: Cell::new(false),
            script_rows: RefCell::default(),
            rows_fresh: Cell::new(false),
            live_wait: RefCell::default(),
            countdown_tick: RefCell::default(),
            cancelling: RefCell::default(),
            cancelled: RefCell::default(),
            selection_moved: Cell::new(None),
            dmenu: RefCell::default(),
            menu_pending: RefCell::default(),
            menu_running: Cell::new(false),
            menu_searching: Cell::new(false),
            menu_pick_pending: Cell::new(false),
            every_ran: RefCell::default(),
            root_apps: RefCell::default(),
            root_wait: RefCell::default(),
            rows_stale: Cell::new(false),
            first_pick: Cell::new(None),
            root_keep_selection: Cell::new(false),
            files_pending: Cell::new(false),
            files_shown: Cell::new(FILES_LIMIT),
            settled: Cell::new(true),
            listed: Cell::new(Kind::Root),
            me: me.clone(),
            clip: RefCell::new(None),
            clip_writes: RefCell::default(),
            copies: Copies::new(),
            copy_done: RefCell::default(),
            favicons_enabled: config.clipboard.favicons,
            favicons: RefCell::default(),
            favicon_wait: RefCell::default(),
            background: RefCell::default(),
            reminders: OnceCell::new(),
        });
        overlay.add_overlay(&launcher.dialog.root);
        launcher.connect();
        launcher.app_watch.update(app_dirs, &launcher.me);
        launcher.set_languages(&config.translate);
        launcher.set_engines(config.web);
        launcher.set_quick_menus(&config.quick);
        launcher.reload_scripts_if_changed();
        launcher.run_due_scripts();
        launcher.show_home_weather();
        launcher.refresh_weather_if_due();
        let me = launcher.me.clone();
        glib::timeout_add_local(EVERY_TICK, move || match me.upgrade() {
            Some(this) => {
                this.reload_scripts_if_changed();
                this.run_due_scripts();
                this.refresh_weather_if_due();
                if let Some(reminders) = this.reminders.get() {
                    reminders.check();
                }
                glib::ControlFlow::Continue
            }
            None => glib::ControlFlow::Break,
        });
        let this = launcher.clone();
        glib::spawn_future_local(async move {
            while let Ok(found) = found.recv().await {
                this.files_found(found);
            }
        });
        let this = launcher.clone();
        glib::spawn_future_local(async move {
            while let Ok(found) = items_found.recv().await {
                this.items_found(found);
            }
        });
        launcher.refresh();
        launcher
    }

    fn connect(self: &Rc<Self>) {
        if self.favicons_enabled {
            let me = self.me.clone();
            let adjustment = self.rows.scroller.vadjustment();
            adjustment.connect_value_changed(move |_| {
                if let Some(this) = me.upgrade() {
                    this.schedule_favicons();
                }
            });
            let me = self.me.clone();
            adjustment.connect_page_size_notify(move |_| {
                if let Some(this) = me.upgrade() {
                    this.schedule_favicons();
                }
            });
        }
        let this = self.clone();
        self.entry.connect_changed(move |_| this.changed());
        if let Some(text) = self.field_text() {
            let this = Rc::downgrade(self);
            text.connect_scroll_offset_notify(move |_| {
                if let Some(this) = this.upgrade() {
                    this.place_suggestion();
                }
            });
        }
        let this = self.clone();
        self.rows.connect_activate(move |i| {
            if this.actions.is_open() {
                this.leave_actions();
            } else if let Some(Action::Item { id, day, .. }) = this.rows.action(i) {
                this.open_item(i, id, day);
            } else {
                this.activate(i, false);
            }
        });
        let this = self.clone();
        self.rows.connect_tools(move |tool, i| {
            let Some(Action::Item { id, day, .. }) = this.rows.action(i) else {
                return;
            };
            this.close_actions();
            match tool {
                Tool::Edit => this.open_details(id, day),
                // Of a repeat only that day, as the key does.
                Tool::Delete => this.ask_item(id, day, ItemChange::Skip),
            }
        });
        let this = self.clone();
        self.rows.connect_right_click(move |i| {
            if !this.actions.is_open()
                && let Some(Action::Item { id, day, .. }) = this.rows.action(i)
            {
                this.item_menu(i, id, day);
            }
        });
        let this = self.clone();
        self.actions
            .rows
            .connect_activate(move |i| this.pick_action(i));
        let this = self.clone();
        self.chat.back.connect_clicked(move |_| this.leave_chat());
        let this = self.clone();
        self.chat.input.connect_changed(move |_| this.show_hints());
        let this = Rc::downgrade(self);
        self.chat.model_pick.connect_selected_notify(move |_| {
            if let Some(this) = this.upgrade()
                && !this.filling_picks.get()
            {
                this.fill_efforts();
            }
        });
        let this = Rc::downgrade(self);
        self.chat.effort_pick.connect_selected_notify(move |_| {
            if let Some(this) = this.upgrade()
                && !this.filling_picks.get()
            {
                *this.effort_picked.borrow_mut() = this.picked().1.effort;
            }
        });
        let this = Rc::downgrade(self);
        self.rows.connect_selected(move |_| {
            if let Some(this) = this.upgrade() {
                this.update_preview();
                this.show_hints();
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let this = self.clone();
        keys.connect_key_pressed(move |_, key, _, state| this.key(key, state));
        let this = self.clone();
        keys.connect_key_released(move |_, key, _, _| this.key_released(key));
        self.window.add_controller(keys);
        // Centres the full window on the output the surface lands on, from
        // the top edge, so the list grows down from a field that stays put.
        WidgetExt::realize(&self.window);
        if let Some(surface) = self.window.surface() {
            let this = Rc::downgrade(self);
            surface.connect_enter_monitor(move |_, monitor| {
                if let Some(this) = this.upgrade() {
                    this.center_on(monitor);
                }
            });
        }
    }

    fn center_on(&self, monitor: &gdk::Monitor) {
        let (_, height) = self.window_size.get();
        let top = (monitor.geometry().height() - height).max(0) / 2;
        self.window.set_margin(Edge::Top, top);
    }

    /// Centres the window where it shows; a hidden one is centred once shown.
    fn recenter(&self) {
        if let Some(surface) = self.window.surface()
            && let Some(monitor) =
                gdk::prelude::SurfaceExt::display(&surface).monitor_at_surface(&surface)
        {
            self.center_on(&monitor);
        }
    }

    /// The width and full height for what is shown: as it was called with,
    /// else the view's own, or the general one for what is not in `VIEWS`.
    fn wanted_size(&self) -> (i32, i32) {
        if let Some(size) = self.call_size.get() {
            return size;
        }
        match self.kind() {
            Kind::Script | Kind::Web | Kind::Quick => self.general_size.get(),
            _ => self.view_sizes.get()[self.view.get()],
        }
    }

    /// Takes the size wanted now, for the caller to apply with
    /// `apply_window_size`. True when it is another one.
    fn take_wanted_size(&self) -> bool {
        let size = self.wanted_size();
        let resized = self.window_size.replace(size) != size;
        if resized {
            self.recenter();
            self.apply_list_width(self.previewed());
        }
        resized
    }

    /// Gives what is shown the size wanted now, its rows staying.
    fn resize_shown(&self) {
        if self.take_wanted_size() {
            self.apply_window_size();
            // The planner's rows are laid out for the width.
            self.planner_changed();
        }
    }

    fn apply_window_size(&self) {
        let (width, height) = self.window_size.get();
        if let Some(calendar) = self.calendar.get() {
            self.fit_calendar(calendar);
        }
        let height = if self.body.get_visible() { height } else { 1 };
        self.window.set_default_size(width, height);
        if let Some(surface) = self.window.surface() {
            surface.request_layout();
        }
    }

    /// Whether what is selected shows beside the list.
    fn previewed(&self) -> bool {
        let menu = self.dmenu.borrow();
        has_preview(self.kind()) || menu.as_ref().is_some_and(|menu| menu.preview.is_some())
    }

    fn show_preview_pane(&self, shown: bool) {
        self.preview.root.set_visible(shown);
        self.rows.scroller.set_hexpand(!shown);
        self.apply_list_width(shown);
    }

    fn apply_list_width(&self, previewed: bool) {
        let (width, _) = self.window_size.get();
        let beside = (width.saturating_mul(2) / 5).clamp(1, PREVIEWED_LIST_WIDTH);
        self.rows
            .scroller
            .set_size_request(if previewed { beside } else { -1 }, -1);
    }

    /// A copy was recorded: a shown history lists it, and one left for
    /// another view is read again on the way back.
    pub fn clip_changed(&self) {
        self.clip.borrow_mut().take();
        if self.window.is_visible() && self.kind() == Kind::Clipboard && self.body.get_visible() {
            self.set_clip_rows(&self.entry.text());
            self.show_clip_status();
        }
    }

    pub fn set_background(&self, background: Rc<Background>) {
        *self.background.borrow_mut() = Some(background);
    }

    pub fn set_reminders(&self, reminders: Rc<Reminders>) {
        let _ = self.reminders.set(reminders);
    }

    /// Shows the calendar on `day`, and there item `id` or the first.
    pub fn open_day(self: &Rc<Self>, day: chrono::NaiveDate, id: Option<i64>) {
        let view = views::index("calendar").expect("a calendar view");
        self.open(view, "", None);
        self.enter_day(day, id);
    }

    fn clip_state(&self) -> ClipState {
        self.background
            .borrow()
            .as_ref()
            .map_or(ClipState::Off, |b| b.clip_state())
    }

    /// `rn clip …` and Ctrl+Shift+P: the reply is the state after, or an
    /// error; a shown clipboard view's footer follows.
    pub fn clip(&self, op: ClipOp) -> String {
        let Some(background) = self.background.borrow().clone() else {
            return "error: the daemon is starting".into();
        };
        let reply = match background.clip(op) {
            Ok(state) => state.as_str().to_string(),
            Err(error) => format!("error: {error}"),
        };
        if self.kind() == Kind::Clipboard {
            self.show_clip_status();
            self.show_hints();
        }
        reply
    }

    pub(super) fn rescan_apps(&self) {
        if !self.app_watch.begin() {
            return;
        }
        self.in_background(apps::scan, |this, (apps, dirs)| {
            this.app_watch.update(dirs, &this.me);
            if this.app_watch.finish() {
                this.rescan_apps();
                return;
            }
            if *this.apps.borrow() == apps {
                return;
            }
            this.apps.replace(apps);
            this.update_menu_summaries();
            if matches!(
                this.kind(),
                Kind::Root | Kind::Apps | Kind::Quick | Kind::Files
            ) {
                if !this.window.is_visible() {
                    this.settled.set(false);
                } else if this.actions.is_open() {
                    // Not closed under the user: listed again when it is.
                    this.refresh_waiting.set(true);
                    this.settled.set(false);
                } else {
                    this.refresh_inner(true);
                }
            }
        });
    }

    /// Reads the theme and config again: `rn reload`.
    pub fn reload(&self) {
        self.rescan_apps();
        let (color, scale) = apply_theme(&self.css);
        self.text_scale.set(scale);
        if let Some(calendar) = self.calendar.get() {
            self.fit_calendar(calendar);
        }
        self.rows.reload_icons();
        if self.clipboard_match.replace(color) != color {
            self.preview.set_match_color(color);
            if self.kind() == Kind::Clipboard {
                self.highlight_clipboard(&self.entry.text());
            }
        }
        let config = apply_config(&self.footer, &[&self.loader, &self.chat_loader]);
        let (compact, sizes) = (config.compact(), config.sizes());
        if self.kind() == Kind::Calendar {
            self.update_calendar_placeholder();
            self.update_calendar();
        }
        let prefixes = view_prefixes(&config);
        if self.prefixes.replace(prefixes.clone()) != prefixes {
            // Read again below: a script may now have the prefix a view had.
            self.scripts_stamp.set(0);
        }
        self.shell.set(configured_shell(&config.shell));
        if self.shell_config.replace(config.shell.clone()) != config.shell {
            self.forget_commands();
            if !config.shell.history {
                self.recalling.set(false);
            }
            // Hidden, it is read once shown: it may change until then.
            if self.window.is_visible() {
                self.show_suggestion();
            }
        }
        self.set_engines(config.web);
        self.set_quick_menus(&config.quick);
        *self.terminal.borrow_mut() = config.files.terminal;
        let ai = format!("{:?}", config.ai);
        if format!("{:?}", self.ai_config.borrow()) != ai {
            self.release_chat();
            *self.ai_config.borrow_mut() = config.ai;
            self.backends.borrow_mut().clear();
            self.active.set(0);
            self.models.borrow_mut().clear();
            self.fill_picks();
            if self.window.is_visible() && self.kind() == Kind::Ai {
                self.load_models();
            }
        }
        let (old, new) = (
            format!("{:?}", self.weather.borrow()),
            format!("{:?}", config.weather),
        );
        if old != new {
            *self.weather.borrow_mut() = config.weather;
            self.weather_tried.set(0);
            self.show_home_weather();
            self.refresh_weather_if_due();
        }
        let translated = self.set_languages(&config.translate) && self.kind() == Kind::Translate;
        self.reload_scripts_if_changed();
        self.general_size
            .set((config.window.width, config.window.height));
        self.view_sizes.set(sizes);
        self.resize_shown();
        // Root may list a menu, a script, an engine or the weather as it was.
        let view = self.view.get();
        let changed = self.compact.replace(compact)[view] != compact[view];
        if changed || translated || self.kind() == Kind::Root {
            if self.window.is_visible() {
                self.refresh_inner(true);
            } else {
                // Listed again when shown: a file search now would keep the
                // index mapped until the next hide.
                self.settled.set(false);
            }
        }
    }

    /// What opens the view `name` when typed in root; empty without a prefix.
    fn typed_prefix(&self, name: &str) -> String {
        let view = views::index(name);
        view.and_then(|i| self.prefixes.borrow().typed(i))
            .unwrap_or_default()
    }

    /// Takes `[web]`'s engines; a view showing one goes back to root.
    fn set_engines(&self, web: rn::config::Web) {
        let (prefixes, warnings) = rn::web::prefixes(&web, &self.prefixes.borrow());
        for warning in &warnings {
            eprintln!("rn: {warning}");
        }
        if self.engine.get().is_some() {
            self.set_view(0);
        }
        *self.engine_prefixes.borrow_mut() = prefixes;
        *self.engines.borrow_mut() = web.engines;
    }

    /// Takes `[quick]`'s menus; one already shown stays as it is.
    fn set_quick_menus(&self, table: &toml::Table) {
        let (menus, warnings) = quick::menus(table);
        for warning in &warnings {
            eprintln!("rn: {warning}");
        }
        *self.quick_menus.borrow_mut() = menus;
        self.update_menu_summaries();
    }

    fn update_menu_summaries(&self) {
        let apps = self.apps.borrow();
        let scripts = self.scripts.borrow();
        for menu in self.quick_menus.borrow_mut().iter_mut() {
            menu.summary = menu
                .actions
                .iter()
                .map(|action| self.quick_details(action, &scripts, &apps).title)
                .collect::<Vec<_>>()
                .join(", ");
        }
    }

    /// `rn quick <menu>`: shows the menu, or hides the window when it shows
    /// that menu already.
    pub fn toggle_quick(self: &Rc<Self>, name: &str) -> String {
        let shown = self.quick.borrow().as_ref().map(|q| q.menu.name == name);
        if self.window.is_visible() && shown == Some(true) {
            self.hide();
            return String::new();
        }
        self.reload_scripts_if_changed();
        let menus = self.quick_menus.borrow();
        let Some(menu) = menus.iter().find(|m| m.name == name).cloned() else {
            let names: Vec<&str> = menus.iter().map(|m| m.name.as_str()).collect();
            return format!(
                "error: no menu {name} in [quick] of the config; the menus are {}",
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            );
        };
        drop(menus);
        self.show_quick(menu);
        String::new()
    }

    fn show_quick(&self, menu: quick::Menu) {
        self.set_view(0);
        self.ask.set_visible(false);
        self.chip.set_text(&menu.title);
        self.chip.set_visible(true);
        let list = menu.list.as_ref().and_then(|name| {
            self.scripts
                .borrow()
                .get(name)
                .filter(|s| s.mode == Mode::List && s.args.is_empty())
                .cloned()
        });
        let missing = menu.list.is_some() && list.is_none();
        *self.quick.borrow_mut() = Some(QuickView {
            menu,
            list: list.clone(),
            asked: None,
        });
        self.set_query("");
        self.refresh();
        self.show_hints();
        self.present();
        if let Some(script) = list {
            self.rows_fresh.set(false);
            let input = self.input(&script, Vec::new(), "");
            self.stream_script(script, Phase::Run, input, None, false, Self::row_events);
        } else if missing {
            self.footer
                .set_status("Menu needs a list script without arguments");
        }
    }

    /// The menu's actions `query` finds.
    fn quick_rows(&self, query: &str) -> Vec<Row> {
        let quick = self.quick.borrow();
        let Some(QuickView { menu, list, .. }) = quick.as_ref() else {
            return Vec::new();
        };
        let rows = menu.actions.iter().enumerate();
        let mut rows: Vec<Row> = rows.map(|(i, a)| self.quick_row(a, i)).collect();
        if let Some(script) = list {
            rows.extend(
                self.script_rows
                    .borrow()
                    .iter()
                    .map(|row| list_row(script, row)),
            );
        }
        let found = self.ranker.borrow_mut().rank(&rows, query, usize::MAX);
        found.into_iter().map(|i| rows[i].clone()).collect()
    }

    /// Resolve the same title and availability for root, the menu and shortcuts.
    fn quick_details<'a>(
        &'a self,
        action: &'a quick::Action,
        scripts: &'a Scripts,
        apps: &'a [App],
    ) -> QuickDetails<'a> {
        let (name, subtitle, icon, available): (&str, &str, Option<&str>, bool) =
            match &action.target {
                quick::Target::App(id) => match apps.iter().find(|a| a.id() == id) {
                    Some(app) => (&app.name, &app.subtitle, Some(&app.icon), true),
                    None => (id, "This application is not installed", None, false),
                },
                quick::Target::Script(name) => match scripts.get(name) {
                    Some(s) => (&s.title, &s.subtitle, Some(&s.icon), true),
                    None => (name, "There is no such script", None, false),
                },
                quick::Target::Command(line) => (line, line, None, true),
            };
        QuickDetails {
            title: action.title.as_deref().unwrap_or(name),
            subtitle,
            icon: action.icon(icon),
            available,
        }
    }

    fn quick_row(&self, action: &quick::Action, i: usize) -> Row {
        let scripts = self.scripts.borrow();
        let apps = self.apps.borrow();
        let QuickDetails {
            title,
            subtitle,
            icon,
            available,
        } = self.quick_details(action, &scripts, &apps);
        Row {
            title: title.into(),
            subtitle: subtitle.into(),
            icon: named_icon(icon),
            accessory: action
                .key
                .filter(|_| available)
                .map(|k| k.to_string())
                .unwrap_or_default(),
            action: if available {
                Action::Quick(i)
            } else {
                Action::Unavailable
            },
            card: None,
        }
    }

    /// A key typed in a quick action menu: an action's own key runs it, one
    /// that is text only with the field empty. False leaves the key to the
    /// field.
    fn quick_key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> bool {
        let held = |modifier| state.contains(modifier);
        let code = match key.to_unicode().filter(|c| !c.is_control()) {
            Some(char) => Some(quick::Code::Char(char)),
            None => key.name().and_then(|name| quick::Code::function(&name)),
        };
        let Some(code) = code.filter(|_| !held(gdk::ModifierType::SUPER_MASK)) else {
            return false;
        };
        let key = quick::Key::pressed(
            code,
            held(gdk::ModifierType::CONTROL_MASK),
            held(gdk::ModifierType::ALT_MASK),
            held(gdk::ModifierType::SHIFT_MASK),
        );
        let found = match self.quick.borrow().as_ref() {
            Some(quick) if !key.types() || self.entry.text().is_empty() => {
                quick.menu.find(key).filter(|&i| {
                    self.quick_details(
                        &quick.menu.actions[i],
                        &self.scripts.borrow(),
                        &self.apps.borrow(),
                    )
                    .available
                })
            }
            _ => None,
        };
        if let Some(i) = found {
            self.pick_quick(i);
        }
        found.is_some()
    }

    /// The keys of an open warning; every other is swallowed, so that a key
    /// held too long, or typed on, cannot answer it.
    fn dialog_key(self: &Rc<Self>, key: gdk::Key) {
        use gdk::Key;
        match key {
            Key::Escape => self.answer_warning(false),
            Key::Return | Key::KP_Enter => self.answer_warning(self.dialog.on_run()),
            Key::Left => self.dialog.select(false),
            Key::Right => self.dialog.select(true),
            Key::Tab | Key::ISO_Left_Tab => self.dialog.select(!self.dialog.on_run()),
            _ => {}
        }
    }

    /// Closes the warning: its action runs, or the menu is back.
    fn answer_warning(self: &Rc<Self>, run: bool) {
        self.dialog.close();
        if let Some((id, day, change)) = self.asked_item.take() {
            if run {
                self.change_item(id, day, change);
            } else {
                self.planner_changed();
            }
            return;
        }
        let asked = self
            .quick
            .borrow_mut()
            .as_mut()
            .and_then(|q| q.asked.take());
        if let Some(i) = asked.filter(|_| run) {
            self.run_quick(i);
        }
    }

    /// Runs the `i`th action of the menu shown, or warns about it first.
    fn pick_quick(self: &Rc<Self>, i: usize) {
        let mut quick = self.quick.borrow_mut();
        let Some(shown) = quick.as_mut().filter(|q| q.menu.actions[i].warning) else {
            drop(quick);
            return self.run_quick(i);
        };
        shown.asked = Some(i);
        let row = self.quick_row(&shown.menu.actions[i], i);
        self.dialog.ask(&row.title, &row.subtitle, &row.icon);
    }

    fn run_quick(self: &Rc<Self>, i: usize) {
        let quick = self.quick.borrow();
        let Some(action) = quick.as_ref().map(|q| q.menu.actions[i].clone()) else {
            return;
        };
        drop(quick);
        match action.target {
            quick::Target::App(id) => self.launch_app(&id),
            quick::Target::Script(name) => self.run_script_row(&name),
            quick::Target::Command(line) => {
                let title = action.title.unwrap_or_default();
                process::run_command(title, line, unset_for_children().to_vec());
                self.hide();
            }
        }
    }

    /// Shows web search engine `i`'s view with `query` typed.
    fn open_engine_view(&self, i: usize, query: &str) {
        self.set_view(0);
        self.set_query(query);
        self.chip
            .set_text(self.engines.borrow().get(i).map_or("", |e| e.name.as_str()));
        self.chip.set_visible(true);
        self.engine.set(Some(i));
        self.entry.set_position(-1);
        self.refresh();
        self.show_hints();
    }

    /// The one row of an engine's view: open its search page for `query`.
    fn engine_rows(&self, i: usize, query: &str) -> Vec<Row> {
        let engines = self.engines.borrow();
        let Some(engine) = engines.get(i) else {
            return Vec::new();
        };
        let query = query.trim();
        let url = rn::web::url(engine, query);
        vec![Row {
            title: if query.is_empty() {
                format!("Search {}", engine.name)
            } else {
                format!("Search {} for “{query}”", engine.name)
            },
            subtitle: if query.is_empty() {
                "Type what to search for".into()
            } else {
                url.clone()
            },
            icon: Icon::Name("web-browser".into()),
            accessory: String::new(),
            action: if query.is_empty() {
                Action::Nothing
            } else {
                Action::OpenUrl(url)
            },
            card: None,
        }]
    }

    /// Runs `work` on a thread of its own, then `done` with its result here.
    fn in_background<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&Self, T) + 'static,
    ) {
        let (send, receive) = async_channel::bounded(1);
        std::thread::spawn(move || {
            let _ = send.send_blocking(work());
        });
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            if let (Ok(value), Some(this)) = (receive.recv().await, me.upgrade()) {
                done(&this, value);
            }
        });
    }

    /// Fetches the home forecast when it is older than `weather::REFRESH`
    /// and no fetch started within it; a failure is retried after it.
    fn refresh_weather_if_due(&self) {
        let config = self.weather.borrow().clone();
        let now = clipboard::now();
        let age = |t: i64| now - t >= weather::REFRESH.as_secs() as i64;
        let home_fresh = !self.weather_home_set()
            || self
                .forecast
                .borrow()
                .as_ref()
                .is_some_and(|f| !age(f.fetched));
        let places = self.place_forecasts.borrow();
        let places_fresh = places.len() == config.places.len().saturating_sub(1)
            && places.iter().all(|f| !age(f.fetched));
        drop(places);
        if !config.enabled || home_fresh && places_fresh || !age(self.weather_tried.get()) {
            return;
        }
        self.weather_tried.set(now);
        self.in_background(
            move || {
                let places =
                    (config.places.len() > 1).then(|| weather::refresh_places(&config, now));
                (weather::refresh_home(&config, now), places)
            },
            |this, (result, places)| {
                if let Some((places, failed)) = places {
                    for error in failed {
                        eprintln!("rn: weather: {error}");
                    }
                    this.place_forecasts.replace(places);
                }
                match result {
                    Some(Ok(forecast)) => {
                        this.forecast.replace(Some(forecast));
                        this.weather_error.replace(None);
                        this.show_home_weather();
                    }
                    Some(Err(error)) => {
                        eprintln!("rn: weather: {error}");
                        this.weather_error.replace(Some(error));
                    }
                    None => {}
                }
                // Not `refresh`, which would look up a place typed in w: again.
                match this.kind() {
                    _ if !this.window.is_visible() => {}
                    Kind::Root => this.refresh(),
                    Kind::Weather
                        if this.entry.text().trim().is_empty() && this.body.get_visible() =>
                    {
                        this.rows.set(this.weather_rows(""), false);
                    }
                    _ => {}
                }
            },
        );
    }

    /// Home's current reading in the footer, by the clock.
    fn show_home_weather(&self) {
        let forecast = self.forecast.borrow();
        let reading = forecast
            .as_ref()
            .filter(|_| self.weather.borrow().enabled && self.weather_home_set())
            .map(|f| {
                let icon = weather::icon(f.now.code, f.now.day);
                (
                    icon,
                    format!("{} {}", weather::round(f.now.temp), f.temp_unit()),
                )
            });
        self.footer
            .set_weather(reading.as_ref().map(|(i, t)| (i.as_str(), t.as_str())));
    }

    /// Whether the config names a place for the forecast.
    fn weather_home_set(&self) -> bool {
        !self.weather.borrow().places.is_empty()
    }

    /// Root's Weather row: the home reading, or what keeps it from showing.
    fn weather_row(&self) -> Option<Row> {
        if !self.weather.borrow().enabled {
            return None;
        }
        let forecast = self.forecast.borrow();
        let forecast = forecast.as_ref().filter(|_| self.weather_home_set());
        let subtitle = match (forecast, self.weather_error.borrow().as_ref()) {
            _ if !self.weather_home_set() => {
                "Set your place: [weather] places in ~/.config/rn/config.toml".into()
            }
            (Some(f), _) => f.summary(clipboard::now()),
            (None, Some(error)) => format!("Could not fetch the weather: {error}"),
            (None, None) => "Fetching…".into(),
        };
        Some(Row {
            title: "Weather".into(),
            subtitle,
            icon: Icon::Name(forecast.map_or("weather-few-clouds".into(), |f| {
                weather::icon(f.now.code, f.now.day)
            })),
            accessory: forecast.map(|f| f.place.name.clone()).unwrap_or_default(),
            action: Action::OpenView(views::index("weather").unwrap_or_default()),
            card: None,
        })
    }

    /// The `w:` view: the home forecast, or the one for the place typed.
    fn weather_rows(&self, query: &str) -> Vec<Row> {
        let note = |title: &str, subtitle: String| {
            vec![Row {
                title: title.into(),
                subtitle,
                icon: Icon::Name("weather-severe-alert".into()),
                accessory: String::new(),
                action: Action::Nothing,
                card: None,
            }]
        };
        if !query.trim().is_empty() {
            return match self.places.borrow().as_ref() {
                None => Vec::new(),
                Some(Err(error)) => note("Could not fetch the weather", error.clone()),
                Some(Ok((forecast, places))) => {
                    let mut rows = forecast_rows(forecast);
                    let others = places.iter().enumerate();
                    let others = others.filter(|(_, p)| **p != forecast.place);
                    rows.extend(others.map(|(i, place)| Row {
                        title: place.name.clone(),
                        subtitle: format!("{:.2}, {:.2}", place.lat, place.lon),
                        icon: Icon::Name("mark-location".into()),
                        accessory: "Another place".into(),
                        action: Action::WeatherPlace(i),
                        card: None,
                    }));
                    rows
                }
            };
        }
        let places = self.place_forecasts.borrow();
        if self.weather.borrow().enabled && !places.is_empty() {
            // An overview: each place's reading, home first.
            let home = self
                .forecast
                .borrow()
                .clone()
                .filter(|_| self.weather_home_set());
            let now = clipboard::now();
            return home
                .iter()
                .chain(places.iter())
                .enumerate()
                .map(|(i, f)| Row {
                    title: f.place.name.clone(),
                    subtitle: f.summary(now),
                    icon: Icon::Name(weather::icon(f.now.code, f.now.day)),
                    accessory: if i == 0 && home.is_some() {
                        "Home".into()
                    } else {
                        String::new()
                    },
                    action: Action::ShowPlace(f.place.name.clone()),
                    card: None,
                })
                .collect();
        }
        drop(places);
        match self.weather_row() {
            None => note("Weather is off", "[weather] enabled = false".into()),
            Some(_) if self.forecast.borrow().is_some() && self.weather_home_set() => {
                forecast_rows(self.forecast.borrow().as_ref().expect("checked"))
            }
            Some(row) => vec![row],
        }
    }

    /// The forecast fetched in the background for the place named `query`:
    /// home's or one of `[weather] places`.
    fn known_forecast(&self, query: &str) -> Option<Forecast> {
        let query = query.trim();
        let matches = |f: &&Forecast| {
            f.place.name.eq_ignore_ascii_case(query) || f.place.query.eq_ignore_ascii_case(query)
        };
        let home = self.forecast.borrow();
        let places = self.place_forecasts.borrow();
        home.iter().chain(places.iter()).find(matches).cloned()
    }

    /// Looks up the place typed in `w:` once typing pauses, and fetches the
    /// forecast for it, or for its `pick`th match; a place fetched in the
    /// background shows at once. Whether a lookup started.
    fn schedule_place(&self, query: String, pick: usize) -> bool {
        self.cancel_lookup();
        if query.trim().is_empty() {
            self.places.replace(None);
            return false;
        }
        if let Some(forecast) = self.known_forecast(&query).filter(|_| pick == 0) {
            let place = forecast.place.clone();
            self.places.replace(Some(Ok((forecast, vec![place]))));
            return false;
        }
        let imperial = self.weather.borrow().units == "imperial";
        let delay = if pick == 0 {
            LOOKUP_DEBOUNCE
        } else {
            Duration::ZERO
        };
        self.look_up(
            delay,
            move || {
                let places = weather::geocode(&query, 5)?;
                let place = places
                    .get(pick)
                    .ok_or_else(|| format!("no place named {}", query.trim()))?;
                let forecast = weather::fetch(place, imperial, clipboard::now())?;
                Ok((forecast, places))
            },
            |this, result| {
                this.places.replace(Some(result));
                if this.kind() == Kind::Weather {
                    this.rows.set(this.weather_rows(&this.entry.text()), false);
                }
            },
        );
        true
    }

    /// Drops the lookup waiting or running.
    fn cancel_lookup(&self) {
        self.lookup_generation.set(self.lookup_generation.get() + 1);
        if let Some(source) = self.lookup_wait.borrow_mut().take() {
            source.remove();
        }
    }

    /// Runs `work` in the background after `delay`, then `done`, unless
    /// another lookup was started or this one cancelled by then.
    fn look_up<T: Send + 'static>(
        &self,
        delay: Duration,
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(&Self, T) + 'static,
    ) {
        self.cancel_lookup();
        // Hiding drops it: shown again, the query is looked up again.
        self.settled.set(false);
        let generation = self.lookup_generation.get();
        let me = self.me.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(this) = me.upgrade() else { return };
            this.lookup_wait.borrow_mut().take();
            this.loader.set_loading(true);
            this.in_background(work, move |this, result| {
                if this.lookup_generation.get() == generation {
                    this.loader.set_loading(false);
                    done(this, result);
                }
            });
        });
        *self.lookup_wait.borrow_mut() = Some(source);
    }

    /// Translates the text typed in `l:` once typing pauses, unless it was
    /// the last one translated. Whether a lookup started; Return waits for
    /// it (`menu_pick_pending`), as the rows shown are of an earlier text.
    fn schedule_translation(&self, query: &str) -> bool {
        self.cancel_lookup();
        let request = translate::request(query, &self.languages.borrow());
        if request.text.is_empty() || request.to.is_empty() {
            self.translation.replace(None);
            return false;
        }
        if let Some((last, Ok(_))) = self.translation.borrow().as_ref()
            && *last == request
        {
            return false;
        }
        let asked = request.clone();
        self.look_up(
            LOOKUP_DEBOUNCE,
            move || translate::translate(&asked),
            move |this, result| {
                this.translation.replace(Some((request, result)));
                if this.kind() != Kind::Translate {
                    return;
                }
                this.menu_searching.set(false);
                this.rows
                    .set(this.translation_rows(&this.entry.text()), true);
                if this.menu_pick_pending.replace(false)
                    && this.window.is_visible()
                    && let (Some(this), Some(i)) = (this.me.upgrade(), this.rows.selected())
                {
                    this.activate(i, false);
                }
            },
        );
        true
    }

    /// The `l:` view: a row for each language, or why there is none.
    fn translation_rows(&self, query: &str) -> Vec<Row> {
        let row = |title: &str, subtitle: String, accessory: &str, action: Action| Row {
            title: title.into(),
            subtitle,
            icon: Icon::Name(translate::ICON.into()),
            accessory: accessory.into(),
            action,
            card: None,
        };
        let note = |title: &str, subtitle: String| vec![row(title, subtitle, "", Action::Nothing)];
        const ANOTHER: &str =
            "End with “to German”, or set [translate] languages in ~/.config/rn/config.toml";
        let languages = self.languages.borrow();
        let request = translate::request(query, &languages);
        if request.to.is_empty() {
            return note("No language to translate to", ANOTHER.into());
        }
        if request.text.is_empty() {
            let names = translate::names(&languages);
            return note("Type a text to translate", format!("To {names}"));
        }
        match self.translation.borrow().as_ref() {
            None => Vec::new(),
            Some((_, Err(error))) => note("Could not translate", error.clone()),
            Some((_, Ok(found))) if found.texts.is_empty() => {
                note(&format!("Already in {}", found.from), ANOTHER.into())
            }
            Some((_, Ok(found))) => found
                .texts
                .iter()
                .map(|(language, text)| {
                    let languages = format!("{} to {}", found.from, language.name);
                    row(text, languages, "Copy", Action::Translation(text.clone()))
                })
                .collect(),
        }
    }

    /// Takes `[translate] languages`; whether they changed.
    fn set_languages(&self, config: &rn::config::Translate) -> bool {
        let (languages, warnings) = translate::configured(&config.languages);
        for warning in &warnings {
            eprintln!("rn: {warning}");
        }
        self.languages.replace(languages.clone()) != languages
    }

    /// Reads the scripts folder again when anything in it changed.
    fn reload_scripts_if_changed(&self) {
        let dir = rn::scripts::dir();
        let stamp = rn::scripts::stamp(&dir);
        if stamp != self.scripts_stamp.get() {
            self.scripts_stamp.set(stamp);
            let scripts = Scripts::scan(&dir, &self.prefixes.borrow());
            for warning in &scripts.warnings {
                eprintln!("rn: {warning}");
            }
            *self.scripts.borrow_mut() = scripts;
            self.update_menu_summaries();
            // Root may list them as they were.
            self.settled.set(false);
            if self.kind() == Kind::Quick {
                self.refresh();
            }
        }
    }

    /// Starts each `@every` script not run within its interval: all of them
    /// when the daemon starts.
    fn run_due_scripts(&self) {
        let now = Instant::now();
        let scripts = self.scripts.borrow();
        let mut ran = self.every_ran.borrow_mut();
        for script in &scripts.list {
            let Some(every) = script.every else { continue };
            if ran.get(&script.name).is_some_and(|t| now - *t < every) {
                continue;
            }
            ran.insert(script.name.clone(), now);
            drop(process::run_background(
                script.clone(),
                self.input(script, Vec::new(), ""),
            ));
        }
    }

    /// What the window lists now: a script's own view, or `view`'s kind.
    /// Opens the chat with `text` in its input.
    fn open_chat(&self, text: &str) {
        self.set_view(views::index("ai").expect("an ai view"));
        self.set_query(text);
        self.refresh();
        self.present();
    }

    /// Back from the chat to root, as left.
    fn leave_chat(&self) {
        self.set_view(0);
        self.refresh();
        self.present();
    }

    /// Keys in the chat; Escape was handled already. Return is the input's,
    /// so a picker with the focus opens on it.
    fn chat_key(&self, key: gdk::Key, ctrl: bool) -> glib::Propagation {
        let empty = self.chat.input.text().trim().is_empty();
        let input = &self.chat.input;
        let in_input = gtk::prelude::GtkWindowExt::focus(&self.window)
            .is_none_or(|f| &f == input.upcast_ref::<gtk::Widget>() || f.is_ancestor(input));
        if (key == gdk::Key::Return || key == gdk::Key::KP_Enter) && in_input {
            if !empty {
                self.ask();
            } else if self.replying.get() {
                self.stop_reply();
            }
        } else if ctrl && key == gdk::Key::n {
            self.new_chat();
        } else if ctrl && key == gdk::Key::m && self.chat.model_pick.is_visible() {
            self.chat.model_pick.activate();
        } else if key == gdk::Key::BackSpace && empty && self.chat.input.text().is_empty() {
            self.leave_chat();
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    }

    /// Makes the backends `[ai]` lists, when there are none yet.
    fn make_backends(&self) -> Result<(), String> {
        let mut backends = self.backends.borrow_mut();
        if backends.is_empty() {
            *backends = rn::ai::backends(&self.ai_config.borrow())?;
        }
        Ok(())
    }

    /// What `[ai]` says for backend `i`, when nothing is picked.
    fn configured(&self, i: usize) -> rn::ai::Options {
        let name = self.backends.borrow().get(i).map(|b| b.0.clone());
        rn::ai::default_options(&self.ai_config.borrow(), name.as_deref().unwrap_or(""))
    }

    /// Lists every backend's models for the pickers, once.
    fn load_models(&self) {
        if !self.models.borrow().is_empty()
            || self.models_loading.get()
            || self.make_backends().is_err()
        {
            return;
        }
        let jobs: Vec<(usize, rn::ai::ModelsJob)> = (self.backends.borrow().iter())
            .enumerate()
            .map(|(i, (_, backend))| (i, backend.models()))
            .collect();
        self.models_loading.set(true);
        let generation = self.models_generation.get();
        let work = move || {
            jobs.into_iter()
                .map(|(i, job)| (i, job()))
                .collect::<Vec<_>>()
        };
        self.in_background(work, move |this, listed| {
            if this.models_generation.get() != generation {
                return;
            }
            this.models_loading.set(false);
            let mut models = this.models.borrow_mut();
            for (i, found) in listed {
                match found {
                    Ok(found) => models.extend(found.into_iter().map(|m| (i, m))),
                    Err(error) => eprintln!("rn: AI models: {error}"),
                }
            }
            drop(models);
            this.fill_picks();
            this.show_hints();
        });
    }

    /// The model picker, every backend's models: the default backend's
    /// model from `[ai]`, else its own default, shown.
    fn fill_picks(&self) {
        let models = self.models.borrow();
        let wanted = self.configured(0).model;
        let selected = models
            .iter()
            .position(|(b, m)| *b == 0 && wanted.as_ref() == Some(&m.id))
            .or_else(|| models.iter().position(|(b, m)| *b == 0 && m.default))
            .unwrap_or(0);
        let names: Vec<String> = models.iter().map(|(_, m)| m.name.clone()).collect();
        self.filling_picks.set(true);
        Chat::set_picks(&self.chat.model_pick, &names, selected);
        self.filling_picks.set(false);
        drop(models);
        self.fill_efforts();
    }

    /// The effort picker for the model picked, keeping the effort when
    /// the model takes it.
    fn fill_efforts(&self) {
        let models = self.models.borrow();
        let picked = models.get(self.chat.model_pick.selected() as usize);
        let before = (self.effort_picked.borrow().clone())
            .or_else(|| self.configured(picked.map_or(0, |p| p.0)).effort);
        let model = picked.map(|(_, m)| m);
        let efforts = model.map_or(&[][..], |m| &m.efforts[..]);
        let effort = model.and_then(|m| rn::ai::effort_for(m, before.as_deref()));
        let selected = efforts.iter().position(|e| Some(e) == effort.as_ref());
        let names: Vec<String> = efforts.iter().map(|e| rn::ai::effort_name(e)).collect();
        self.filling_picks.set(true);
        Chat::set_picks(&self.chat.effort_pick, &names, selected.unwrap_or(0));
        self.filling_picks.set(false);
    }

    /// The backend, model and effort picked; the default backend with
    /// `[ai]`'s until the models are listed.
    fn picked(&self) -> (usize, rn::ai::Options) {
        let models = self.models.borrow();
        let Some((backend, model)) = models.get(self.chat.model_pick.selected() as usize) else {
            return (0, self.configured(0));
        };
        let effort = model.efforts.get(self.chat.effort_pick.selected() as usize);
        let options = rn::ai::Options {
            model: Some(model.id.clone()),
            effort: effort
                .filter(|_| self.chat.effort_pick.is_visible())
                .cloned(),
        };
        (*backend, options)
    }

    /// Sends what is in the chat's input; the reply streams in below it.
    fn ask(&self) {
        let text = self.chat.input.text().trim().to_string();
        self.chat.input.set_text("");
        if let Err(error) = self.make_backends() {
            self.chat.add(rn::ai::Role::User, &text);
            self.chat.add(rn::ai::Role::Assistant, "");
            self.chat.fail(&error);
            return;
        }
        // Another backend's model: the conversation goes over to it.
        let (picked, options) = self.picked();
        let mut backends = self.backends.borrow_mut();
        if self.active.replace(picked) != picked {
            backends.iter_mut().for_each(|b| b.1.reset());
        }
        let backend = &mut backends[picked].1;
        self.history.borrow_mut().push(rn::ai::Message {
            role: rn::ai::Role::User,
            text: text.clone(),
        });
        self.chat.add(rn::ai::Role::User, &text);
        self.chat.add(rn::ai::Role::Assistant, "");
        let (send, receive) = async_channel::unbounded();
        let sink: rn::ai::Sink = std::sync::Arc::new(move |event| {
            let _ = send.send_blocking(event);
        });
        backend.send(self.history.borrow().clone(), options, sink);
        self.replying.set(true);
        self.chat_loader.set_loading(true);
        self.show_hints();
        let (me, generation) = (self.me.clone(), self.chat_generation.get());
        glib::spawn_future_local(async move {
            let mut reply = String::new();
            while let Ok(event) = receive.recv().await {
                let Some(this) = me.upgrade() else { return };
                if this.chat_generation.get() != generation {
                    return;
                }
                let ended = match event {
                    rn::ai::Event::Delta(delta) => {
                        this.chat.append(&delta);
                        reply.push_str(&delta);
                        // What came meanwhile too, then one drawing.
                        let mut end = None;
                        while let Ok(next) = receive.try_recv() {
                            match next {
                                rn::ai::Event::Delta(delta) => {
                                    this.chat.append(&delta);
                                    reply.push_str(&delta);
                                }
                                other => {
                                    end = Some(other);
                                    break;
                                }
                            }
                        }
                        match end {
                            None => {
                                this.chat.render_last();
                                continue;
                            }
                            Some(rn::ai::Event::Failed(error)) => {
                                this.chat.fail(&error);
                                true
                            }
                            Some(_) => {
                                this.chat.finish();
                                true
                            }
                        }
                    }
                    rn::ai::Event::Done => {
                        this.chat.finish();
                        true
                    }
                    rn::ai::Event::Failed(error) => {
                        this.chat.fail(&error);
                        true
                    }
                };
                if ended {
                    this.finish_reply(reply);
                    return;
                }
            }
        });
    }

    fn finish_reply(&self, text: String) {
        self.history.borrow_mut().push(rn::ai::Message {
            role: rn::ai::Role::Assistant,
            text,
        });
        self.replying.set(false);
        self.chat_loader.set_loading(false);
        self.show_hints();
    }

    pub(super) fn release_chat(&self) {
        self.models_generation.set(self.models_generation.get() + 1);
        self.models_loading.set(false);
        self.chat_generation.set(self.chat_generation.get() + 1);
        self.backends
            .borrow_mut()
            .iter_mut()
            .for_each(|b| b.1.release());
        if self.replying.get() {
            self.chat.finish();
            self.finish_reply(self.chat.last_text());
        }
    }

    fn stop_reply(&self) {
        if let Some(backend) = self.backends.borrow_mut().get_mut(self.active.get()) {
            backend.1.stop();
        }
    }

    /// Forgets the conversation: the greeting again.
    fn new_chat(&self) {
        self.chat_generation.set(self.chat_generation.get() + 1);
        self.backends
            .borrow_mut()
            .iter_mut()
            .for_each(|b| b.1.reset());
        self.history.borrow_mut().clear();
        self.replying.set(false);
        self.chat_loader.set_loading(false);
        self.chat.clear();
        self.show_hints();
    }

    fn kind(&self) -> Kind {
        if self.script.borrow().is_some() {
            Kind::Script
        } else if self.engine.get().is_some() {
            Kind::Web
        } else if self.quick.borrow().is_some() {
            Kind::Quick
        } else {
            VIEWS[self.view.get()].kind
        }
    }

    /// `rn run <script> [args]`: a silent script runs without showing the
    /// window; one with a view shows it, or hides it when shown already.
    pub fn run_script(
        self: &Rc<Self>,
        name: &str,
        args: Vec<String>,
        size: Option<(i32, i32)>,
    ) -> String {
        self.reload_scripts_if_changed();
        let shown = self.script.borrow().as_ref().map(|s| s.name == name);
        if self.window.is_visible() && shown == Some(true) {
            self.hide();
            return String::new();
        }
        let script = self.scripts.borrow().get(name).cloned();
        let Some(script) = script else {
            let scripts = self.scripts.borrow();
            let names: Vec<&str> = scripts.list.iter().map(|s| s.name.as_str()).collect();
            return format!(
                "error: no script {name} in {}; the scripts are {}",
                rn::dirs::tilde(&rn::scripts::dir().to_string_lossy()),
                if names.is_empty() {
                    "none".into()
                } else {
                    names.join(", ")
                }
            );
        };
        self.next_size.set(size);
        self.start_script(&script, args, "");
        // One without a view leaves it.
        self.next_size.set(None);
        String::new()
    }

    /// Starts `script` with `args`, or the defaults of its `@arg` fields
    /// when none are given, and counts the use. `query` is what was typed
    /// in its view, if anything.
    fn start_script(self: &Rc<Self>, script: &Script, args: Vec<String>, query: &str) {
        if !script.file_action && matches!(script.mode, Mode::Silent | Mode::Output) {
            self.record_use(&script.key(), clipboard::now());
        }
        let input = self.input(script, args, query);
        match script.mode {
            Mode::Output => self.show_output(script.clone(), input, false),
            Mode::List | Mode::Live => self.open_script_view(script.clone(), query, None),
            Mode::Silent => {
                drop(process::run_silent(script.clone(), Phase::Run, input));
                if self.window.is_visible() {
                    self.hide();
                }
            }
        }
    }

    /// Shows `script`'s own view with `query` typed: the rows of a list or
    /// live script, or a row to run any other.
    fn open_script_view(
        self: &Rc<Self>,
        script: Script,
        query: &str,
        folder_scope: Option<(usize, String)>,
    ) {
        if matches!(script.mode, Mode::List | Mode::Live) {
            self.frecency
                .borrow_mut()
                .record(&script.key(), clipboard::now());
        }
        self.enter_script_view(&script, query, folder_scope);
        if script.mode == Mode::List {
            let input = self.input(&script, Vec::new(), "");
            self.stream_script(script, Phase::Run, input, None, false, Self::row_events);
        }
        self.refresh();
        self.show_hints();
        self.present();
    }

    /// The window shows `script`'s view, empty, with `query` typed.
    fn enter_script_view(
        &self,
        script: &Script,
        query: &str,
        folder_scope: Option<(usize, String)>,
    ) {
        // Run again from its own view.
        let shown = self.script.borrow().as_ref().map(|s| s.path == script.path);
        if self.window.is_visible() && shown == Some(true) {
            self.next_size.set(self.call_size.get());
        }
        self.set_view(0);
        self.ask.set_visible(false);
        self.set_query(query);
        self.chip.set_text(&script.title);
        self.chip.set_visible(true);
        let placeholder = match script.mode {
            Mode::List | Mode::Live => Some("Search"),
            Mode::Silent | Mode::Output => None,
        };
        self.entry.set_placeholder_text(placeholder);
        *self.script.borrow_mut() = Some(script.clone());
        // Its own stay while it runs again.
        if shown != Some(true) || folder_scope.is_some() {
            self.rows.set(Vec::new(), false);
        }
        if let Some((_, path)) = &folder_scope {
            self.folder_pill.set_text(path);
            self.folder_pill.set_tooltip_text(Some(path));
            self.folder_pill.set_visible(true);
        }
        let fixed_arg = folder_scope.as_ref().map(|(i, _)| *i);
        self.folder_scope.replace(folder_scope);
        self.add_fields(script, fixed_arg);
    }

    /// One field per `@arg` of `script`, after the search field, holding
    /// the value it ran with last.
    fn add_fields(&self, script: &Script, fixed_arg: Option<usize>) {
        let memory = self.arg_memory.borrow();
        let mut fields = self.fields.borrow_mut();
        let search_directory = text_search_directory(script);
        for (i, arg) in script.args.iter().enumerate() {
            if fixed_arg == Some(i) {
                continue;
            }
            let field = gtk::Entry::new();
            field.add_css_class("arg");
            field.set_placeholder_text(Some(&arg.placeholder));
            field.set_text(&memory.value(script, arg));
            field.set_width_chars(if arg.is_directory() { 24 } else { 16 });
            if arg.is_directory() {
                let position = gtk::EntryIconPosition::Secondary;
                let folder = ["folder-open-symbolic"];
                match icons::find(&folder, 16, field.scale_factor()) {
                    Some(icon) => field.set_icon_from_paintable(position, Some(&icon)),
                    None => field.set_icon_from_icon_name(position, Some(folder[0])),
                }
                field.set_icon_activatable(position, true);
                field.set_icon_tooltip_text(position, Some("Select folder (Ctrl+O)"));
                if search_directory == Some(i) {
                    field.set_editable(false);
                    field.set_has_tooltip(true);
                    field.connect_query_tooltip(|field, _, _, _, tooltip| {
                        let path = rn::dirs::expand(&field.text());
                        let path = std::path::absolute(&path).unwrap_or(path);
                        tooltip.set_text(Some(&path.to_string_lossy()));
                        true
                    });
                }
                let me = self.me.clone();
                field.connect_icon_release(move |entry, icon| {
                    if icon == position
                        && let Some(this) = me.upgrade()
                    {
                        this.open_directory_picker(entry);
                    }
                });
            }
            let me = self.me.clone();
            field.connect_changed(move |_| {
                if let Some(this) = me.upgrade() {
                    this.arg_changed();
                }
            });
            self.bar.append(&field);
            fields.push(field);
        }
    }

    fn remove_fields(&self) {
        self.close_directory_picker();
        self.folder_scope.take();
        self.folder_pill.set_visible(false);
        self.folder_pill.set_text("");
        self.folder_pill.set_tooltip_text(None);
        for field in self.fields.borrow_mut().drain(..) {
            self.bar.remove(&field);
        }
    }

    fn open_directory_picker(&self, field: &gtk::Entry) {
        if self.directory_picker.borrow().is_some() {
            return;
        }
        let dialog = gtk::FileDialog::builder().title("Select folder").build();
        let text = field.text();
        let folder = rn::dirs::expand(if text.is_empty() { "~" } else { &text });
        dialog.set_initial_folder(Some(&gio::File::for_path(folder)));

        let cancel = gio::Cancellable::new();
        self.directory_picker.replace(Some(cancel.clone()));
        // A regular chooser cannot receive input over an exclusive layer
        // surface. Give it the foreground until it returns.
        self.window.set_keyboard_mode(KeyboardMode::None);
        self.window.set_layer(Layer::Bottom);
        let (me, field, request) = (self.me.clone(), field.clone(), cancel.clone());
        // The portal can only export xdg-toplevel parents on Wayland.
        dialog.select_folder(None::<&gtk::Window>, Some(&cancel), move |result| {
            let Some(this) = me.upgrade() else { return };
            if this.directory_picker.borrow().as_ref() != Some(&request) {
                return;
            }
            this.directory_picker.take();
            this.restore_launcher_layer();
            if let Ok(folder) = result
                && let Some(path) = folder.path()
                && let Some(path) = path.to_str()
            {
                field.set_text(path);
            }
            field.grab_focus();
            field.set_position(-1);
        });
    }

    fn close_directory_picker(&self) {
        if let Some(cancel) = self.directory_picker.take() {
            cancel.cancel();
            self.restore_launcher_layer();
        }
    }

    fn restore_launcher_layer(&self) {
        self.window.set_layer(Layer::Overlay);
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
    }

    /// A field changed: a list or live script runs again with it.
    fn arg_changed(&self) {
        let Some(script) = self.script.borrow().clone() else {
            return;
        };
        if matches!(script.mode, Mode::List | Mode::Live) {
            self.first_pick.set(None);
            self.schedule_run(script, self.entry.text().into());
            self.await_rows();
        }
    }

    /// What a run of `script` is given. The `@arg` values are its fields'
    /// when its view shows them, which are then remembered; otherwise the
    /// ones it ran with last, or the defaults.
    fn input(&self, script: &Script, args: Vec<String>, query: &str) -> Input {
        let shown = self
            .script
            .borrow()
            .as_ref()
            .is_some_and(|s| s.name == script.name);
        let fields = self.fields.borrow();
        let values: Vec<String> = if shown {
            let mut values: Vec<String> = fields.iter().map(|f| f.text().into()).collect();
            if let Some((i, path)) = self.folder_scope.borrow().as_ref() {
                values.insert(*i, path.clone());
            } else if !values.is_empty() {
                self.arg_memory.borrow_mut().remember(script, &values);
            }
            values
        } else {
            let memory = self.arg_memory.borrow();
            script
                .args
                .iter()
                .map(|a| memory.value(script, a))
                .collect()
        };
        script_input(script, args, &values, query)
    }

    /// Which field has the keys: 0 for the search field, then the `@arg`
    /// fields from 1.
    fn focused_field(&self) -> usize {
        let Some(focus) = gtk::prelude::RootExt::focus(&self.window) else {
            return 0;
        };
        self.fields
            .borrow()
            .iter()
            .position(|f| focus == *f.upcast_ref::<gtk::Widget>() || focus.is_ancestor(f))
            .map_or(0, |i| i + 1)
    }

    /// Whether text is selected in the field with the cursor, whichever it is.
    fn field_has_selection(&self) -> bool {
        gtk::prelude::GtkWindowExt::focus(&self.window)
            .and_then(|f| f.downcast::<gtk::Editable>().ok())
            .is_some_and(|f| f.selection_bounds().is_some())
    }

    /// Tab and Shift+Tab: the next or previous field, round to the search
    /// field.
    fn focus_step(&self, step: isize) {
        let fields = self.fields.borrow();
        let count = fields.len() as isize + 1;
        let next = (self.focused_field() as isize + step).rem_euclid(count) as usize;
        if next == 0 {
            self.entry.grab_focus();
        } else {
            fields[next - 1].grab_focus();
        }
    }

    /// Runs `script` with its stdout going to `on`, in batches, until a
    /// newer run or `stop_run`.
    fn stream_script(
        &self,
        script: Script,
        phase: Phase,
        input: Input,
        timeout: Option<Duration>,
        drain: bool,
        on: fn(&Self, Vec<Event>),
    ) {
        let generation = self.run_generation.get() + 1;
        self.run_generation.set(generation);
        self.cancelled.take();
        let (send, receive) = async_channel::unbounded();
        let limit = Limit {
            lines: SCRIPT_ROWS,
            drain,
        };
        let running = process::stream(script, phase, input, limit, timeout, move |e| {
            let _ = send.send_blocking(e);
        });
        *self.running.borrow_mut() = Some(running);
        self.loader.set_loading(true);
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            while let Ok(event) = receive.recv().await {
                // What came meanwhile goes in at once: one change, not one
                // a line.
                let mut events = vec![event];
                while let Ok(event) = receive.try_recv() {
                    events.push(event);
                }
                let Some(this) = me.upgrade() else { return };
                if this.run_generation.get() != generation {
                    return;
                }
                on(&this, events);
            }
        });
    }

    /// The script whose rows are shown: the view's, or a quick menu's list.
    fn rows_script(&self) -> Option<Script> {
        let script = self.script.borrow().clone();
        script.or_else(|| self.quick.borrow().as_ref()?.list.clone())
    }

    /// Lines of a list or live run, as rows.
    fn row_events(&self, events: Vec<Event>) {
        let countdown = self
            .rows_script()
            .is_some_and(|s| s.countdown && s.mode == Mode::List);
        let mut replaced = false;
        for event in events {
            let fresh = self.rows_fresh.get() && matches!(event, Event::Line(_) | Event::Ended(_));
            if fresh {
                self.rows_fresh.set(false);
                self.script_rows.borrow_mut().clear();
                self.rows_stale.set(false);
                replaced = true;
            }
            match event {
                Event::Line(line) => {
                    let row = if countdown {
                        let Some((end, fields)) = line.split_once('\t') else {
                            continue;
                        };
                        let Ok(end) = end.parse() else { continue };
                        let mut row = ScriptRow::parse(fields);
                        row.deadline = Some(end);
                        row
                    } else {
                        ScriptRow::parse(&line)
                    };
                    self.script_rows.borrow_mut().push(row);
                }
                Event::Cut { .. } => self
                    .footer
                    .set_status(&format!("The first {SCRIPT_ROWS} rows")),
                Event::Ended(outcome) => {
                    self.running.borrow_mut().take();
                    self.loader.set_loading(false);
                    if let Some(status) = failure(outcome) {
                        self.footer.set_status(&status);
                    }
                }
            }
        }
        if countdown {
            self.update_countdowns();
            return;
        }
        if self.quick.borrow().is_some() {
            // Ranked in among the shortcuts, not added below them.
            self.rows
                .set_results(self.quick_rows(&self.entry.text()), true);
            self.show_hints();
            return;
        }
        let mode = self.script.borrow().as_ref().map(|s| s.mode);
        let rows = if mode == Some(Mode::Live) {
            let script = self.script.borrow();
            let script = script.as_ref().expect("a script's view");
            self.script_rows
                .borrow()
                .iter()
                .map(|row| list_row(script, row))
                .collect()
        } else {
            self.list_rows(&self.entry.text())
        };
        self.rows.set(rows, !replaced);
        self.show_hints();
        if replaced {
            self.run_first_pick();
            // Nothing found, so nothing to pick once the script runs again.
            self.first_pick.set(None);
        }
    }

    fn update_countdowns(&self) {
        let now = chrono::Utc::now();
        let cancelled = self.cancelled.borrow();
        self.script_rows.borrow_mut().retain(|row| {
            row.deadline.is_some_and(|end| end > now.timestamp()) && !cancelled.contains(&row.value)
        });
        drop(cancelled);
        let query = self.entry.text();
        let rows = if self.quick.borrow().is_some() {
            self.quick_rows(&query)
        } else {
            self.list_rows(&query)
        };
        if self.rows.set_countdowns(rows) {
            self.selection_moved
                .set(Some((Instant::now(), self.rows.selected())));
        }
        self.show_hints();
        if self.script_rows.borrow().is_empty() || self.countdown_tick.borrow().is_some() {
            return;
        }
        let delay = Duration::from_millis(1001 - u64::from(now.timestamp_subsec_millis()));
        let me = self.me.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            if let Some(this) = me.upgrade() {
                this.countdown_tick.take();
                this.update_countdowns();
            }
        });
        self.countdown_tick.replace(Some(source));
    }

    /// A list script's rows that `query` finds, best first.
    fn list_rows(&self, query: &str) -> Vec<Row> {
        let script = self.script.borrow();
        let Some(script) = script.as_ref() else {
            return Vec::new();
        };
        let menu = self.dmenu.borrow();
        let script_rows = self.script_rows.borrow();
        let rows = menu
            .as_ref()
            .map_or(script_rows.as_slice(), |menu| menu.rows.as_ref());
        if query.trim().is_empty() {
            return rows
                .iter()
                .take(SCRIPT_ROWS)
                .map(|row| list_row(script, row))
                .collect();
        }
        let found = self.ranker.borrow_mut().rank(rows, query, SCRIPT_ROWS);
        found
            .into_iter()
            .take(SCRIPT_ROWS)
            .map(|i| list_row(script, &rows[i]))
            .collect()
    }

    fn search_large_menu(&self, generation: u64, query: &str) -> bool {
        let large = self
            .dmenu
            .borrow()
            .as_ref()
            .is_some_and(|menu| menu.rows.len() > SCRIPT_ROWS);
        if !large || query.trim().is_empty() {
            return false;
        }
        self.menu_searching.set(true);
        self.menu_pending.replace(Some((generation, query.into())));
        self.run_pending_menu_search();
        true
    }

    fn run_pending_menu_search(&self) {
        if self.menu_running.get() {
            return;
        }
        let Some((generation, query)) = self.menu_pending.borrow_mut().take() else {
            return;
        };
        let Some(rows) = self.dmenu.borrow().as_ref().map(|menu| menu.rows.clone()) else {
            return;
        };
        self.menu_running.set(true);
        self.in_background(
            move || {
                let found = Ranker::default().rank(&rows, &query, SCRIPT_ROWS);
                (rows, found)
            },
            move |this, (rows, found)| {
                this.menu_running.set(false);
                if this.generation.get() == generation {
                    this.menu_searching.set(false);
                    this.loader.set_loading(false);
                    this.settled.set(true);
                    if let Some(script) = this.script.borrow().as_ref() {
                        let result = found.into_iter().map(|i| list_row(script, &rows[i]));
                        this.rows.set(result.collect(), false);
                    }
                    if this.menu_pick_pending.replace(false)
                        && let Some(this) = this.me.upgrade()
                    {
                        if let Some(i) = this.rows.selected() {
                            this.activate(i, false);
                        } else {
                            this.hide_with_pick(Some(this.entry.text().into()));
                        }
                    }
                }
                this.run_pending_menu_search();
            },
        );
    }

    /// Runs a live script for `query`, or a list script again, once typing
    /// pauses; a run for an older query stops at once.
    fn schedule_run(&self, script: Script, query: String) {
        self.stop_run();
        // The first run, on an empty field, need not wait.
        let delay = if query.is_empty() && self.script_rows.borrow().is_empty() {
            Duration::ZERO
        } else {
            LIVE_DEBOUNCE
        };
        let me = self.me.clone();
        let source = glib::timeout_add_local_once(delay, move || {
            let Some(this) = me.upgrade() else { return };
            this.live_wait.borrow_mut().take();
            this.rows_fresh.set(true);
            let input = if script.mode == Mode::Live {
                let mut input = this.input(&script, Vec::new(), &query);
                input.args = vec![query];
                input
            } else {
                this.input(&script, Vec::new(), "")
            };
            this.stream_script(script, Phase::Run, input, None, false, Self::row_events);
        });
        *self.live_wait.borrow_mut() = Some(source);
    }

    /// `rn dmenu`: `lines` as a list script's rows, until one is picked or
    /// the menu closes, which `client` is then told. An older menu closes.
    pub fn dmenu(
        self: &Rc<Self>,
        lines: &[String],
        title: &str,
        placeholder: &str,
        preview: Option<PathBuf>,
        client: async_channel::Sender<Option<String>>,
    ) {
        self.reload_scripts_if_changed();
        self.enter_script_view(&Script::dmenu(title), "", None);
        if !placeholder.is_empty() {
            self.entry.set_placeholder_text(Some(placeholder));
        }
        let rows = lines.iter().map(|l| ScriptRow::parse(l)).collect();
        if preview.is_some() {
            self.show_preview_pane(true);
            self.preview.set_empty_text("No preview");
        }
        self.dmenu.replace(Some(Menu {
            client,
            rows,
            preview,
        }));
        self.refresh();
        self.show_hints();
        self.present();
    }

    /// Tells an open `rn dmenu` what was picked, `None` for nothing.
    fn answer_dmenu(&self, picked: Option<String>) -> bool {
        if let Some(menu) = self.dmenu.borrow_mut().take() {
            let _ = menu.client.try_send(picked);
            true
        } else {
            false
        }
    }

    /// Return on a list or live script's row: `script select <value>`; in
    /// a menu, the value goes back to `rn dmenu`.
    fn select(self: &Rc<Self>, value: String, secondary: bool) {
        if self.dmenu.borrow().is_some() {
            self.hide_with_pick(Some(value));
            return;
        }
        if let Some(script) = self.rows_script() {
            let mut input = self.input(&script, Vec::new(), &self.entry.text());
            input.args = vec!["select".into(), value.clone()];
            let phase = Phase::Select {
                secondary,
                terminal: self.terminal.borrow().clone(),
            };
            if script.countdown && script.mode == Mode::List {
                let target = (script.path.clone(), value);
                if self.cancelling.borrow().contains(&target) {
                    return;
                }
                self.cancelling.borrow_mut().push(target.clone());
                self.in_background(
                    move || process::run_silent_sync(script, phase, input),
                    move |this, outcome| {
                        this.cancelling.borrow_mut().retain(|t| *t != target);
                        let (path, value) = target;
                        // The list may have been opened again meanwhile.
                        let shown = this.window.is_visible()
                            && this.rows_script().is_some_and(|s| s.path == path);
                        if shown && outcome == Outcome::Done {
                            this.cancelled.borrow_mut().push(value);
                            this.update_countdowns();
                        }
                    },
                );
                return;
            }
            drop(process::run_silent(script, phase, input));
        }
        self.hide();
    }

    /// The `!` command typed, in root or over the last one's output.
    fn command_line(&self) -> Option<String> {
        let text = self.entry.text();
        match self.kind() {
            Kind::Root => Some(text.strip_prefix('!')?.trim_start().into()),
            _ => self
                .command_output_shown()
                .then(|| text.trim_start().into()),
        }
    }

    /// Drops the shell's history, also one still being read; whether there
    /// was either.
    fn forget_commands(&self) -> bool {
        self.commands_forgotten
            .set(self.commands_forgotten.get() + 1);
        let loading = self.commands_loading.replace(false);
        self.suggestion.set_text("");
        self.suggestion.set_visible(false);
        self.commands.take().is_some() || loading
    }

    /// Reads the shell's history, unless it was since the window was shown.
    fn load_commands(&self) {
        if !self.shell_config.borrow().history {
            return;
        }
        let shell = self.shell.get();
        let forgotten = self.commands_forgotten.get();
        if self.commands.borrow().is_some() || self.commands_loading.replace(true) {
            return;
        }
        self.in_background(
            move || shell.read(),
            move |this, commands| {
                if this.commands_forgotten.get() != forgotten {
                    return;
                }
                this.commands_loading.set(false);
                *this.commands.borrow_mut() = Some(commands);
                if this.recalling.get() {
                    this.refresh_inner(true);
                } else {
                    this.show_suggestion();
                }
            },
        );
    }

    /// Suggests the rest of the `!` command typed, from the shell's history.
    fn show_suggestion(&self) {
        let line = self.command_line();
        if line.is_some() {
            self.load_commands();
        }
        let line = line.filter(|_| !self.recalling.get());
        let commands = self.commands.borrow();
        let rest = line
            .zip(commands.as_ref())
            .and_then(|(line, commands)| shell::suggest(commands, &line));
        self.suggestion.set_text(rest.unwrap_or_default());
        self.place_suggestion();
    }

    /// Puts the suggestion where the typed text ends. A text scrolled in its
    /// field leaves no room for one.
    fn place_suggestion(&self) {
        let end = self
            .field_text()
            .filter(|text| !self.suggestion.text().is_empty() && text.scroll_offset() == 0)
            .and_then(|text| {
                let (cursor, _) = text.compute_cursor_extents(self.entry.text_length().into());
                let end = gtk::graphene::Point::new(cursor.x(), cursor.y());
                text.compute_point(&self.suggestion.parent()?, &end)
            });
        if let Some(end) = end {
            self.suggestion.set_margin_start(end.x().round() as i32);
            self.suggestion.set_margin_top(end.y().round() as i32);
        }
        self.suggestion.set_visible(end.is_some());
    }

    /// The text inside the search field.
    fn field_text(&self) -> Option<gtk::Text> {
        self.entry.delegate()?.downcast().ok()
    }

    /// Ctrl+R after `!`: lists the history; again, the next one in it.
    fn recall(self: &Rc<Self>) {
        if self.recalling.get() {
            self.rows.step(1);
            return;
        }
        let Some(line) = self.command_line() else {
            return;
        };
        if !self.shell_config.borrow().history {
            self.footer.set_status("[shell] history is off");
            return;
        }
        if self.command_output_shown() {
            // Leaving its output would stop it, unasked.
            if self.running.borrow().is_some() {
                self.footer.set_status("Still running · Esc stops it");
                return;
            }
            self.set_view(0);
            self.set_query(&format!("! {line}"));
            self.entry.set_position(-1);
        }
        self.recalling.set(true);
        self.load_commands();
        self.refresh();
    }

    /// The shell's commands found for `line`; none while they are read.
    fn command_rows(&self, line: &str) -> Vec<Row> {
        let commands = self.commands.borrow();
        let Some(commands) = commands.as_ref() else {
            return Vec::new();
        };
        let row = |title: String, action: Action| Row {
            title,
            subtitle: String::new(),
            icon: Icon::Name("utilities-terminal".into()),
            accessory: String::new(),
            action,
            card: None,
        };
        let found = shell::search(commands, line, ROOT_APP_CANDIDATES);
        if found.is_empty() {
            let title = format!("Nothing found in the {} history", self.shell.get().name());
            return vec![row(title, Action::Nothing)];
        }
        found
            .into_iter()
            .map(|c| row(c.replace('\n', " ↵ "), Action::Recall(c.clone())))
            .collect()
    }

    fn run_command_line(self: &Rc<Self>, silent: bool, terminal: bool) {
        let text = self.entry.text();
        let line = match text.strip_prefix('!') {
            // In the output of one, what is typed is the next command.
            None if self.command_output_shown() => text.trim(),
            Some(line) => line.trim_start(),
            None => return,
        };
        if line.is_empty() {
            return;
        }
        // Running the next one would stop it, unasked.
        if self.command_output_shown() && self.running.borrow().is_some() {
            self.footer.set_status("Still running · Esc stops it");
            return;
        }
        let shell = self.shell.get();
        let args = shell.args(line, self.shell_config.borrow().config);
        if terminal {
            let mut argv: Vec<_> = self
                .terminal
                .borrow()
                .split_whitespace()
                .map(String::from)
                .collect();
            if argv.is_empty() {
                self.footer.set_status("Configure a terminal first");
                return;
            }
            argv.extend(["-e".into(), shell.program().into()]);
            argv.extend(args);
            let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
            match apps::spawn_detached_in(&argv, unset_for_children(), home.as_deref()) {
                Ok(()) => self.hide(),
                Err(error) => self.footer.set_status(&error.to_string()),
            }
            return;
        }
        let script = Script::parse(shell.name(), shell.program().as_ref(), "# @mode output");
        let input = script_input(&script, args, &[], "");
        if silent {
            drop(process::run_silent(script, Phase::Run, input));
            self.hide();
        } else {
            // A command is not stopped halfway for printing much.
            self.show_output(script, input, true);
            self.entry
                .set_placeholder_text(Some("Another command, or ↵ to copy output"));
        }
    }

    /// Whether the window shows the output of a `!` command.
    fn command_output_shown(&self) -> bool {
        self.output.root.get_visible()
            && self
                .script
                .borrow()
                .as_ref()
                .is_some_and(|s| Shell::runs(&s.path))
    }

    /// Runs `script` with its output shown; `drain` as in `Limit`.
    fn show_output(self: &Rc<Self>, script: Script, input: Input, drain: bool) {
        self.enter_script_view(&script, "", None);
        self.rows.set(Vec::new(), false);
        self.rows.scroller.set_visible(false);
        self.output.root.set_visible(true);
        self.output.clear();
        self.output_cut.take();
        let timeout = Some(script.timeout);
        self.stream_script(
            script,
            Phase::Run,
            input,
            timeout,
            drain,
            Self::output_events,
        );
        self.footer.set_status("Running");
        self.refresh();
        self.show_hints();
        self.present();
    }

    fn output_events(&self, events: Vec<Event>) {
        let mut lines = Vec::new();
        for event in events {
            match event {
                Event::Line(line) => lines.push(line),
                Event::Cut { at, stopped } => {
                    let running = if stopped { "" } else { ", still running" };
                    self.footer.set_status(&format!("Cut at {at}{running}"));
                    self.output_cut.replace(Some((at, stopped)));
                }
                Event::Ended(outcome) => {
                    self.running.borrow_mut().take();
                    self.loader.set_loading(false);
                    let cut = self.output_cut.take();
                    if matches!(cut, Some((_, true))) {
                        continue;
                    }
                    if let Outcome::Failed { stderr, .. } = &outcome {
                        lines.extend(stderr.lines().map(String::from));
                    }
                    let mut status = failure(outcome).unwrap_or_else(|| "Done".into());
                    if let Some((at, _)) = cut {
                        status = format!("Cut at {at} · {status}");
                    }
                    self.footer.set_status(&status);
                }
            }
        }
        self.output.append(&lines);
    }

    /// Stops the running script, if any; its events are dropped.
    fn stop_run(&self) {
        self.run_generation.set(self.run_generation.get() + 1);
        self.selection_moved.set(None);
        self.rows_fresh.set(false);
        if let Some(source) = self.countdown_tick.take() {
            source.remove();
        }
        if let Some(source) = self.live_wait.borrow_mut().take() {
            source.remove();
        }
        if let Some(running) = self.running.borrow_mut().take() {
            running.stop();
        }
    }

    /// Whether the list has files found in the index.
    fn lists_index(&self) -> bool {
        let query = self.entry.text();
        match self.kind() {
            Kind::Files => !query.trim().is_empty(),
            Kind::Root => query.trim().chars().count() >= ROOT_FILES_FROM,
            _ => false,
        }
    }

    /// Called when the index was rebuilt: a list showing files searches
    /// the new one, as on the first run, when the index arrives late. A
    /// hidden one does once shown.
    pub fn index_changed(&self) {
        self.files.reload_if_changed();
        if self.lists_index() {
            if !self.window.is_visible() {
                self.settled.set(false);
            } else if self.actions.is_open() {
                self.refresh_waiting.set(true);
            } else {
                self.refresh_inner(true);
            }
        }
    }

    /// How long the window has been hidden; `None` while shown.
    pub fn hidden_for(&self) -> Option<Duration> {
        (!self.window.is_visible())
            .then(|| prefault::since_boot().saturating_sub(self.hidden_since.get()))
    }

    /// Shows `view`, or hides the window when it shows that view already.
    pub fn toggle(self: &Rc<Self>, view: usize, size: Option<(i32, i32)>) {
        let on_view = self.view.get() == view && self.kind() == VIEWS[view].kind;
        if self.window.is_visible() && on_view {
            self.hide();
        } else {
            self.open(view, "", size);
        }
    }

    /// Shows `view` with `query` typed, `size` large or as set for it.
    pub fn open(self: &Rc<Self>, view: usize, query: &str, size: Option<(i32, i32)>) {
        self.record_view_use(view);
        let shown = self.window.is_visible();
        if !shown {
            // Rebuilt by `rn index` by hand, which the daemon is not told of.
            if self.files.reload_if_changed() && self.lists_index() {
                self.settled.set(false);
            }
            self.reload_scripts_if_changed();
        }
        // The clipboard, today's date, the emoji last picked and root's most
        // used rows can change while hidden.
        let stale = !shown
            && match VIEWS[view].kind {
                Kind::Clipboard | Kind::Calendar | Kind::Reminders | Kind::Emoji => true,
                Kind::Root => query.is_empty() && !self.compact.get()[view],
                _ => false,
            };
        let unsettled = !shown && !self.settled.get();
        let overlay = self.kind() != VIEWS[self.view.get()].kind;
        if stale
            || unsettled
            || overlay
            || view != self.view.get()
            || self.entry.text() != query
            || self.searching.get()
        {
            self.next_size.set(size);
            self.set_view(view);
            self.set_query(query);
            self.refresh();
        } else {
            self.call_size.set(size);
            self.resize_shown();
        }
        self.present();
    }

    /// Shows the window, when hidden, with the field focused.
    fn present(&self) {
        if !self.window.is_visible() {
            if self.kind() == Kind::Ai {
                self.load_models();
            }
            self.footer.start_clock();
            self.window.set_visible(true);
            self.window.present();
            self.schedule_favicons();
            // Hiding stopped it.
            self.count_files();
            // Dropped when it was hidden; the files listed may be as they were.
            if self.kind() == Kind::Files {
                self.update_preview();
            }
        }
        let field = match self.kind() {
            Kind::Ai => &self.chat.input,
            _ => &self.entry,
        };
        field.grab_focus();
        field.set_position(-1);
    }

    /// Opens `url` with the program that is set for it.
    fn open_url(self: &Rc<Self>, url: &str) {
        if let Err(error) = apps::spawn_detached(&["xdg-open".into(), url.into()], &[]) {
            eprintln!("rn: cannot open {url}: {error}");
        }
        self.hide();
    }

    fn hide(self: &Rc<Self>) {
        self.hide_with_pick(None);
    }

    /// Keeps ordinary views ready for reopening. Menus belong to the
    /// requesting client, so their input and results are dropped on close.
    fn hide_with_pick(self: &Rc<Self>, picked: Option<String>) {
        self.hide_on_escape_release.set(false);
        self.cancel_held.set(false);
        self.close_details();
        self.close_actions();
        self.close_directory_picker();
        if self.window.is_visible() {
            self.hidden_since.set(prefault::since_boot());
            self.window.set_visible(false);
        }
        if self.kind() == Kind::Ai {
            self.release_chat();
        }
        if self.answer_dmenu(picked) {
            self.set_view(0);
            self.set_query("");
            self.refresh();
        }
        self.stop_run();
        self.footer.stop_clock();
        self.loader.stop();
        self.stop_root_wait();
        self.rows_stale.set(false);
        self.first_pick.set(None);
        self.files.cancel(self.next_generation());
        self.files.release();
        self.items.release();
        self.cancel_lookup();
        self.calc_pending.borrow_mut().take();
        self.preview.clear();
        self.cancel_favicons();
        self.clip.borrow_mut().take();
        self.recalling.set(false);
        if self.forget_commands() {
            // Read and listed again when shown.
            self.settled.set(false);
        }
        // glibc keeps what was freed unless asked to hand it back.
        let me = self.me.clone();
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(this) = me.upgrade()
                && !this.window.is_visible()
            {
                this.rows.trim_unused();
                // SAFETY: malloc_trim coordinates with other allocation threads.
                unsafe { libc::malloc_trim(0) };
            }
        });
        let me = self.me.clone();
        glib::timeout_add_local_once(IDLE, move || {
            if let Some(this) = me.upgrade() {
                this.drop_caches();
            }
        });
    }

    /// After a while hidden: what is quickly made again is worth less than
    /// its memory.
    fn drop_caches(&self) {
        let hidden = prefault::since_boot().saturating_sub(self.hidden_since.get());
        if self.window.is_visible() || hidden < IDLE {
            return;
        }
        // The chat has no rows, and stays as it was left.
        if self.kind() != Kind::Ai {
            self.rows.forget();
            // Listed again when shown.
            self.settled.set(false);
        }
        if let Some(reminders) = self.reminders.get() {
            let _ = reminders.read(|planner| planner.texts().release());
        }
        // SAFETY: malloc_trim coordinates with other allocation threads.
        unsafe { libc::malloc_trim(0) };
    }

    fn set_view(&self, view: usize) {
        self.call_size.set(self.next_size.take());
        self.close_details();
        self.close_actions();
        let kind = VIEWS[view].kind;
        let other = self.kind() != kind;
        let chat = kind == Kind::Ai;
        if VIEWS[self.view.get()].kind == Kind::Ai && !chat {
            self.release_chat();
        }
        self.answer_dmenu(None);
        self.stop_run();
        self.cancel_lookup();
        self.engine.set(None);
        self.quick.take();
        self.recalling.set(false);
        self.script_rows.take();
        self.dialog.close();
        self.asked_item.set(None);
        if self.script.borrow_mut().take().is_some() {
            self.remove_fields();
            self.output.root.set_visible(false);
            self.output.clear();
        }
        let changed = self.view.replace(view) != view;
        if chat {
            self.load_models();
        }
        self.set_searching(false);
        self.search.set_visible(!chat);
        self.chat.root.set_visible(chat);
        self.ask.set_visible(kind == Kind::Root);
        self.entry.set_placeholder_text(Some(match kind {
            Kind::Weather => "Another place",
            Kind::Translate => "Text, or “text to German”",
            Kind::Reminders => "Search, or “9am call Ana”",
            _ => "Search",
        }));
        self.footer.set_status("");
        self.counted.set(false);
        self.chip.set_text(VIEWS[view].title);
        self.chip.set_visible(view != 0);
        let previewed = has_preview(kind);
        self.show_preview_pane(previewed);
        if changed {
            self.translation.take();
        }
        if changed || !previewed {
            self.preview.clear();
        }
        self.preview.set_empty_text(match kind {
            Kind::Clipboard => "Nothing copied yet",
            _ => "No file selected",
        });
        if kind != Kind::Clipboard {
            self.cancel_favicons();
        }
        self.rows.scroller.set_visible(kind != Kind::Calendar);
        self.rows.set_empty_text("");
        // Those of another view must not be picked while this one searches.
        if other {
            self.rows.set(Vec::new(), false);
        }
        self.in_day.set(false);
        self.search_pill.set_visible(false);
        if kind == Kind::Calendar {
            self.calendar_day.set(calendar::today());
            self.update_calendar_placeholder();
            self.calendar().root.set_visible(true);
        } else if let Some(calendar) = self.calendar.get() {
            calendar.root.set_visible(false);
        }
    }

    fn record_view_use(&self, view: usize) {
        let command = match VIEWS[view].kind {
            Kind::Weather if self.weather.borrow().enabled => RootItem::Weather,
            Kind::Translate => RootItem::Translate,
            Kind::Calendar => RootItem::Calendar,
            Kind::Reminders => RootItem::Reminders,
            Kind::Emoji => RootItem::Emoji,
            Kind::Files => RootItem::Files,
            _ => return,
        };
        self.frecency
            .borrow_mut()
            .record(&command.key(), clipboard::now());
    }

    fn calendar(&self) -> &Calendar {
        self.calendar.get_or_init(|| {
            let me = self.me.clone();
            let navigate = move |direction| {
                if let Some(this) = me.upgrade() {
                    this.click_calendar(direction);
                }
            };
            let me = self.me.clone();
            let add = move || {
                if let Some(this) = me.upgrade() {
                    this.new_item(this.calendar().date());
                }
            };
            let me = self.me.clone();
            let date_format = move || match me.upgrade() {
                Some(this) => this.footer.date_format().to_string(),
                None => String::new(),
            };
            let calendar = Calendar::new(navigate, add, date_format);
            let me = self.me.clone();
            self.footer.on_clock_tick(move || {
                if let Some(this) = me.upgrade()
                    && this.kind() == Kind::Calendar
                    && this.calendar().root.get_visible()
                {
                    this.update_calendar_clock();
                }
            });
            self.fit_calendar(&calendar);
            self.body.prepend(&calendar.root);
            calendar
        })
    }

    fn parse_calendar_date(&self, text: &str) -> Option<chrono::NaiveDate> {
        calendar::parse(text, chrono::Local::now(), &self.footer.date_format())
    }

    /// The field searches too while a day's list has the keys.
    fn update_calendar_placeholder(&self) {
        let (searching, in_day) = (self.searching.get(), self.in_day.get());
        self.search_pill.set_visible(searching || in_day);
        if in_day && !self.calendar().root.get_visible() {
            // The month is away, and its date with it.
            let day = format!("{} · type to search", self.calendar().date_label());
            return self.entry.set_placeholder_text(Some(&day));
        }
        if searching || in_day {
            let search = "Search notes and reminders";
            return self.entry.set_placeholder_text(Some(search));
        }
        let date = chrono::NaiveDate::from_ymd_opt(2026, 1, 15).expect("valid example date");
        let sample = self.footer.format_date(date);
        let sample = if self.parse_calendar_date(&sample) == Some(date) && !sample.is_empty() {
            sample
        } else {
            date.to_string()
        };
        self.entry
            .set_placeholder_text(Some(&format!("{sample}, 9am call Ana, or 14:30 + 2h")));
    }

    fn update_calendar_clock(&self) {
        let calendar = self.calendar();
        let now = chrono::Local::now();
        let target = calendar::relative_time(&self.entry.text(), now);
        let shown = target.or_else(|| self.typed_time());
        let time = self.footer.local_time(shown.unwrap_or(now));
        // The footer has the time of day.
        let wanted = shown.is_some() || !calendar.tight.get();
        calendar.clock.set_visible(wanted && !time.is_empty());
        calendar.clock.set_text(&time);
        if shown.is_some() {
            calendar.clock.add_css_class("calculated");
        } else {
            calendar.clock.remove_css_class("calculated");
        }
        let kind = if shown.is_some() {
            "Calculated"
        } else {
            "Current"
        };
        let tooltip = format!("{kind} local time: {time}");
        calendar.clock.set_tooltip_text(Some(&tooltip));
        if let Some(target) = target
            && calendar.date() != target.date_naive()
        {
            self.show_day(target.date_naive(), false);
            self.update_calendar_date_text(true);
        }
    }

    /// `date` in the format of the settings, if they have one.
    fn written_date(&self, date: chrono::NaiveDate) -> String {
        let text = self.footer.format_date(date);
        match text.is_empty() {
            true => date.to_string(),
            false => text,
        }
    }

    fn update_calendar_date_text(&self, valid: bool) {
        let calendar = self.calendar();
        let date = calendar.date();
        let mut label = self.written_date(date);
        if let Some(repeat) = self.typed_repeat_hidden() {
            label = repeat;
        }
        calendar.set_date_label(&label);
        self.footer.set_status(if valid {
            ""
        } else {
            "Enter a date, time or relative offset"
        });
        self.update_calendar_placeholder();
    }

    /// Puts `query` in the field without treating it as typing.
    fn set_query(&self, query: &str) {
        let query = if self.kind() == Kind::Ai {
            self.chat.input.set_text(query);
            self.chat.input.set_position(-1);
            ""
        } else {
            query
        };
        if self.entry.text() != query {
            self.quiet.set(true);
            self.entry.set_text(query);
            self.quiet.set(false);
        }
    }

    fn next_generation(&self) -> u64 {
        self.generation.set(self.generation.get() + 1);
        self.generation.get()
    }

    fn changed(self: &Rc<Self>) {
        if self.quiet.get() {
            return;
        }
        let text = self.entry.text();
        if self.kind() == Kind::Root
            && let Some((view, rest)) = self.prefixes.borrow().split(&text)
        {
            let (this, rest) = (self.clone(), rest.to_string());
            before_next_key(move || {
                this.record_view_use(view);
                this.set_view(view);
                this.set_query(&rest);
                this.entry.set_position(-1);
                this.refresh();
                this.present();
            });
            return;
        }
        let engine = match self.kind() {
            Kind::Root => rn::web::split_prefix(&self.engine_prefixes.borrow(), &text)
                .map(|(i, rest)| (i, rest.to_string())),
            _ => None,
        };
        if let Some((i, rest)) = engine {
            let this = self.clone();
            before_next_key(move || this.open_engine_view(i, &rest));
            return;
        }
        let script = match self.kind() {
            Kind::Root => self
                .scripts
                .borrow()
                .split_prefix(&text)
                .map(|(i, rest)| (self.scripts.borrow().list[i].clone(), rest.to_string())),
            _ => None,
        };
        if let Some((script, rest)) = script {
            let this = self.clone();
            before_next_key(move || {
                this.open_script_view(script, &rest, None);
                this.entry.set_position(-1);
            });
            return;
        }
        if self.slash_typed() {
            let this = self.clone();
            return before_next_key(move || this.refresh());
        }
        self.refresh();
    }

    /// Lists what the view finds for the query. Apps and the clipboard are
    /// ranked at once; files arrive from the search thread (`files_found`).
    fn refresh(&self) {
        self.refresh_inner(false);
    }

    fn refresh_inner(&self, keep_selection: bool) {
        self.take_search();
        self.close_actions();
        self.refresh_waiting.set(false);
        let generation = self.next_generation();
        self.menu_pending.borrow_mut().take();
        self.menu_searching.set(false);
        self.menu_pick_pending.set(false);
        self.calc_pending.borrow_mut().take();
        self.calculating.set(false);
        self.files_pending.set(false);
        self.files_shown.set(FILES_LIMIT);
        self.unlisted.set(0);
        self.files_total.set(None);
        self.files_counted.set(0);
        self.stop_root_wait();
        // Listing the same query again: what waited for it still does.
        let stale = self.rows_stale.take() && keep_selection;
        let pick = self.first_pick.take().filter(|_| keep_selection);
        let text = self.entry.text().to_string();
        // Compact: the field alone until something is typed. A shown window
        // does not resize to new content by itself; asking the surface for a
        // new layout does, in place, where hiding and showing it again blinks.
        let kind = self.kind();
        let full = !text.is_empty()
            || matches!(kind, Kind::Script | Kind::Web | Kind::Quick)
            || self.searching.get()
            || !self.compact.get()[self.view.get()];
        let resized = self.take_wanted_size();
        let unfolded = self.body.get_visible() != full;
        if unfolded {
            self.body.set_visible(full);
            self.footer.root.set_visible(full);
            self.loader.root.set_visible(full);
        }
        if resized || unfolded {
            self.apply_window_size();
        }
        self.ask
            .set_visible(kind == Kind::Root && !text.starts_with('!'));
        if !(kind == Kind::Root && text.starts_with('!')) {
            self.recalling.set(false);
        }
        self.show_suggestion();
        // Always one on top in root, so typing leaves the rows in place.
        self.rows.set_headings(match kind {
            Kind::Root if text.is_empty() => Headings::All("Suggestions"),
            Kind::Root if self.recalling.get() => Headings::All("History"),
            Kind::Root if text.starts_with('!') => Headings::All("Command"),
            Kind::Root if text == ":" => Headings::All("Prefixes"),
            Kind::Root => Headings::Results,
            _ => Headings::None,
        });
        let mut searching = false;
        match kind {
            // No rows behind the field alone, where Return would pick one
            // unseen; nor later, from a place or a text still looked up.
            _ if !full => {
                self.files.cancel(generation);
                self.schedule_place(String::new(), 0);
                self.schedule_translation("");
                self.rows.set(Vec::new(), false);
            }
            Kind::Ai => {
                self.files.cancel(generation);
                self.rows.set(Vec::new(), false);
            }
            Kind::Root if self.recalling.get() => {
                self.files.cancel(generation);
                let rows = self.command_rows(text[1..].trim_start());
                self.rows.set(rows, keep_selection);
            }
            Kind::Root if text.starts_with('!') => {
                self.files.cancel(generation);
                let line = text[1..].trim_start();
                self.rows.set(
                    vec![Row {
                        title: if line.is_empty() {
                            format!("Enter a {} command", self.shell.get().name())
                        } else {
                            line.into()
                        },
                        subtitle: format!("{} · Home directory", self.shell.get().name()),
                        icon: Icon::Name("utilities-terminal".into()),
                        accessory: "Run".into(),
                        action: if line.is_empty() {
                            Action::Nothing
                        } else {
                            Action::Command
                        },
                        card: None,
                    }],
                    false,
                );
            }
            Kind::Root if text == ":" => {
                self.files.cancel(generation);
                let rows = view_rows(
                    &self.prefixes.borrow(),
                    &self.scripts.borrow(),
                    &self.engines.borrow(),
                    &self.engine_prefixes.borrow(),
                );
                self.rows.set(rows, false);
            }
            Kind::Weather => {
                self.files.cancel(generation);
                searching = self.schedule_place(text.clone(), 0);
                self.rows.set(self.weather_rows(&text), false);
            }
            Kind::Translate => {
                self.files.cancel(generation);
                searching = self.schedule_translation(&text);
                self.menu_searching.set(searching);
                self.rows.set(self.translation_rows(&text), keep_selection);
            }
            Kind::Calendar => {
                self.files.cancel(generation);
                self.update_calendar();
                self.first_pick.set(pick);
                searching = self.files_pending.get();
            }
            Kind::Reminders => {
                self.files.cancel(generation);
                self.show_agenda(keep_selection);
                if keep_selection {
                    self.rows_stale.set(stale && self.files_pending.get());
                }
                self.first_pick.set(pick);
                searching = self.files_pending.get();
            }
            Kind::Web => {
                self.files.cancel(generation);
                let i = self.engine.get().unwrap_or_default();
                self.rows.set(self.engine_rows(i, &text), false);
            }
            Kind::Quick => {
                self.files.cancel(generation);
                self.rows
                    .set_results(self.quick_rows(&text), keep_selection);
            }
            Kind::Root if text.is_empty() => {
                self.files.cancel(generation);
                self.rows.set_results(self.top_rows(), keep_selection);
            }
            Kind::Root => {
                // Time conversion or calculator; apps, menus and commands
                // whose names match; files; the rest.
                let now = chrono::Local::now();
                let mut rows = match calendar::conversion(&text, now, &self.footer.date_format()) {
                    Some(found) => vec![conversion_row(&text, found)],
                    None => self.start_calculation(&text, false, generation),
                };
                rows.extend(self.root_item_rows(&text));
                self.rows.set_counts(self.unlisted.get(), None);
                let any = !rows.is_empty();
                *self.root_apps.borrow_mut() = rows;
                let files = text.trim().chars().count() >= ROOT_FILES_FROM;
                self.root_keep_selection.set(keep_selection && !stale);
                // Typing in a shown list: the apps change at once, the file
                // rows when the new ones arrive, instead of dropping out and
                // back in.
                let typing = files
                    && self.window.is_visible()
                    && self.listed.get() == Kind::Root
                    && self.body.get_visible();
                // Nothing but files can match: the first row will be a file, so
                // the whole list waits. A calculator answer or error belongs
                // to the previous query and does not stay.
                let hold = typing
                    && !any
                    && !matches!(
                        self.rows.action(0),
                        Some(Action::Copy { .. } | Action::Nothing)
                    );
                if hold {
                    let stale = stale || !keep_selection;
                    self.rows_stale.set(stale);
                    // A key for the first row waits (see `first_pick`); a row
                    // moved to from here is picked as shown.
                    if stale && !keep_selection && self.rows.len() > 0 {
                        self.rows.select(Some(0));
                    }
                } else {
                    self.show_root_apps(typing && any);
                }
                if typing {
                    self.wait_for_root_files(generation);
                }
                if files {
                    self.first_pick.set(pick);
                    self.files_pending.set(true);
                    self.search_files(generation, text, ROOT_FILES);
                    searching = true;
                } else {
                    self.files.cancel(generation);
                }
            }
            Kind::Apps => {
                self.files.cancel(generation);
                self.rows
                    .set_results(self.app_rows(&text, MAX_APPS), keep_selection);
            }
            Kind::Emoji => {
                self.files.cancel(generation);
                self.rows.set(self.emoji_rows(&text), false);
            }
            Kind::Files if text.trim().is_empty() => {
                self.rows.set(Vec::new(), false);
                self.request_recent_files(generation);
                searching = true;
            }
            // The rows of the last query stay until this one's arrive, and a
            // key for the first row waits, as in root.
            Kind::Files => {
                if keep_selection {
                    self.rows_stale.set(stale);
                } else {
                    self.await_rows();
                }
                self.first_pick.set(pick);
                self.files_pending.set(true);
                self.search_files(generation, text, FILES_LIMIT);
                searching = true;
            }
            Kind::Clipboard => {
                self.files.cancel(generation);
                self.set_clip_rows(&text);
                self.show_clip_status();
            }
            Kind::Calc => {
                self.files.cancel(generation);
                self.rows
                    .set(self.start_calculation(&text, true, generation), false);
            }
            Kind::Script => {
                self.files.cancel(generation);
                let script = self.script.borrow().clone().expect("a script's view");
                match script.mode {
                    _ if self.output.root.get_visible() => self.show_hints(),
                    Mode::List if self.search_large_menu(generation, &text) => {}
                    Mode::List => {
                        self.rows.set(self.list_rows(&text), false);
                        // Still those of the last run, for other arguments.
                        if self.live_wait.borrow().is_some() || self.rows_fresh.get() {
                            self.await_rows();
                        }
                    }
                    Mode::Live => {
                        self.schedule_run(script, text);
                        if keep_selection {
                            self.rows_stale.set(stale);
                        } else {
                            self.await_rows();
                        }
                        self.first_pick.set(pick);
                    }
                    Mode::Silent | Mode::Output => {
                        self.rows.set(vec![script_row(&script, false)], false);
                    }
                }
                searching = self.running.borrow().is_some()
                    || self.live_wait.borrow().is_some()
                    || self.menu_searching.get();
            }
            Kind::Scripts => {
                self.files.cancel(generation);
                let scripts = self.scripts.borrow();
                let found = self.rank_scripts(&scripts.list, &text, usize::MAX);
                let rows = found
                    .into_iter()
                    .map(|i| script_row(&scripts.list[i], false))
                    .collect();
                self.rows.set(rows, false);
            }
        }
        searching |= self.calculating.get();
        self.loader.set_loading(searching);
        self.settled.set(!searching);
        self.listed.set(kind);
        // While files are searched the last count stays, rather than drop
        // to the apps alone and jump back on every key.
        if !self.files_pending.get() || !self.counted.get() {
            self.show_count();
        }
    }

    /// The number of results in the footer, once something is searched for:
    /// there it moves nothing when it comes and goes. Root has its numbers in
    /// the headings, and the footer says only that nothing was found.
    fn show_count(&self) {
        let text = self.entry.text();
        let query = text.trim();
        let counted = !query.is_empty()
            && match self.kind() {
                Kind::Root => !query.starts_with('!') && query != ":",
                Kind::Apps | Kind::Files | Kind::Emoji | Kind::Scripts => true,
                Kind::Clipboard => return self.show_clip_status(),
                _ => false,
            };
        if counted {
            let (files, others, more) = self.rows.count();
            let files = if more {
                let counted = self.files_total.get();
                files.max(counted.unwrap_or(self.files_counted.get()))
            } else {
                files
            };
            let count = others + self.unlisted.get() + files;
            let root = self.kind() == Kind::Root;
            if root {
                self.rows.set_counts(self.unlisted.get(), Some(files));
                self.rows.update_headings();
            }
            self.footer.set_status(&match count {
                0 => "No results".into(),
                _ if root => String::new(),
                1 => "1 result".into(),
                _ => format!("{count} results"),
            });
        }
        // A status of another kind is not this one's to clear.
        if self.counted.replace(counted) && !counted {
            self.footer.set_status("");
        }
    }

    /// Counts the files past those listed, in the background, unless their
    /// number is known; whether it does. The number in the footer grows
    /// meanwhile; a count done within a tick shows at once.
    fn count_files(&self) -> bool {
        let listed = self.lists_index() && !self.files_pending.get();
        if !listed || self.files_total.get().is_some() || !self.rows.count().2 {
            return false;
        }
        let (generation, query) = (self.generation.get(), self.entry.text().into());
        let (counted, progress) = self.files.count(generation, query);
        let me = self.me.clone();
        glib::spawn_future_local(async move {
            loop {
                let total = glib::future_with_timeout(COUNT_TICK, counted.recv()).await;
                let Some(this) = me.upgrade().filter(|t| t.generation.get() == generation) else {
                    return;
                };
                match total {
                    // Files picked before may lie outside the index.
                    Ok(Ok(total)) => this
                        .files_total
                        .set(Some(total.max(this.files_counted.get()))),
                    // Given up on.
                    Ok(Err(_)) => return,
                    // More files of the same query count again from none.
                    Err(_) => this.files_counted.set(
                        progress
                            .load(Ordering::Relaxed)
                            .max(this.files_counted.get()),
                    ),
                }
                this.show_count();
                if this.files_total.get().is_some() {
                    return;
                }
            }
        });
        true
    }

    /// Keeps the best `limit` of `found`, counting the rest.
    fn cut<T>(&self, mut found: Vec<T>, limit: usize) -> Vec<T> {
        self.unlisted.set(found.len().saturating_sub(limit));
        found.truncate(limit);
        found
    }

    fn start_calculation(&self, text: &str, eager: bool, generation: u64) -> Vec<Row> {
        if let Some(answers) = calc::immediate_answers(text, eager) {
            return calc_rows(answers);
        }
        self.calculating.set(true);
        self.calc_pending.replace(Some((generation, text.into())));
        self.run_pending_calculation();
        Vec::new()
    }

    fn run_pending_calculation(&self) {
        if self.calc_running.get() {
            return;
        }
        let Some((generation, text)) = self.calc_pending.borrow_mut().take() else {
            return;
        };
        self.calc_running.set(true);
        self.in_background(
            move || calc::answers(&text, true),
            move |this, answers| {
                this.calc_running.set(false);
                if this.generation.get() == generation {
                    this.calculation_found(answers);
                }
                this.run_pending_calculation();
            },
        );
    }

    fn calculation_found(&self, answers: Vec<Answer>) {
        self.calculating.set(false);
        let files_pending = self.files_pending.get();
        self.loader.set_loading(files_pending);
        self.settled.set(!files_pending);
        let rows = calc_rows(answers);
        if self.kind() == Kind::Calc {
            self.rows.set(rows, false);
        } else if !rows.is_empty() {
            self.root_apps
                .borrow_mut()
                .splice(..0, rows.iter().cloned());
            if !self.rows_stale.get() {
                self.rows.prepend(rows);
            }
            if !files_pending {
                self.show_count();
            }
        }
        self.run_first_pick();
    }

    /// Lists root's apps (and calculator) of the newest query; `keep_files`
    /// leaves the file rows shown below them.
    fn show_root_apps(&self, keep_files: bool) {
        let files = if keep_files {
            self.rows.files()
        } else {
            Vec::new()
        };
        self.show_root(files);
    }

    /// Lists root's apps, then `files`: arriving later, they push nothing
    /// down.
    fn show_root(&self, files: Vec<Row>) {
        self.rows_stale.set(false);
        let mut rows = self.root_apps.borrow().clone();
        rows.extend(files);
        self.rows
            .set_results(rows, self.root_keep_selection.replace(true));
    }

    /// The rows shown stay until those of the query typed arrive; a key for
    /// the first of them waits (see `first_pick`).
    fn await_rows(&self) {
        self.rows_stale.set(true);
        if self.rows.len() > 0 {
            self.rows.select(Some(0));
        }
    }

    /// Whether the first row, if any, is selected and of the last query: what
    /// is typed has another, not listed yet.
    fn awaits_first_row(&self) -> bool {
        self.rows_stale.get() && self.rows.selected().is_none_or(|i| i == 0)
    }

    /// Picks the first row for a key pressed before it was listed. Until a
    /// calculation ends it can still take that place.
    fn run_first_pick(&self) {
        if self.rows_stale.get() || self.calculating.get() || self.rows.len() == 0 {
            return;
        }
        let (Some(pick), Some(this)) = (self.first_pick.take(), self.me.upgrade()) else {
            return;
        };
        let first = self.rows.action(0);
        match pick {
            Pick::Return => this.activate(0, false),
            Pick::CtrlReturn => this.activate(0, true),
            Pick::ShiftReturn => {
                match first.and_then(|a| a.shift_return(self.files_pending.get())) {
                    Some(action) => this.execute(action, false),
                    None => this.activate(0, false),
                }
            }
            Pick::CopyPath => {
                if let Some(Action::OpenPath { path, .. }) = first {
                    this.copy_and_hide(CopyRequest::Text(path));
                }
            }
            Pick::Actions => this.open_actions(),
            Pick::Edit => {
                if let Some(Action::Item { id, day, .. }) = first {
                    this.open_details(id, day);
                }
            }
        }
    }

    /// Lets root's old rows go once the files of `generation` take longer
    /// than `APPS_ALONE_AFTER`.
    fn wait_for_root_files(&self, generation: u64) {
        let me = self.me.clone();
        let source = glib::timeout_add_local_once(APPS_ALONE_AFTER, move || {
            let Some(this) = me.upgrade() else { return };
            this.root_wait.borrow_mut().take();
            if this.generation.get() == generation {
                this.show_root_apps(false);
                this.show_count();
                this.run_first_pick();
            }
        });
        *self.root_wait.borrow_mut() = Some(source);
    }

    fn stop_root_wait(&self) {
        if let Some(source) = self.root_wait.borrow_mut().take() {
            source.remove();
        }
    }

    /// Root before anything is typed, when not compact: what is used most,
    /// then apps by name to fill the rows.
    fn top_rows(&self) -> Vec<Row> {
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        let apps = self.apps.borrow();
        let (scripts, menus) = (self.scripts.borrow(), self.quick_menus.borrow());
        let mut top: Vec<_> = self
            .root_items(&apps, &scripts, &menus)
            .map(|item| {
                let signals = frecency.signals(&item.key());
                (rank::boost(&signals, Weights::APPS, now), item)
            })
            .filter(|(boost, item)| *boost > 0.0 || matches!(item, RootItem::App(..)))
            .collect();
        // Stable: unused apps stay in name order.
        top.sort_by(|a, b| b.0.total_cmp(&a.0));
        top.truncate(ROOT_TOP);
        top.iter().filter_map(|(_, item)| item.row(self)).collect()
    }

    /// Apps by match and use; by use, then name, when nothing is typed.
    fn emoji_rows(&self, query: &str) -> Vec<Row> {
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        let found = emoji::search(&mut self.ranker.borrow_mut(), query, usize::MAX, |e| {
            rank::boost(&frecency.signals(&e.key()), Weights::APPS, now)
        });
        self.cut(found, MAX_EMOJI)
            .into_iter()
            .map(|e| Row {
                title: e.title(),
                subtitle: e.group.into(),
                icon: Icon::Glyph(e.emoji.into()),
                accessory: e.shortcode.clone(),
                action: Action::Emoji(e.emoji.into()),
                card: None,
            })
            .collect()
    }

    fn app_rows(&self, query: &str, limit: usize) -> Vec<Row> {
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        let apps = self.apps.borrow();
        let mut ranker = self.ranker.borrow_mut();
        let found = ranker.rank_by(&apps, query, usize::MAX, |i| {
            rank::boost(&frecency.signals(&apps[i].key()), Weights::APPS, now)
        });
        // Every app is listed until something is typed.
        let found = if query.trim().is_empty() {
            found
        } else {
            self.cut(found, limit)
        };
        found
            .into_iter()
            .filter_map(|i| RootItem::App(&apps[i]).row(self))
            .collect()
    }

    fn root_items<'a>(
        &'a self,
        apps: &'a [App],
        scripts: &'a Scripts,
        menus: &'a [quick::Menu],
    ) -> impl Iterator<Item = RootItem<'a>> {
        let menus = menus.iter().filter(|menu| menu.enabled);
        let scripts = scripts.list.iter().filter(|script| script.root);
        let weather = self.weather.borrow().enabled.then_some(RootItem::Weather);
        apps.iter()
            .map(RootItem::App)
            .chain(menus.map(RootItem::Menu))
            .chain(scripts.map(RootItem::Script))
            .chain(weather)
            .chain([
                RootItem::Files,
                RootItem::Calendar,
                RootItem::Reminders,
                RootItem::Emoji,
                RootItem::Translate,
            ])
    }

    /// Root's items: those whose name matches first, then those matched only
    /// by their description or keywords (see `Ranker::names_first`).
    fn root_item_rows(&self, query: &str) -> Vec<Row> {
        if query.trim().is_empty() {
            return Vec::new();
        }
        let apps = self.apps.borrow();
        let (scripts, menus) = (self.scripts.borrow(), self.quick_menus.borrow());
        let items: Vec<_> = self.root_items(&apps, &scripts, &menus).collect();
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        let mut ranker = self.ranker.borrow_mut();
        let found = ranker.rank_by(&items, query, usize::MAX, |i| {
            rank::boost(&frecency.signals(&items[i].key()), Weights::APPS, now)
        });
        let (found, _) = ranker.names_first(&items, query, found);
        let found = self.cut(found, ROOT_APP_CANDIDATES);
        // Weather without a forecast has no row.
        found
            .into_iter()
            .filter_map(|i| items[i].row(self))
            .collect()
    }

    fn rank_scripts(&self, scripts: &[Script], query: &str, limit: usize) -> Vec<usize> {
        let now = clipboard::now();
        let frecency = self.frecency.borrow();
        self.ranker
            .borrow_mut()
            .rank_by(scripts, query, limit, |i| {
                rank::boost(&frecency.signals(&scripts[i].key()), Weights::APPS, now)
            })
    }

    /// Asks for the best `limit` files for `query` (`files_found`).
    fn search_files(&self, generation: u64, query: String, limit: usize) {
        let history = self.frecency.borrow().snapshot();
        self.files.request(generation, query, limit, history);
    }

    /// Lists the files of the newest query.
    fn files_found(&self, found: Found) {
        if found.generation != self.generation.get() {
            return;
        }
        self.files_pending.set(false);
        self.loader.set_loading(self.calculating.get());
        self.stop_root_wait();
        self.settled.set(!self.calculating.get());
        self.show_files(found.ranked, found.more, &found.query);
        self.files_counted
            .set(self.files_counted.get().max(found.known));
        if found.all {
            self.files_total.set(Some(found.known));
        }
        if !self.count_files() {
            self.show_count();
        }
        self.rows_stale.set(false);
        self.run_first_pick();
        if self.kind() == Kind::Files {
            // Nothing found, so nothing to pick once the index changes.
            self.first_pick.set(None);
        }
    }

    fn request_recent_files(&self, generation: u64) {
        self.files.cancel(generation);
        let paths: Vec<_> = self
            .frecency
            .borrow()
            .keys_with("file:")
            .map(|(key, used)| (used.last, key[5..].to_owned()))
            .collect();
        let limit = self.files_shown.get();
        self.in_background(
            move || files::recent(paths, limit + 1),
            move |this, mut recent| {
                if generation != this.generation.get() {
                    return;
                }
                this.loader.set_loading(false);
                this.settled.set(true);
                let more = recent.len() > limit;
                recent.truncate(limit);
                this.show_files(recent, more, "");
            },
        );
    }

    fn show_files(&self, ranked: Vec<files::Candidate>, more: bool, query: &str) {
        let kind = self.kind();
        let now = clipboard::now();
        let apps = self.apps.borrow();
        let mut files: Vec<Row> = ranked
            .into_iter()
            .map(|c| {
                let path = c.hit.path;
                let program = c
                    .executable
                    .is_some_and(|id| !apps.iter().any(|app| app.runs(id)));
                let (dir, name) = path.rsplit_once('/').unwrap_or(("", &path));
                Row {
                    title: name.to_string(),
                    subtitle: rn::dirs::tilde(if dir.is_empty() { "/" } else { dir }),
                    icon: Icon::File {
                        path: path.clone(),
                        is_dir: c.hit.is_dir,
                        executable: c.executable.is_some(),
                    },
                    accessory: match kind {
                        Kind::Root if c.hit.is_dir => "Folder".into(),
                        Kind::Root if program => "Program".into(),
                        Kind::Root => "File".into(),
                        Kind::Files if query.is_empty() => self
                            .frecency
                            .borrow()
                            .get(&format!("file:{path}"))
                            .map(|used| clipboard::age_short(now - used.last))
                            .unwrap_or_default(),
                        _ => c
                            .modified
                            .map(|t| clipboard::age_short(now - t))
                            .unwrap_or_default(),
                    },
                    action: Action::OpenPath {
                        path,
                        is_dir: c.hit.is_dir,
                        program,
                    },
                    card: None,
                }
            })
            .collect();
        drop(apps);
        if more {
            files.push(more_files_row(kind, query));
        }
        if kind == Kind::Root {
            self.show_root(files);
        } else {
            // A page added: the selection stays on its first row, where
            // "Show more" was.
            self.rows.set(files, self.files_shown.get() > FILES_LIMIT);
            self.update_preview();
            // Opened on a row of the last query, which is gone.
            if self.actions.is_open() {
                self.leave_actions();
            }
        }
    }

    /// Root: `f:` for the same query. `f:`: the next `FILES_LIMIT` files,
    /// searched again with the bigger limit.
    fn more_files(&self) {
        let query = self.entry.text().to_string();
        if self.kind() == Kind::Root {
            self.set_view(views::index("files").expect("files view"));
            self.set_query(&query);
            self.entry.set_position(-1);
            self.refresh();
            return;
        }
        let shown = self.files_shown.get() + FILES_LIMIT;
        self.files_shown.set(shown);
        let generation = self.next_generation();
        if query.trim().is_empty() {
            self.request_recent_files(generation);
        } else {
            self.search_files(generation, query, shown);
        }
        self.loader.set_loading(true);
        self.settled.set(false);
    }

    fn set_clip_rows(&self, query: &str) {
        self.rows.set(self.clip_rows(query), false);
        self.highlight_clipboard(query);
        self.show_count();
        self.schedule_favicons();
    }

    fn schedule_favicons(&self) {
        if !self.favicons_enabled
            || !self.window.is_visible()
            || self.kind() != Kind::Clipboard
            || self.favicon_wait.borrow().is_some()
        {
            return;
        }
        let Some(clock) = self.rows.scroller.frame_clock() else {
            return;
        };
        // The completed frame has the current row positions and scroll
        // limits, even when the previous query had a different row count.
        let me = self.me.clone();
        let handler = clock.connect_after_paint(move |clock| {
            if let Some(this) = me.upgrade() {
                if let Some((_, handler)) = this.favicon_wait.borrow_mut().take() {
                    clock.disconnect(handler);
                }
                this.request_favicons();
            }
        });
        self.favicon_wait.replace(Some((clock.clone(), handler)));
        clock.request_phase(gdk::FrameClockPhase::AFTER_PAINT);
    }

    fn cancel_favicons(&self) {
        if let Some((clock, handler)) = self.favicon_wait.borrow_mut().take() {
            clock.disconnect(handler);
        }
        if let Some(worker) = self.favicons.borrow().as_ref() {
            worker.request(Vec::new());
        }
    }

    fn request_favicons(&self) {
        if !self.window.is_visible() || self.kind() != Kind::Clipboard {
            return;
        }
        let ids = self.rows.visible_clipboard_links();
        let mut worker = self.favicons.borrow_mut();
        if worker.is_none() {
            if ids.is_empty() {
                return;
            }
            let Ok((started, found)) = Favicons::start() else {
                return;
            };
            *worker = Some(started);
            let me = self.me.clone();
            glib::MainContext::default().spawn_local_with_priority(
                glib::Priority::DEFAULT_IDLE,
                async move {
                    while let Ok(icon) = found.recv().await {
                        let Some(this) = me.upgrade() else { break };
                        if this.window.is_visible() && this.kind() == Kind::Clipboard {
                            this.rows.set_clipboard_favicon(icon);
                        }
                    }
                },
            );
        }
        if let Some(worker) = worker.as_ref() {
            worker.request(ids);
        }
    }

    /// The clipboard history: newest first, or by match, recency, repeats
    /// and pins for a query.
    fn clip_rows(&self, query: &str) -> Vec<Row> {
        let mut clip = self.clip.borrow_mut();
        let clip = clip.get_or_insert_with(|| {
            let mut history = ClipHistory::open(&rn::dirs::data());
            for write in self.clip_writes.borrow().iter() {
                history.apply(write);
            }
            history
        });
        let now = clipboard::now();
        let found = clip.search(&mut self.ranker.borrow_mut(), query, usize::MAX, now);
        self.cut(found.collect(), CLIP_ROWS)
            .into_iter()
            .map(|e| {
                let age = clipboard::age_short(now - e.used_at);
                Row {
                    title: e.preview.clone(),
                    subtitle: String::new(),
                    icon: if self.favicons_enabled && e.kind == ClipKind::Link {
                        Icon::ClipboardLink(e.id)
                    } else {
                        Icon::Name(
                            match e.kind {
                                ClipKind::Text => "text-x-generic",
                                ClipKind::Link => "text-html",
                                ClipKind::File => "folder",
                                ClipKind::Image => "image-x-generic",
                            }
                            .into(),
                        )
                    },
                    accessory: if e.pinned {
                        format!("{PINNED_STAR} {age}")
                    } else {
                        age
                    },
                    action: Action::Clip(e.id),
                    card: None,
                }
            })
            .collect()
    }

    fn highlight_clipboard(&self, query: &str) {
        if !query.trim().is_empty() {
            self.rows.highlight_clipboard(
                query,
                self.clipboard_match.get(),
                &mut self.ranker.borrow_mut(),
            );
        }
    }

    fn update_preview(&self) {
        if !self.previewed() {
            return;
        }
        let source = match self.rows.selected().and_then(|i| self.rows.action(i)) {
            Some(Action::Clip(id)) => self
                .clip
                .borrow()
                .as_ref()
                .and_then(|clip| clip.entry(id).cloned())
                .map(|entry| Source::Entry(entry, self.entry.text().into())),
            Some(Action::OpenPath { path, .. }) => Some(Source::File(path.into())),
            // A menu's row; one that names no file shows the empty text.
            Some(Action::Select(value)) => self
                .dmenu
                .borrow()
                .as_ref()
                .and_then(|menu| menu.preview.as_ref())
                .map(|dir| Source::File(dir.join(rn::dirs::expand(&value)))),
            _ => None,
        };
        self.preview.request(source);
    }

    fn close_actions(&self) {
        if self.actions.is_open() {
            self.actions.close();
        }
    }

    /// Back to the results, listed again if they changed meanwhile.
    fn leave_actions(&self) {
        self.close_actions();
        if self.refresh_waiting.get() {
            self.refresh_inner(true);
        }
        self.planner_changed();
        self.show_hints();
    }

    fn pick_action(self: &Rc<Self>, index: usize) {
        let Some(action) = self.actions.rows.action(index) else {
            return;
        };
        self.close_actions();
        self.execute(action, false);
        self.show_hints();
    }

    /// What Return and Alt+Return act on: the selected row, or the next
    /// `!` command typed over the last one's output.
    fn current_action(&self) -> Option<Action> {
        if self.command_output_shown() && !self.entry.text().trim().is_empty() {
            return Some(Action::Command);
        }
        let listed = self.rows.scroller.get_visible();
        let selected = self.rows.selected().filter(|_| listed)?;
        self.rows.action(selected)
    }

    fn has_actions(&self, action: Option<&Action>) -> bool {
        action.is_some_and(has_actions)
            || self.kind() == Kind::Clipboard && self.clip_state() != ClipState::Off
    }

    fn open_actions(&self) {
        let action = self.current_action();
        if !self.has_actions(action.as_ref()) {
            return;
        }
        let title = match &action {
            Some(Action::Command) => {
                let text = self.entry.text();
                Some(text.strip_prefix('!').unwrap_or(&text).trim().to_string())
            }
            Some(_) => self.rows.selected().and_then(|i| self.rows.title(i)),
            None => None,
        };
        let title = title.unwrap_or_else(|| "Clipboard".into());
        let choices = self.action_choices(action);
        // Leaves the search field and the footer in sight.
        let height = self.window_size.get().1 - 4 * FOOTER_HEIGHT - 60;
        self.actions.open(&title, choices, height);
        self.show_hints();
    }

    fn action_choices(&self, action: Option<Action>) -> Vec<Row> {
        const COPY: &str = "edit-copy-symbolic";
        const TERMINAL: &str = "utilities-terminal-symbolic";
        let copy = |main: String| Action::Copy {
            main,
            alt: String::new(),
        };
        let second = |action: &Action| Action::Secondary(Box::new(action.clone()));
        let mut rows = Vec::new();
        let mut add = |title: &str, icon: &str, keys: &str, action: Action| {
            rows.push(choice(title, named_icon(icon), keys, action));
        };
        match &action {
            Some(
                open @ Action::OpenPath {
                    path,
                    is_dir,
                    program,
                },
            ) => {
                add("Open", "document-open-symbolic", "↵", open.clone());
                if *program && let Some(run) = open.shift_return(self.files_pending.get()) {
                    add("Run", "system-run-symbolic", "Shift+↵", run);
                }
                if !is_dir {
                    let icon = "folder-open-symbolic";
                    add("Open containing folder", icon, "Ctrl+↵", second(open));
                } else if self.folder_search().is_some() {
                    add("Search text", "edit-find-symbolic", "Ctrl+↵", second(open));
                }
                let keys = if *program { "" } else { "Shift+↵" };
                let terminal = Action::Terminal(path.clone());
                add("Open terminal", TERMINAL, keys, terminal);
                add("Copy path", COPY, "Ctrl+C", copy(path.clone()));
                if let Some(name) = std::path::Path::new(path).file_name() {
                    let name = name.to_string_lossy().into_owned();
                    let title = if *is_dir {
                        "Copy folder name"
                    } else {
                        "Copy filename"
                    };
                    add(title, "insert-text-symbolic", "", copy(name));
                }
                for script in &self.scripts.borrow().file_actions {
                    let run = Action::RunOnFile {
                        script: script.path.clone(),
                        path: path.clone(),
                    };
                    add(&script.title, &script.icon, "", run);
                }
            }
            Some(open @ Action::Launch(id)) => {
                add("Open", "system-run-symbolic", "↵", open.clone());
                let apps = self.apps.borrow();
                if let Some(app) = apps.iter().find(|a| a.id() == id) {
                    add("Copy application name", COPY, "", copy(app.name.clone()));
                }
                let icon = "insert-text-symbolic";
                add("Copy desktop ID", icon, "", copy(id.clone()));
            }
            Some(result @ Action::Copy { alt, .. }) => {
                add("Copy result", COPY, "↵", result.clone());
                let icon = "accessories-calculator-symbolic";
                add("Copy with expression", icon, "Ctrl+↵", copy(alt.clone()));
            }
            Some(open @ Action::OpenUrl(url)) => {
                add("Open in browser", "web-browser-symbolic", "↵", open.clone());
                add("Copy URL", COPY, "", copy(url.clone()));
            }
            Some(run @ Action::Command) => {
                add("Run", "system-run-symbolic", "↵", run.clone());
                let icon = "audio-volume-muted-symbolic";
                add("Run silently", icon, "Ctrl+↵", second(run));
                add(
                    "Run in terminal",
                    TERMINAL,
                    "Shift+↵",
                    Action::CommandTerminal,
                );
            }
            Some(entry @ Action::Clip(id)) => {
                add("Copy", COPY, "↵", entry.clone());
                let clip = self.clip.borrow();
                let pinned = clip
                    .as_ref()
                    .and_then(|clip| clip.entry(*id))
                    .is_some_and(|entry| entry.pinned);
                let title = if pinned { "Unpin" } else { "Pin" };
                let pin = Action::EditClip(*id, ClipEdit::TogglePin);
                add(title, "view-pin-symbolic", "Ctrl+P", pin);
                let delete = Action::EditClip(*id, ClipEdit::Delete);
                add("Delete", "user-trash-symbolic", "Del", delete);
            }
            Some(Action::Item { id, day, done }) => {
                return self.item_choices(*id, *day, *done);
            }
            _ => {}
        }
        if self.kind() == Kind::Clipboard {
            let (title, icon) = match self.clip_state() {
                ClipState::Recording => ("Pause recording", "media-playback-pause-symbolic"),
                ClipState::Paused => ("Resume recording", "media-record-symbolic"),
                ClipState::Off => return rows,
            };
            let icon = named_icon(icon);
            rows.push(choice(title, icon, "Ctrl+Shift+P", Action::ToggleRecording));
        }
        rows
    }

    fn toggle_recording(&self) {
        let reply = self.clip(ClipOp::Toggle);
        if let Some(error) = reply.strip_prefix("error: ") {
            eprintln!("rn: {error}");
        }
    }

    fn key_released(self: &Rc<Self>, key: gdk::Key) {
        if matches!(key, gdk::Key::c | gdk::Key::C) {
            self.cancel_held.set(false);
        }
        if key == gdk::Key::Escape && self.hide_on_escape_release.take() {
            self.hide();
        }
    }

    /// The selected row took the place of a countdown that ended only now.
    fn selection_just_moved(&self) -> bool {
        self.selection_moved
            .get()
            .is_some_and(|(at, row)| at.elapsed() < MOVED_GRACE && row == self.rows.selected())
    }

    fn key(self: &Rc<Self>, key: gdk::Key, state: gdk::ModifierType) -> glib::Propagation {
        if self.dialog.is_open() {
            self.dialog_key(key);
            return glib::Propagation::Stop;
        }
        if let Some(propagation) = self.details_key(key, state) {
            return propagation;
        }
        // Repeats of a cancelling Ctrl+C, also once Ctrl is up: a plain C
        // could be a menu's key.
        if self.cancel_held.get() && matches!(key, gdk::Key::c | gdk::Key::C) {
            return glib::Propagation::Stop;
        }
        let ctrl = state.contains(gdk::ModifierType::CONTROL_MASK);
        let shift = state.contains(gdk::ModifierType::SHIFT_MASK);
        let clipboard = self.kind() == Kind::Clipboard;
        let at_end = self.entry.position() as usize >= self.entry.text().chars().count();
        if key == gdk::Key::Escape && self.directory_picker.borrow().is_some() {
            self.close_directory_picker();
            return glib::Propagation::Stop;
        }
        // An open picker's list takes its own keys, Escape closing it.
        let in_popover = gtk::prelude::GtkWindowExt::focus(&self.window)
            .is_some_and(|f| f.ancestor(gtk::Popover::static_type()).is_some());
        if in_popover {
            return glib::Propagation::Proceed;
        }
        if self.actions.is_open() {
            let menu = &self.actions.rows;
            match key {
                gdk::Key::Escape => self.leave_actions(),
                gdk::Key::Down => menu.step(1),
                gdk::Key::Up => menu.step(-1),
                _ => {
                    let picked = keys(key, state).and_then(|keys| match keys.as_str() {
                        "↵" => menu.selected(),
                        keys => menu.with_accessory(keys),
                    });
                    if let Some(i) = picked {
                        self.pick_action(i);
                    }
                }
            }
            return glib::Propagation::Stop;
        }
        let copies = ctrl
            && matches!(key, gdk::Key::c | gdk::Key::C)
            && self.entry.selection_bounds().is_none()
            && !self.field_has_selection();
        if (copies || matches!(key, gdk::Key::Return | gdk::Key::KP_Enter))
            && self.selection_just_moved()
        {
            // Held past the grace period it must not cancel this row either.
            if copies {
                self.cancel_held.set(true);
            }
            return glib::Propagation::Stop;
        }
        if state.contains(gdk::ModifierType::ALT_MASK)
            && matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
            && (self.rows.scroller.get_visible() || self.command_output_shown())
        {
            if self.awaits_first_row() {
                self.first_pick.set(Some(Pick::Actions));
            } else {
                self.open_actions();
            }
        } else if key == gdk::Key::Escape && self.recalling.replace(false) {
            self.refresh();
        } else if ctrl
            && !shift
            && matches!(key, gdk::Key::r | gdk::Key::R)
            && self.command_line().is_some()
        {
            self.recall();
        } else if matches!(key, gdk::Key::Right | gdk::Key::End | gdk::Key::KP_End)
            && !ctrl
            && !shift
            && at_end
            && self.suggestion.get_visible()
            && self.entry.selection_bounds().is_none()
        {
            // Added, not set: that would empty the field first.
            let mut end = -1;
            self.entry.insert_text(&self.suggestion.text(), &mut end);
            self.entry.set_position(-1);
        } else if key == gdk::Key::Escape && self.searching.get() {
            self.end_search();
        } else if key == gdk::Key::Escape {
            self.hide_on_escape_release.set(true);
        } else if ctrl
            && !shift
            && (key == gdk::Key::o || key == gdk::Key::O)
            && let Some(field) = self
                .focused_field()
                .checked_sub(1)
                .and_then(|i| self.fields.borrow().get(i).cloned())
                .filter(|entry| {
                    entry.icon_storage_type(gtk::EntryIconPosition::Secondary)
                        != gtk::ImageType::Empty
                })
        {
            self.open_directory_picker(&field);
        } else if ctrl
            && !shift
            && !state.contains(gdk::ModifierType::ALT_MASK)
            && (key == gdk::Key::w || key == gdk::Key::W)
        {
            // In whichever field has the cursor: search, a script's, the chat's.
            if let Some(field) = gtk::prelude::GtkWindowExt::focus(&self.window)
                .and_then(|f| f.downcast::<gtk::Editable>().ok())
                .filter(|f| f.is_editable())
            {
                delete_word_back(&field);
            }
        } else if self.kind() == Kind::Ai {
            return self.chat_key(key, ctrl);
        } else if copies
            && !shift
            && !state.intersects(gdk::ModifierType::ALT_MASK | gdk::ModifierType::SUPER_MASK)
            && let Some(Action::Countdown(value)) =
                self.rows.selected().and_then(|i| self.rows.action(i))
        {
            self.cancel_held.set(true);
            self.select(value, false);
        } else if self.kind() == Kind::Quick && self.quick_key(key, state)
            || self.kind() == Kind::Calendar && self.calendar_key(key, state)
            || self.kind() == Kind::Reminders && self.item_key(key, ctrl)
        {
        } else if (key == gdk::Key::Tab || key == gdk::Key::ISO_Left_Tab)
            && self.kind() == Kind::Root
            && self.dmenu.borrow().is_none()
        {
            if self.entry.text().starts_with('!') {
                return glib::Propagation::Stop;
            }
            // What was typed is the question.
            let text = self.entry.text();
            self.set_query("");
            self.open_chat(&text);
        } else if key == gdk::Key::Down || ctrl && (key == gdk::Key::j || key == gdk::Key::n) {
            self.rows.step(1);
        } else if key == gdk::Key::Up
            || ctrl && (key == gdk::Key::k || !clipboard && key == gdk::Key::p)
        {
            self.rows.step(-1);
        } else if matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
            && !self.recalling.get()
            && (self.kind() == Kind::Root && self.entry.text().starts_with('!')
                || self.command_output_shown() && !self.entry.text().trim().is_empty())
        {
            self.run_command_line(ctrl, shift);
        } else if self.kind() == Kind::Script
            && self.output.root.get_visible()
            && (matches!(key, gdk::Key::Return | gdk::Key::KP_Enter)
                || ctrl
                    && key == gdk::Key::c
                    && self.running.borrow().is_none()
                    && !self.output.has_selection()
                    && self.entry.selection_bounds().is_none()
                    && !self.field_has_selection())
        {
            self.copy_output();
        } else if self.awaits_first_row()
            && let Some(pick) = match key {
                gdk::Key::Return | gdk::Key::KP_Enter if ctrl => Some(Pick::CtrlReturn),
                gdk::Key::Return | gdk::Key::KP_Enter if shift => Some(Pick::ShiftReturn),
                gdk::Key::Return | gdk::Key::KP_Enter => Some(Pick::Return),
                _ => (copies && !shift).then_some(Pick::CopyPath),
            }
        {
            self.first_pick.set(Some(pick));
        } else if (key == gdk::Key::Return || key == gdk::Key::KP_Enter)
            && shift
            && let Some(action @ Action::OpenPath { .. }) =
                self.rows.selected().and_then(|i| self.rows.action(i))
        {
            // Consume the shortcut even while old rows are still visible.
            if let Some(action) = action.shift_return(self.files_pending.get()) {
                self.execute(action, false);
            }
        } else if key == gdk::Key::Return || key == gdk::Key::KP_Enter {
            if self.menu_searching.get() {
                self.menu_pick_pending.set(true);
            } else if let Some(i) = self.rows.selected() {
                self.activate(i, ctrl);
            } else if self.dmenu.borrow().is_some() {
                // Nothing to pick: what was typed, as `vicinae dmenu` does.
                self.hide_with_pick(Some(self.entry.text().into()));
            }
        } else if ctrl
            && !shift
            && (key == gdk::Key::c || key == gdk::Key::C)
            && let Some(Action::OpenPath { path, .. }) =
                self.rows.selected().and_then(|i| self.rows.action(i))
        {
            if self.field_has_selection() {
                return glib::Propagation::Proceed;
            }
            self.copy_and_hide(CopyRequest::Text(path));
        } else if clipboard && ctrl && shift && (key == gdk::Key::P || key == gdk::Key::p) {
            self.toggle_recording();
        } else if clipboard && ctrl && key == gdk::Key::p {
            self.edit_selected_clip(ClipEdit::TogglePin);
        } else if clipboard && key == gdk::Key::Delete && at_end {
            self.edit_selected_clip(ClipEdit::Delete);
        } else if (key == gdk::Key::Tab || key == gdk::Key::ISO_Left_Tab)
            && !self.fields.borrow().is_empty()
        {
            self.focus_step(if shift || key == gdk::Key::ISO_Left_Tab {
                -1
            } else {
                1
            });
        } else if key == gdk::Key::BackSpace
            && self.entry.text().is_empty()
            && self.kind() != Kind::Root
            && self.focused_field() == 0
            && self.dmenu.borrow().is_none()
        {
            self.set_view(0);
            self.refresh();
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    }

    /// Starts `[files] terminal` in `path`, or in the folder it is in.
    fn open_terminal(self: &Rc<Self>, path: &str) {
        let dir = std::path::Path::new(path);
        let dir = if dir.is_dir() {
            dir
        } else {
            dir.parent().unwrap_or(std::path::Path::new("/"))
        };
        let argv: Vec<String> = self
            .terminal
            .borrow()
            .split_whitespace()
            .map(String::from)
            .collect();
        if let Err(error) = apps::spawn_detached_in(&argv, &[], Some(dir)) {
            eprintln!(
                "rn: cannot start the terminal in {}: {error}",
                dir.display()
            );
        }
        self.record_file_pick(path, clipboard::now());
    }

    fn record_file_pick(self: &Rc<Self>, path: &str, now: i64) {
        self.record_use(&format!("file:{path}"), now);
        self.hide();
    }

    /// Counts a use of `key`. Reopening the same query must rank by it.
    fn record_use(&self, key: &str, now: i64) {
        self.frecency.borrow_mut().record(key, now);
        self.settled.set(false);
    }

    /// Return or Ctrl+Return (`second`) on the selected row.
    fn activate(self: &Rc<Self>, i: usize, second: bool) {
        if self.menu_searching.get() {
            return;
        }
        let Some(action) = self.rows.action(i) else {
            return;
        };
        self.execute(action, second);
    }

    fn execute(self: &Rc<Self>, action: Action, second: bool) {
        let now = clipboard::now();
        match action {
            Action::Secondary(action) => self.execute(*action, true),
            Action::Terminal(path) => self.open_terminal(&path),
            Action::RunOnFile { script, path } => {
                let found = self
                    .scripts
                    .borrow()
                    .file_actions
                    .iter()
                    .find(|s| s.path == script)
                    .cloned();
                if let Some(script) = found {
                    self.start_script(&script, vec![path], "");
                }
            }
            Action::Launch(id) => self.launch_app(&id),
            Action::OpenScript(name) => {
                let script = self.scripts.borrow().get(&name).cloned();
                if let Some(script) = script {
                    self.open_script_view(script, "", None);
                }
            }
            Action::OpenView(view) => {
                self.record_view_use(view);
                self.set_view(view);
                self.set_query("");
                self.refresh();
            }
            Action::RunProgram(path) => {
                if let Err(error) =
                    apps::spawn_detached(std::slice::from_ref(&path), unset_for_children())
                {
                    eprintln!("rn: cannot run {path}: {error}");
                }
                self.record_file_pick(&path, now);
            }
            Action::OpenPath { path, is_dir, .. } => {
                if second
                    && is_dir
                    && let Some((script, arg)) = self.folder_search()
                {
                    self.open_script_view(script, "", Some((arg, path)));
                    return;
                }
                let target = if second {
                    path.rsplit_once('/')
                        .map_or("/", |(dir, _)| if dir.is_empty() { "/" } else { dir })
                } else {
                    &path
                };
                if let Err(error) = apps::spawn_detached(&["xdg-open".into(), target.into()], &[]) {
                    eprintln!("rn: cannot open {target}: {error}");
                }
                self.record_file_pick(&path, now);
            }
            Action::Copy { main, alt } => {
                let text = if second && !alt.is_empty() { alt } else { main };
                self.copy_and_hide(CopyRequest::Text(text));
            }
            Action::Emoji(text) => {
                self.frecency
                    .borrow_mut()
                    .record(&format!("emoji:{text}"), now);
                self.copy_and_hide(CopyRequest::Text(text));
            }
            Action::Translation(text) => self.copy_and_hide(CopyRequest::Text(text)),
            Action::Script(name) => self.run_script_row(&name),
            Action::Quick(i) => self.pick_quick(i),
            Action::OpenQuick(name) => {
                let menus = self.quick_menus.borrow();
                let menu = menus.iter().find(|m| m.enabled && m.name == name).cloned();
                drop(menus);
                if let Some(menu) = menu {
                    // Only picks here count: a menu's own key binding would
                    // lift it over every app.
                    self.frecency.borrow_mut().record(&menu.key(), now);
                    self.show_quick(menu);
                }
            }
            Action::Select(value) => self.select(value, second),
            Action::Countdown(_) => {}
            Action::OpenUrl(url) => self.open_url(&url),
            Action::OpenEngine(i) => self.open_engine_view(i, ""),
            Action::WeatherPlace(i) => {
                self.places.replace(None);
                self.rows.set(Vec::new(), false);
                self.schedule_place(self.entry.text().into(), i);
            }
            Action::ShowPlace(name) => {
                self.entry.set_text(&name);
                self.entry.set_position(-1);
            }
            Action::MoreFiles => self.more_files(),
            Action::Command => self.run_command_line(second, false),
            Action::CommandTerminal => self.run_command_line(false, true),
            Action::Recall(command) => {
                self.recalling.set(false);
                self.set_query(&format!("! {command}"));
                self.refresh();
                self.present();
            }
            Action::EditClip(id, edit) => self.edit_clip(id, edit),
            Action::ToggleRecording => self.toggle_recording(),
            Action::Item { id, day, .. } if self.kind() == Kind::Reminders => {
                self.open_day(day, Some(id));
            }
            Action::Item { id, day, .. } | Action::ItemDetails(id, day) => {
                self.open_details(id, day);
            }
            Action::ChangeItem { id, day, change } => match change {
                ItemChange::Skip | ItemChange::Delete => self.ask_item(id, day, change),
                _ => self.change_item(id, day, change),
            },
            Action::Typed => self.calendar_return(),
            Action::Unavailable | Action::Nothing => {}
            Action::Clip(id) => self.copy_and_hide(CopyRequest::Entry(id)),
        }
    }

    fn launch_app(self: &Rc<Self>, id: &str) {
        let apps = self.apps.borrow();
        let Some(app) = apps.iter().find(|app| app.id() == id) else {
            return;
        };
        if let Err(error) = app.launch(unset_for_children()) {
            eprintln!("rn: cannot start {}: {error}", app.name);
        }
        self.record_use(&app.key(), clipboard::now());
        self.hide();
    }

    /// Return on a script's row.
    fn run_script_row(self: &Rc<Self>, name: &str) {
        let script = self.scripts.borrow().get(name).cloned();
        let query = match self.kind() {
            Kind::Script => self.entry.text().to_string(),
            _ => String::new(),
        };
        match script {
            // Its fields first, outside its own view.
            Some(script)
                if self.kind() != Kind::Script
                    && !script.args.is_empty()
                    && matches!(script.mode, Mode::Silent | Mode::Output) =>
            {
                self.open_script_view(script, "", None);
            }
            Some(script) => self.start_script(&script, Vec::new(), &query),
            None => {}
        }
    }

    fn copy_and_hide(self: &Rc<Self>, request: CopyRequest) {
        self.copy_done.replace(Some(self.copies.submit(request)));
        self.hide();
    }

    /// Return in a script's view: copies its output.
    fn copy_output(self: &Rc<Self>) {
        let text = self.output.text();
        self.copy_and_hide(CopyRequest::Text(text));
    }

    fn edit_selected_clip(&self, edit: ClipEdit) {
        if let Some(Action::Clip(id)) = self.rows.selected().and_then(|i| self.rows.action(i)) {
            self.edit_clip(id, edit);
        }
    }

    /// Changes a clipboard entry and lists the history again with the
    /// selection kept in place. The change is stored in the background.
    fn edit_clip(&self, id: i64, edit: ClipEdit) {
        let write = match self.clip.borrow_mut().as_mut() {
            Some(history) => history.edit(id, edit),
            None => None,
        };
        let Some(write) = write else { return };
        self.clip_writes.borrow_mut().push_back(write);
        if self.clip_writes.borrow().len() == 1 {
            self.store_clip_edits();
        }
        self.list_clips_again();
    }

    /// Stores the edits one after another: a pin undone must not come last.
    /// Each stays in the queue until stored, so that a history read
    /// meanwhile shows it (see `clip_rows`).
    fn store_clip_edits(&self) {
        let Some(write) = self.clip_writes.borrow().front().cloned() else {
            return;
        };
        self.in_background(
            move || write.run(),
            |this, stored| {
                this.clip_writes.borrow_mut().pop_front();
                this.store_clip_edits();
                let Err(error) = stored else { return };
                eprintln!("rn: clipboard history: {error}");
                // As it still is.
                this.clip.borrow_mut().take();
                let listed = this.kind() == Kind::Clipboard && this.body.get_visible();
                if listed && this.window.is_visible() {
                    this.close_actions();
                    this.list_clips_again();
                    this.footer.set_status("The change could not be stored");
                }
            },
        );
    }

    /// Waits for what the background still has to store, for a clean exit.
    pub fn finish_writes(&self) {
        self.close_details();
        self.frecency.borrow_mut().close();
        // The first may be running: again, it changes nothing.
        for write in self.clip_writes.take() {
            if let Err(error) = write.run() {
                eprintln!("rn: clipboard history: {error}");
            }
        }
    }

    fn list_clips_again(&self) {
        let selected = self.rows.selected().unwrap_or(0);
        self.set_clip_rows(&self.entry.text());
        let count = self.rows.len();
        if count > 0 {
            self.rows.select(Some(selected.min(count - 1)));
        }
        self.show_clip_status();
    }

    fn folder_search(&self) -> Option<(Script, usize)> {
        let scripts = self.scripts.borrow();
        let script = scripts.get("text")?;
        let arg = text_search_directory(script)?;
        Some((script.clone(), arg))
    }

    /// The keys for the selected row, in the footer.
    fn show_hints(&self) {
        if self.actions.is_open() {
            self.footer
                .set_hints(&[hint("Choose action", &["↵"]), hint("Back", &["Esc"])]);
            return;
        }
        if let Some(details) = self.details.get().filter(|d| d.is_open()) {
            let hints = match details.finds() {
                true => [hint("Next", &["↵"]), hint("Back", &["Esc"])],
                false => [hint("Save", &["Esc"]), hint("Date", &["Ctrl", "D"])],
            };
            return self.footer.set_hints(&hints);
        }
        let action = self.current_action();
        let mut hints = match self.kind() {
            Kind::Calendar if !self.calendar_answers() => self.calendar_hints(),
            Kind::Reminders => self.agenda_hints(),
            Kind::Script if self.output.root.get_visible() && action.is_none() => {
                vec![hint("Copy output", &["↵"])]
            }
            Kind::Ai => {
                let mut hints = vec![match () {
                    _ if !self.chat.input.text().trim().is_empty() => hint("Send", &["↵"]),
                    _ if self.replying.get() => hint("Stop", &["↵"]),
                    _ => hint("Back", &["⌫"]),
                }];
                if !self.history.borrow().is_empty() {
                    hints.push(hint("New chat", &["Ctrl", "N"]));
                }
                if self.chat.model_pick.is_visible() {
                    hints.push(hint("Model", &["Ctrl", "M"]));
                }
                hints
            }
            _ => action.as_ref().and_then(first_hint).into_iter().collect(),
        };
        if self.has_actions(action.as_ref()) {
            hints.push(hint("Actions", &["Alt", "↵"]));
        }
        if self.searching.get() {
            hints.push(hint("Month", &["Esc"]));
        }
        if self.recalling.get() {
            hints.push(hint("Back", &["Esc"]));
        } else if self.shell_config.borrow().history && self.command_line().is_some() {
            hints.push(hint("History", &["Ctrl", "R"]));
        }
        if !self.fields.borrow().is_empty() {
            hints.push(hint("Next field", &["Tab"]));
        }
        if action.is_none() && self.dmenu.borrow().is_some() {
            hints.push(hint("Use what was typed", &["↵"]));
        }
        self.footer.set_hints(&hints);
    }

    /// The clipboard view's count, in the footer; of a search, how many of
    /// the entries it found.
    fn show_clip_status(&self) {
        let count = self.clip.borrow().as_ref().map_or(0, ClipHistory::count);
        let mut items = format!("{count} item{}", if count == 1 { "" } else { "s" });
        if !self.entry.text().trim().is_empty() {
            let found = self.rows.len() + self.unlisted.get();
            items = format!("{found} of {items}");
        }
        self.footer.set_status(&match self.clip_state() {
            ClipState::Recording => items,
            ClipState::Paused => format!("{items} · paused"),
            ClipState::Off => format!("{items} · off"),
        });
    }

    /// The footer's texts, for `rn footer`: time, status, hints. Empty while
    /// the window is hidden.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn footer(&self) -> [String; 3] {
        if !self.window.is_visible() {
            return Default::default();
        }
        self.footer.texts()
    }

    /// The rows shown, for `rn rows`; the selected row's accessory starts
    /// with `*`. Empty while the window is hidden.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn rows(&self) -> Vec<[String; 3]> {
        if !self.window.is_visible() {
            return Vec::new();
        }
        if self.actions.is_open() {
            return self.actions.rows.texts();
        }
        if self.dialog.is_open() {
            return self.dialog.texts();
        }
        if self.kind() == Kind::Ai {
            return self.chat.texts();
        }
        if self.kind() == Kind::Script && self.output.root.get_visible() {
            let text = self.output.text();
            return text
                .lines()
                .map(|l| [l.into(), String::new(), String::new()])
                .collect();
        }
        let mut rows = self.rows.texts();
        if let Some(row) = self.rows.selected().and_then(|i| rows.get_mut(i)) {
            row[2].insert(0, '*');
        }
        if self.kind() == Kind::Calendar && !self.calendar_answers() {
            if !self.rows.scroller.get_visible() {
                rows.clear();
            }
            let mut month = self.calendar().selection_texts();
            if let Some(details) = self.details.get().filter(|d| d.is_open()) {
                month[1] = details.when();
                month[2] = details.text().replace('\n', " / ");
                if !details.found().is_empty() {
                    month[1] = format!("found {}", details.found());
                }
            }
            rows.insert(0, month);
        }
        rows
    }

    /// `rn press <key>`: the key as if pressed in the window; `ctrl+n` and
    /// `shift+Tab` hold a modifier.
    pub async fn press(self: &Rc<Self>, name: &str) -> String {
        if !self.window.is_visible() {
            return "error: the window is hidden".into();
        }
        let mut state = gdk::ModifierType::empty();
        let mut key_name = name;
        while let Some((modifier, rest)) = key_name.split_once('+') {
            state |= match modifier {
                "ctrl" => gdk::ModifierType::CONTROL_MASK,
                "shift" => gdk::ModifierType::SHIFT_MASK,
                "alt" => gdk::ModifierType::ALT_MASK,
                _ => return format!("error: no modifier {modifier}"),
            };
            key_name = rest;
        }
        let Some(key) = gdk::Key::from_name(key_name) else {
            return format!("error: no key {name}");
        };
        // A CLI caller can paste immediately after this reply. Only wait
        // for a copy started by this key, leaving GTK free to dispatch.
        self.copy_done.take();
        let propagation = self.key(key, state);
        self.key_released(key);
        if propagation == glib::Propagation::Proceed {
            return format!("error: {name} does nothing here");
        }
        if let Some(done) = self.copy_done.take() {
            match done.recv().await {
                Ok(Ok(())) => {}
                Ok(Err(error)) => return format!("error: {error}"),
                Err(_) => return "error: clipboard worker stopped".into(),
            }
        }
        String::new()
    }

    /// `rn type <text>`: the focused field holds `text`, as if typed.
    pub fn type_text(&self, text: &str) -> String {
        if !self.window.is_visible() {
            return "error: the window is hidden".into();
        }
        if self.dialog.is_open() {
            return "error: a warning is open".into();
        }
        if let Some(details) = self.details.get().filter(|d| d.has_keys()) {
            details.type_text(text);
            return String::new();
        }
        let field = match self.focused_field() {
            _ if self.kind() == Kind::Ai => self.chat.input.clone(),
            0 => self.entry.clone(),
            i => self.fields.borrow()[i - 1].clone(),
        };
        if !field.is_editable() {
            return "error: the focused field is read-only".into();
        }
        if self.focused_field() == 0 && self.kind() != Kind::Ai && !text.is_empty() {
            // One change, as typing is: `set_text` empties the field first,
            // which would leave what the old text opened.
            self.quiet.set(true);
            field.set_text("");
            self.quiet.set(false);
            field.insert_text(text, &mut 0);
        } else {
            field.set_text(text);
        }
        field.set_position(-1);
        String::new()
    }

    /// The window's size now, for `rn mem`.
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn size(&self) -> String {
        let surface = self
            .window
            .surface()
            .map(|s| format!("{}x{}", s.width(), s.height()))
            .unwrap_or_default();
        format!(
            "window {}x{}, surface {surface}, list shown {}, rows {}, settled {}, headings {}",
            self.window.width(),
            self.window.height(),
            self.body.get_visible(),
            self.rows.len(),
            self.settled.get(),
            self.rows.heading_texts().join(" | ")
        )
    }
}

/// The views that show what is selected beside the list.
fn has_preview(kind: Kind) -> bool {
    matches!(kind, Kind::Clipboard | Kind::Files)
}

fn text_search_directory(script: &Script) -> Option<usize> {
    if script.name == "text" && script.mode == Mode::Live {
        script.args.iter().position(|arg| arg.is_directory())
    } else {
        None
    }
}

fn calendar_row(answer: calendar::Answer) -> Row {
    Row {
        title: answer.value.clone(),
        subtitle: answer.description,
        icon: Icon::Name(calendar::ICON.into()),
        accessory: "Copy".into(),
        action: Action::Copy {
            main: answer.value,
            alt: String::new(),
        },
        card: None,
    }
}

/// Root's time conversion, a card like the calculator's. Return copies the
/// time as shown.
fn conversion_row(query: &str, found: calendar::Conversion) -> Row {
    let query = query.trim();
    let mut row = calendar_row(found.answer);
    row.title = found.shown.clone();
    row.action = Action::Copy {
        main: found.shown.clone(),
        alt: format!("{query} = {}", found.shown),
    };
    row.card = Some(Card {
        heading: "Calculator".into(),
        from: query.into(),
        from_label: found.from_label,
        to: found.shown,
        to_label: found.to_label,
    });
    row
}

fn calc_rows(answers: Vec<Answer>) -> Vec<Row> {
    let mut carded = false;
    answers
        .into_iter()
        .map(|answer| {
            // The first result is a card; more (a temperature in two other
            // scales) and errors stay lines.
            let card = (!answer.error && !carded && answer.swatch.is_none()).then(|| {
                carded = true;
                Card {
                    heading: "Calculator".into(),
                    from: answer.expression.clone(),
                    from_label: answer.labels[0].into(),
                    to: answer.title.clone(),
                    to_label: answer.labels[1].into(),
                }
            });
            Row {
                title: answer.title,
                subtitle: answer.subtitle,
                icon: answer
                    .swatch
                    .map(Icon::Swatch)
                    .unwrap_or_else(|| Icon::Name("accessories-calculator".into())),
                accessory: if answer.error {
                    String::new()
                } else {
                    "Copy".into()
                },
                action: if answer.error {
                    Action::Nothing
                } else {
                    Action::Copy {
                        main: answer.copy,
                        alt: answer.copy_alt,
                    }
                },
                card,
            }
        })
        .collect()
}

/// Ctrl+W: deletes the word before the cursor, and the spaces after it, as
/// a shell does.
fn delete_word_back(field: &gtk::Editable) {
    let text: Vec<char> = field.text().chars().collect();
    let end = (field.position().max(0) as usize).min(text.len());
    let mut start = end;
    while start > 0 && text[start - 1].is_whitespace() {
        start -= 1;
    }
    while start > 0 && !text[start - 1].is_whitespace() {
        start -= 1;
    }
    field.delete_text(start as i32, end as i32);
}

/// Runs `switch` once the field's own signal is over, yet before another key:
/// a Return typed right after a prefix is for the view it opens.
fn before_next_key(switch: impl FnOnce() + 'static) {
    glib::MainContext::default()
        .spawn_local_with_priority(glib::Priority::HIGH, async move { switch() });
}

/// The daemon's own variables that what it starts must not inherit: the
/// renderer chosen for this window is not theirs.
fn unset_for_children() -> &'static [&'static str] {
    if daemon::renderer_was_chosen() {
        &["GSK_RENDERER"]
    } else {
        &[]
    }
}

/// What the keys do to a row with `action`: Return first.
/// What Return does to a row, or the key it has instead.
fn first_hint(action: &Action) -> Option<Hint> {
    let label = match action {
        Action::OpenView(_) | Action::OpenScript(_) | Action::OpenEngine(_) => "Open view",
        Action::OpenUrl(_) => "Open in browser",
        Action::WeatherPlace(_) | Action::ShowPlace(_) => "Show forecast",
        Action::Launch(_) | Action::OpenPath { .. } | Action::Item { .. } => "Open",
        Action::Copy { .. } | Action::Emoji(_) | Action::Translation(_) | Action::Clip(_) => "Copy",
        Action::Command | Action::Quick(_) => "Run",
        Action::Recall(_) => "Use",
        Action::Script(_) => "Run script",
        Action::Select(_) => "Select",
        Action::Countdown(_) => return Some(hint("Cancel timer", &["Ctrl", "C"])),
        Action::OpenQuick(_) => "Open menu",
        Action::MoreFiles => "Show more",
        _ => return None,
    };
    Some(hint(label, &["↵"]))
}

/// The row after the files listed when the index found more.
fn more_files_row(kind: Kind, query: &str) -> Row {
    let (title, subtitle) = if kind == Kind::Root {
        (
            "More files".to_string(),
            format!("Every file matching “{query}”"),
        )
    } else {
        (
            "Show more".to_string(),
            format!("The next {FILES_LIMIT} files"),
        )
    };
    Row {
        title,
        subtitle,
        icon: Icon::Name("view-more".into()),
        accessory: String::new(),
        action: Action::MoreFiles,
        card: None,
    }
}

/// An icon as entries, scripts and the config give it: a file or a name.
fn named_icon(icon: &str) -> Icon {
    if icon.starts_with('/') {
        Icon::Path(icon.into())
    } else {
        Icon::Name(icon.into())
    }
}

/// A script's row; in root, marked as a script.
fn script_row(script: &Script, root: bool) -> Row {
    Row {
        title: script.title.clone(),
        subtitle: if script.subtitle.is_empty() {
            format!("rn run {}", script.name)
        } else {
            script.subtitle.clone()
        },
        icon: named_icon(&script.icon),
        accessory: if root {
            "Script".into()
        } else {
            script.typed_prefix().unwrap_or_default()
        },
        action: Action::Script(script.name.clone()),
        card: None,
    }
}

/// The shell for `!`; what is wrong with the setting is logged.
fn configured_shell(config: &rn::config::Shell) -> Shell {
    let (shell, warning) = Shell::configured(&config.program);
    if let Some(warning) = warning {
        eprintln!("rn: {warning}");
    }
    shell
}

/// The views' prefixes as configured; what is wrong with them is logged.
fn view_prefixes(config: &rn::config::Config) -> Prefixes {
    let (prefixes, warnings) = config.prefixes();
    for warning in &warnings {
        eprintln!("rn: {warning}");
    }
    prefixes
}

/// Every view, web search engine and script with a prefix, for `:`.
fn view_rows(
    views: &Prefixes,
    scripts: &Scripts,
    engines: &[Engine],
    prefixes: &[(String, usize)],
) -> Vec<Row> {
    let rows = VIEWS.iter().enumerate().filter_map(|(i, view)| {
        Some(Row {
            title: view.title.into(),
            subtitle: format!("{}   rn toggle {}", views.typed(i)?, view.name),
            icon: Icon::Name("view-list-symbolic".into()),
            accessory: String::new(),
            action: Action::OpenView(i),
            card: None,
        })
    });
    let scripts = scripts.list.iter().filter_map(|script| {
        Some(Row {
            title: script.title.clone(),
            subtitle: format!("{}   rn run {}", script.typed_prefix()?, script.name),
            accessory: "Script".into(),
            action: Action::OpenScript(script.name.clone()),
            ..script_row(script, false)
        })
    });
    let engines = prefixes.iter().map(|(prefix, i)| Row {
        title: engines[*i].name.clone(),
        subtitle: format!("{prefix}:   web search"),
        icon: Icon::Name("web-browser".into()),
        accessory: "Web".into(),
        action: Action::OpenEngine(*i),
        card: None,
    });
    rows.chain(engines).chain(scripts).collect()
}

/// What a run of `script` with `args` and `query` is given: `args`, or
/// else its `@arg` `values` with `~` expanded, as positional arguments; the
/// `@arg` values as `RN_ARG_*`, `args` taking their place by position.
fn script_input(script: &Script, args: Vec<String>, values: &[String], query: &str) -> Input {
    let named: Vec<(String, String)> = script
        .args
        .iter()
        .zip(values)
        .enumerate()
        .map(|(i, (arg, value))| {
            let value = args
                .get(i)
                .cloned()
                .unwrap_or_else(|| rn::dirs::expand(value).to_string_lossy().into_owned());
            (arg.name.clone(), value)
        })
        .collect();
    let args = if args.is_empty() {
        named.iter().map(|(_, value)| value.clone()).collect()
    } else {
        args
    };
    Input {
        args,
        named,
        query: query.into(),
        unset: unset_for_children().to_vec(),
    }
}

/// The footer's word for a run that went wrong; `None` when it did not.
fn failure(outcome: Outcome) -> Option<String> {
    match outcome {
        Outcome::Done | Outcome::Stopped => None,
        Outcome::Failed { code, stderr } => {
            let why = stderr
                .lines()
                .last()
                .map(|l| format!(": {l}"))
                .unwrap_or_default();
            Some(code.map_or("Killed".into(), |c| format!("Exit code {c}")) + &why)
        }
        Outcome::TimedOut => Some("Stopped: it ran too long".into()),
        Outcome::NotStarted(error) => Some(format!("Did not start: {error}")),
    }
}

/// What `w: <place>` found: the first match's forecast and every match.
type PlaceLookup = Result<(Forecast, Vec<Place>), String>;

/// What root lists besides files and calculations, all in one ranking.
#[derive(Clone, Copy)]
enum RootItem<'a> {
    App(&'a App),
    Menu(&'a quick::Menu),
    Script(&'a Script),
    Weather,
    Calendar,
    Reminders,
    Emoji,
    Translate,
    /// The files view, for files without apps and the rest around them.
    Files,
}

impl RootItem<'_> {
    fn key(&self) -> Cow<'_, str> {
        match self {
            Self::App(app) => Cow::Owned(app.key()),
            Self::Menu(menu) => Cow::Owned(menu.key()),
            Self::Script(script) => Cow::Owned(script.key()),
            Self::Weather => Cow::Borrowed("view:weather"),
            Self::Calendar => Cow::Borrowed("view:calendar"),
            Self::Reminders => Cow::Borrowed("view:reminders"),
            Self::Emoji => Cow::Borrowed("view:emoji"),
            Self::Translate => Cow::Borrowed("view:translate"),
            Self::Files => Cow::Borrowed("view:files"),
        }
    }

    fn row(&self, launcher: &Launcher) -> Option<Row> {
        match self {
            Self::App(app) => Some(Row {
                title: app.name.clone(),
                subtitle: app.subtitle.clone(),
                icon: named_icon(&app.icon),
                accessory: String::new(),
                action: Action::Launch(app.id().into()),
                card: None,
            }),
            Self::Menu(menu) => Some(Row {
                title: menu.title.clone(),
                subtitle: menu.summary.clone(),
                icon: named_icon(&menu.icon),
                accessory: "Menu".into(),
                action: Action::OpenQuick(menu.name.clone()),
                card: None,
            }),
            Self::Script(script) => Some(script_row(script, true)),
            Self::Weather => launcher.weather_row(),
            Self::Calendar => Some(Row {
                title: "Calendar".into(),
                subtitle: calendar::today().format("%A, %B %-d, %Y").to_string(),
                icon: Icon::Name(calendar::ICON.into()),
                accessory: launcher.typed_prefix("calendar"),
                action: Action::OpenView(views::index("calendar").expect("calendar view")),
                card: None,
            }),
            Self::Reminders => Some(Row {
                title: "Reminders".into(),
                subtitle: "What is overdue and to come".into(),
                icon: Icon::Name("alarm-symbolic".into()),
                accessory: launcher.typed_prefix("reminders"),
                action: Action::OpenView(views::index("reminders").expect("reminders view")),
                card: None,
            }),
            Self::Emoji => Some(Row {
                title: "Emoji".into(),
                subtitle: "Copy an emoji by name".into(),
                icon: Icon::Glyph("😀".into()),
                accessory: launcher.typed_prefix("emoji"),
                action: Action::OpenView(views::index("emoji").expect("emoji view")),
                card: None,
            }),
            Self::Translate => Some(Row {
                title: "Translate".into(),
                subtitle: match translate::names(&launcher.languages.borrow()) {
                    names if names.is_empty() => "A text to another language".into(),
                    names => format!("To {names}"),
                },
                icon: Icon::Name(translate::ICON.into()),
                accessory: launcher.typed_prefix("translate"),
                action: Action::OpenView(views::index("translate").expect("translate view")),
                card: None,
            }),
            Self::Files => Some(Row {
                title: "Search Files".into(),
                subtitle: "Files and folders only".into(),
                icon: Icon::Name("system-search".into()),
                accessory: launcher.typed_prefix("files"),
                action: Action::OpenView(views::index("files").expect("files view")),
                card: None,
            }),
        }
    }
}

impl rank::Item for RootItem<'_> {
    fn name(&self) -> &str {
        match self {
            Self::App(app) => rank::Item::name(*app),
            Self::Menu(menu) => rank::Item::name(*menu),
            Self::Script(script) => rank::Item::name(*script),
            Self::Weather => "Weather",
            Self::Calendar => "Calendar",
            Self::Reminders => "Reminders",
            Self::Emoji => "Emoji",
            Self::Translate => "Translate",
            Self::Files => "Search Files",
        }
    }

    fn haystack(&self) -> &str {
        match self {
            Self::App(app) => rank::Item::haystack(*app),
            Self::Menu(menu) => rank::Item::haystack(*menu),
            Self::Script(script) => rank::Item::haystack(*script),
            Self::Weather => "forecast temperature rain",
            Self::Calendar => "date month today",
            Self::Reminders => "agenda notes planner todo",
            Self::Emoji => "emoticon smiley symbol picker",
            Self::Translate => "translation language dictionary",
            Self::Files => "find folders documents",
        }
    }
}

/// The forecast's rows: now, the next hours, the days.
fn forecast_rows(f: &Forecast) -> Vec<Row> {
    let unit = f.temp_unit();
    let row = |title: String, subtitle: String, icon: String, accessory: String| Row {
        title,
        subtitle,
        icon: Icon::Name(icon),
        accessory,
        action: Action::Nothing,
        card: None,
    };
    let now = clipboard::now();
    let mut rows = vec![row(
        format!(
            "{} {unit}, {}",
            weather::round(f.now.temp),
            weather::describe(f.now.code).to_lowercase()
        ),
        format!(
            "Feels {} {unit} · wind {} {} · humidity {} % · updated {}",
            weather::round(f.now.feels),
            f.now.wind.round(),
            f.wind_unit(),
            f.now.humidity.round(),
            match now - f.fetched {
                ..60 => "just now".into(),
                age => format!("{} ago", clipboard::age_short(age)),
            }
        ),
        weather::icon(f.now.code, f.now.day),
        f.place.name.clone(),
    )];
    rows.extend(f.hours.iter().map(|h| {
        row(
            format!("{} {unit}", weather::round(h.temp)),
            weather::describe(h.code).into(),
            weather::icon(h.code, h.day),
            h.time.clone(),
        )
    }));
    rows.extend(f.days.iter().map(|d| {
        row(
            format!(
                "{} – {} {unit}",
                weather::round(d.min),
                weather::round(d.max)
            ),
            weather::describe(d.code).into(),
            weather::icon(d.code, true),
            format!(
                "{} {}",
                weather::weekday(&d.date),
                d.date.get(8..).unwrap_or("")
            ),
        )
    }));
    rows
}

/// A row a list or live script printed.
fn list_row(script: &Script, row: &ScriptRow) -> Row {
    let icon = if row.icon.is_empty() {
        &script.icon
    } else {
        &row.icon
    };
    Row {
        title: row.label.clone(),
        subtitle: row.subtitle.clone(),
        icon: named_icon(icon),
        accessory: row
            .deadline
            .map(|end| {
                let seconds = (end - chrono::Utc::now().timestamp()).max(0);
                let minutes = format!("{:02}:{:02}", seconds / 60 % 60, seconds % 60);
                if seconds >= 3600 {
                    format!("{}:{minutes}", seconds / 3600)
                } else {
                    minutes
                }
            })
            .unwrap_or_default(),
        action: if row.deadline.is_some() {
            Action::Countdown(row.value.clone())
        } else {
            Action::Select(row.value.clone())
        },
        card: None,
    }
}
