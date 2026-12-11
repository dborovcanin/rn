//! The rule under the search field, as in vicinae, and the loading bar that
//! slides along it while a file search runs. A fast search shows nothing:
//! the bar waits `SHOW_AFTER`, and once shown stays `MIN_SHOWN`, so it does
//! not flicker. With animations off it is a still line instead. The bar is
//! painted, not laid out, so moving it never shifts the rows below.

use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

const SHOW_AFTER: Duration = Duration::from_millis(100);
const MIN_SHOWN: Duration = Duration::from_millis(300);
/// One sweep from edge to edge.
const SWEEP: f64 = 1.1;
/// The moving part's share of the width.
const SHARE: f64 = 0.25;
pub const HEIGHT: i32 = 2;

/// Where the bar is drawn.
#[derive(Clone, Copy)]
enum Bar {
    Hidden,
    /// The whole width, not moving.
    Still,
    /// Its left edge, as a share of the width (from `-SHARE` to 1).
    At(f64),
}

pub struct Loader {
    pub root: gtk::DrawingArea,
    bar: Rc<Cell<Bar>>,
    animate: Cell<bool>,
    loading: Cell<bool>,
    shown_at: Cell<Option<Instant>>,
    wait: RefCell<Option<glib::SourceId>>,
    tick: RefCell<Option<gtk::TickCallbackId>>,
}

impl Loader {
    pub fn new() -> Rc<Self> {
        let bar = Rc::new(Cell::new(Bar::Hidden));
        let root = gtk::DrawingArea::new();
        root.add_css_class("rule");
        root.set_content_height(HEIGHT);
        let shown = bar.clone();
        // In the CSS `color`: the accent.
        root.set_draw_func(move |area, cr, width, height| {
            let width = f64::from(width);
            let (x, w) = match shown.get() {
                Bar::Hidden => return,
                Bar::Still => (0.0, width),
                Bar::At(at) => ((at * width).round(), (SHARE * width).round()),
            };
            let c = area.color();
            cr.set_source_rgba(
                c.red().into(),
                c.green().into(),
                c.blue().into(),
                c.alpha().into(),
            );
            cr.rectangle(x, 0.0, w, f64::from(height));
            let _ = cr.fill();
        });
        Rc::new(Self {
            root,
            bar,
            animate: Cell::new(true),
            loading: Cell::new(false),
            shown_at: Cell::new(None),
            wait: RefCell::default(),
            tick: RefCell::default(),
        })
    }

    pub fn set_animate(&self, animate: bool) {
        self.animate.set(animate);
    }

    pub fn set_loading(self: &Rc<Self>, loading: bool) {
        if loading == self.loading.get() {
            return;
        }
        self.loading.set(loading);
        if let Some(source) = self.wait.borrow_mut().take() {
            source.remove();
        }
        let (delay, then): (Duration, fn(&Self)) = match (loading, self.shown_at.get()) {
            // Shown still: it keeps sliding.
            (true, Some(_)) | (false, None) => return,
            (true, None) => (SHOW_AFTER, Self::show),
            (false, Some(at)) => (MIN_SHOWN.saturating_sub(at.elapsed()), Self::hide),
        };
        let weak = Rc::downgrade(self);
        let source = glib::timeout_add_local_once(delay, move || {
            if let Some(this) = weak.upgrade() {
                this.wait.borrow_mut().take();
                then(&this);
            }
        });
        *self.wait.borrow_mut() = Some(source);
    }

    fn show(&self) {
        self.shown_at.set(Some(Instant::now()));
        if !self.animate.get() {
            self.bar.set(Bar::Still);
            self.root.queue_draw();
            return;
        }
        let (bar, start) = (self.bar.clone(), Instant::now());
        let id = self.root.add_tick_callback(move |root, _| {
            let t = (start.elapsed().as_secs_f64() / SWEEP).fract();
            // Slow at the edges, quick in the middle.
            let eased = t * t * (3.0 - 2.0 * t);
            bar.set(Bar::At(-SHARE + (1.0 + SHARE) * eased));
            root.queue_draw();
            glib::ControlFlow::Continue
        });
        *self.tick.borrow_mut() = Some(id);
    }

    fn hide(&self) {
        self.shown_at.set(None);
        self.bar.set(Bar::Hidden);
        self.root.queue_draw();
        if let Some(id) = self.tick.borrow_mut().take() {
            id.remove();
        }
    }

    /// At once, for a hidden window.
    pub fn stop(&self) {
        self.loading.set(false);
        if let Some(source) = self.wait.borrow_mut().take() {
            source.remove();
        }
        self.hide();
    }
}
