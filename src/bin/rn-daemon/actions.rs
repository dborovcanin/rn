//! The actions for the selected row: a panel over the results' lower right
//! corner, so nothing under it moves. Each action shows the keys that run it
//! without the panel; they work in it too.

use crate::rows::{Action, Icon, Row, RowList};
use gtk4::prelude::*;
use gtk4::{self as gtk, gdk, pango};
use std::rc::Rc;

const WIDTH: i32 = 380;
/// Between the panel and the window's edge, and the footer.
const MARGIN: i32 = 12;

pub struct Actions {
    pub root: gtk::Box,
    pub rows: Rc<RowList>,
    /// What the actions are for.
    title: gtk::Label,
}

impl Actions {
    /// `footer` is the height to stay above.
    pub fn new(footer: i32) -> Self {
        let title = gtk::Label::new(None);
        title.add_css_class("actions-title");
        title.set_xalign(0.0);
        title.set_single_line_mode(true);
        title.set_ellipsize(pango::EllipsizeMode::End);
        // Asks for no more than the panel's width, however long the text.
        title.set_max_width_chars(1);
        let rows = RowList::menu();
        rows.scroller
            .set_policy(gtk::PolicyType::Never, gtk::PolicyType::External);
        rows.scroller.set_propagate_natural_height(true);
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("actions");
        root.set_size_request(WIDTH, -1);
        root.set_halign(gtk::Align::End);
        root.set_valign(gtk::Align::End);
        root.set_margin_end(MARGIN);
        root.set_margin_bottom(footer + MARGIN);
        root.set_visible(false);
        root.append(&title);
        root.append(&rows.scroller);
        Self { root, rows, title }
    }

    /// Lists `choices` for `title`, in at most `height`.
    pub fn open(&self, title: &str, choices: Vec<Row>, height: i32) {
        self.title.set_text(title);
        self.rows.scroller.set_max_content_height(height.max(1));
        self.rows.set(choices, false);
        self.root.set_visible(true);
    }

    pub fn close(&self) {
        self.root.set_visible(false);
        self.rows.set(Vec::new(), false);
    }

    pub fn is_open(&self) -> bool {
        self.root.get_visible()
    }
}

/// An action's row; `keys` as `Ctrl+C`, or empty.
pub fn choice(title: &str, icon: Icon, keys: &str, action: Action) -> Row {
    Row {
        title: title.into(),
        subtitle: String::new(),
        icon,
        accessory: keys.into(),
        action,
        card: None,
    }
}

/// Whether Alt+Return lists more than what Return does.
pub fn has_actions(action: &Action) -> bool {
    match action {
        Action::Launch(_)
        | Action::OpenPath { .. }
        | Action::OpenUrl(_)
        | Action::Clip(_)
        | Action::Item { .. }
        | Action::Command => true,
        Action::Copy { alt, .. } => !alt.is_empty(),
        _ => false,
    }
}

/// The key pressed as `choice` writes it, for those an action can have.
pub fn keys(key: gdk::Key, state: gdk::ModifierType) -> Option<String> {
    let name = match key {
        gdk::Key::Return | gdk::Key::KP_Enter => "↵",
        gdk::Key::Delete | gdk::Key::KP_Delete => "Del",
        gdk::Key::space => "Space",
        gdk::Key::Tab => "Tab",
        gdk::Key::c | gdk::Key::C => "C",
        gdk::Key::p | gdk::Key::P => "P",
        _ => return None,
    };
    // With Alt it is the key that opened the panel, repeating.
    if state.contains(gdk::ModifierType::ALT_MASK) {
        return None;
    }
    let mut keys = String::new();
    for (mask, modifier) in [
        (gdk::ModifierType::CONTROL_MASK, "Ctrl+"),
        (gdk::ModifierType::SHIFT_MASK, "Shift+"),
    ] {
        if state.contains(mask) {
            keys.push_str(modifier);
        }
    }
    Some(keys + name)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pressed_keys_read_as_the_panel_shows_them() {
        let (ctrl, shift) = (
            gdk::ModifierType::CONTROL_MASK,
            gdk::ModifierType::SHIFT_MASK,
        );
        let none = gdk::ModifierType::empty();
        assert_eq!(keys(gdk::Key::Return, none).unwrap(), "↵");
        assert_eq!(keys(gdk::Key::c, ctrl).unwrap(), "Ctrl+C");
        assert_eq!(keys(gdk::Key::P, ctrl | shift).unwrap(), "Ctrl+Shift+P");
        assert_eq!(keys(gdk::Key::Return, gdk::ModifierType::ALT_MASK), None);
        assert_eq!(keys(gdk::Key::a, ctrl), None);
    }
}
