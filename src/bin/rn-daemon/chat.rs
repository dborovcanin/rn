//! The AI chat, in place of the search field and the list: a header, the
//! messages (a greeting while there are none) and the input at the bottom,
//! as in vicinae's Quick AI.

use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use rn::ai::Role;
use std::cell::RefCell;

pub struct Chat {
    pub root: gtk::Box,
    pub back: gtk::Button,
    pub input: gtk::Entry,
    /// The model and the reasoning effort, right of the input; hidden
    /// until the backend lists its models.
    pub model_pick: gtk::DropDown,
    pub effort_pick: gtk::DropDown,
    greeting: gtk::Label,
    empty: gtk::Box,
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    /// Each message's label and text, oldest first.
    messages: RefCell<Vec<(Role, gtk::Label, String)>>,
}

impl Chat {
    pub fn new(height: i32) -> Self {
        let back = gtk::Button::from_icon_name("go-previous-symbolic");
        back.add_css_class("flat");
        let title = gtk::Label::new(Some("Quick AI"));
        title.add_css_class("chat-title");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.add_css_class("chat-header");
        header.append(&back);
        header.append(&title);

        let greeting = gtk::Label::new(None);
        greeting.add_css_class("greeting");
        let help = gtk::Label::new(Some("What can I help with?"));
        help.add_css_class("greeting-help");
        let empty = gtk::Box::new(gtk::Orientation::Vertical, 6);
        empty.set_valign(gtk::Align::Center);
        empty.set_vexpand(true);
        empty.append(&greeting);
        empty.append(&help);

        let list = gtk::Box::new(gtk::Orientation::Vertical, 12);
        list.add_css_class("messages");
        let scroller = gtk::ScrolledWindow::builder()
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .child(&list)
            .build();
        // New text keeps the end in view.
        scroller
            .vadjustment()
            .connect_upper_notify(|a| a.set_value(a.upper() - a.page_size()));

        let input = gtk::Entry::new();
        input.set_hexpand(true);
        input.set_placeholder_text(Some("Ask anything…"));
        let model_pick = gtk::DropDown::from_strings(&[]);
        let effort_pick = gtk::DropDown::from_strings(&[]);
        let bottom = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        bottom.add_css_class("chat-input");
        bottom.append(&input);
        for pick in [&model_pick, &effort_pick] {
            pick.set_valign(gtk::Align::Center);
            pick.set_visible(false);
            bottom.append(pick);
        }

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("chat");
        root.set_size_request(-1, height);
        root.append(&header);
        root.append(&empty);
        root.append(&scroller);
        root.append(&bottom);
        root.set_visible(false);
        let chat = Self {
            root,
            back,
            input,
            model_pick,
            effort_pick,
            greeting,
            empty,
            scroller,
            list,
            messages: RefCell::default(),
        };
        chat.clear();
        chat
    }

    /// No messages: the greeting for the time of day.
    pub fn clear(&self) {
        for (_, label, _) in self.messages.borrow_mut().drain(..) {
            self.list.remove(&label);
        }
        let hour = glib::DateTime::now_local().map_or(12, |t| t.hour());
        self.greeting.set_text(match hour {
            5..12 => "Good morning",
            12..18 => "Good afternoon",
            _ => "Good evening",
        });
        self.empty.set_visible(true);
        self.scroller.set_visible(false);
    }

    /// Adds a message; an empty reply shows an ellipsis until text comes.
    pub fn add(&self, role: Role, text: &str) {
        let label = gtk::Label::builder()
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .xalign(0.0)
            .build();
        label.add_css_class(match role {
            Role::User => "message-user",
            Role::Assistant => "message-assistant",
        });
        if role == Role::User {
            label.set_halign(gtk::Align::End);
            label.set_max_width_chars(60);
        }
        label.set_text(if text.is_empty() { "…" } else { text });
        self.list.append(&label);
        self.messages.borrow_mut().push((role, label, text.into()));
        self.empty.set_visible(false);
        self.scroller.set_visible(true);
    }

    /// More text for the last reply.
    pub fn append(&self, delta: &str) {
        if let Some((_, label, text)) = self.messages.borrow_mut().last_mut() {
            text.push_str(delta);
            label.set_text(text);
        }
    }

    /// The last reply failed: says why, below what came of it.
    pub fn fail(&self, error: &str) {
        if let Some((_, label, text)) = self.messages.borrow_mut().last_mut() {
            label.add_css_class("message-error");
            if !text.is_empty() {
                text.push_str("\n\n");
            }
            text.push_str(error);
            label.set_text(text);
        }
    }

    /// The last reply ended with no text at all.
    pub fn finish_empty(&self) {
        if let Some((_, label, text)) = self.messages.borrow().last()
            && text.is_empty()
        {
            label.set_text("(no reply)");
        }
    }

    /// Fills a picker with `names`, `selected` shown; hidden when empty.
    pub fn set_picks(pick: &gtk::DropDown, names: &[String], selected: usize) {
        let list = gtk::StringList::new(&names.iter().map(String::as_str).collect::<Vec<_>>());
        pick.set_model(Some(&list));
        pick.set_selected(selected as u32);
        pick.set_visible(!names.is_empty());
    }

    /// Each message as `[text, role]`, for `rn rows`.
    pub fn texts(&self) -> Vec<[String; 3]> {
        self.messages
            .borrow()
            .iter()
            .map(|(role, _, text)| {
                let role = match role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                [text.clone(), role.into(), String::new()]
            })
            .collect()
    }
}
