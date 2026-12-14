//! The AI chat, in place of the search field and the list: a header, the
//! messages (a greeting while there are none) and the input at the bottom,
//! as in vicinae's Quick AI.

use gtk4::prelude::*;
use gtk4::{self as gtk, glib};
use rn::ai::Role;
use rn::markdown::{self, Block};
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
    /// The messages, oldest first.
    messages: RefCell<Vec<Message>>,
}

struct Message {
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    role: Role,
    root: gtk::Box,
    text: String,
    /// A reply's blocks as drawn: whether each is code, its box, its label.
    parts: Vec<(bool, gtk::Widget, gtk::Label)>,
}

impl Message {
    /// Draws a reply's Markdown again, keeping the blocks that stay.
    fn render(&mut self) {
        let mut blocks = markdown::blocks(&self.text);
        let waiting = blocks.is_empty();
        if waiting {
            blocks.push(Block::Text("Thinking…".into()));
        }
        for (i, block) in blocks.iter().enumerate() {
            let code = matches!(block, Block::Code { .. });
            if self.parts.get(i).is_some_and(|p| p.0 != code) {
                for (_, widget, _) in self.parts.drain(i..) {
                    self.root.remove(&widget);
                }
            }
            if self.parts.len() == i {
                let part = if code { code_part() } else { text_part() };
                self.root.append(&part.1);
                self.parts.push(part);
            }
            let label = &self.parts[i].2;
            match block {
                Block::Text(markup) => label.set_markup(markup),
                Block::Code { text, .. } => label.set_text(text),
            }
        }
        for (_, widget, _) in self.parts.drain(blocks.len()..) {
            self.root.remove(&widget);
        }
        if waiting {
            self.parts[0].2.add_css_class("pending");
        } else {
            self.parts[0].2.remove_css_class("pending");
        }
    }

    fn clear_parts(&mut self) {
        for (_, widget, _) in self.parts.drain(..) {
            self.root.remove(&widget);
        }
    }
}

fn message_label() -> gtk::Label {
    gtk::Label::builder()
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .selectable(true)
        .xalign(0.0)
        .build()
}

fn text_part() -> (bool, gtk::Widget, gtk::Label) {
    let label = message_label();
    label.add_css_class("message-assistant");
    (false, label.clone().upcast(), label)
}

/// A code block: monospace on its own background, scrolled sideways
/// instead of wrapped.
fn code_part() -> (bool, gtk::Widget, gtk::Label) {
    let label = gtk::Label::builder().selectable(true).xalign(0.0).build();
    label.add_css_class("code");
    let scroller = gtk::ScrolledWindow::builder()
        .vscrollbar_policy(gtk::PolicyType::Never)
        .propagate_natural_height(true)
        .child(&label)
        .build();
    scroller.add_css_class("code-block");
    (true, scroller.upcast(), label)
}

impl Chat {
    /// `rule` goes under the header: the loading line while a reply waits.
    pub fn new(rule: &impl IsA<gtk::Widget>) -> Self {
        let back = gtk::Button::builder()
            .child(&crate::icons::image(&["go-previous-symbolic"]))
            .css_classes(["image-button", "flat"])
            .build();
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
        root.set_vexpand(true);
        root.append(&header);
        root.append(rule);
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
        for message in self.messages.borrow_mut().drain(..) {
            self.list.remove(&message.root);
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
        let root = gtk::Box::new(gtk::Orientation::Vertical, 8);
        if role == Role::User {
            let label = message_label();
            label.add_css_class("message-user");
            label.set_halign(gtk::Align::End);
            label.set_max_width_chars(60);
            label.set_text(text);
            root.append(&label);
        }
        self.list.append(&root);
        let mut message = Message {
            #[cfg(any(debug_assertions, feature = "diagnostics"))]
            role,
            root,
            text: text.into(),
            parts: Vec::new(),
        };
        if role == Role::Assistant {
            message.render();
        }
        self.messages.borrow_mut().push(message);
        self.empty.set_visible(false);
        self.scroller.set_visible(true);
    }

    /// More text for the last reply; shown by the next `render_last`.
    pub fn append(&self, delta: &str) {
        if let Some(message) = self.messages.borrow_mut().last_mut() {
            message.text.push_str(delta);
        }
    }

    pub fn render_last(&self) {
        if let Some(message) = self.messages.borrow_mut().last_mut() {
            message.render();
        }
    }

    pub fn last_text(&self) -> String {
        self.messages
            .borrow()
            .last()
            .map(|message| message.text.clone())
            .unwrap_or_default()
    }

    /// The last reply failed: says why, below what came of it.
    pub fn fail(&self, error: &str) {
        self.render_last();
        if let Some(message) = self.messages.borrow_mut().last_mut() {
            if message.text.is_empty() {
                message.clear_parts();
            }
            let label = message_label();
            label.add_css_class("message-error");
            label.set_text(error);
            message.root.append(&label);
            if !message.text.is_empty() {
                message.text.push_str("\n\n");
            }
            message.text.push_str(error);
        }
    }

    /// The last reply ended: its text in full, or a note that there was none.
    pub fn finish(&self) {
        self.render_last();
        if let Some(message) = self.messages.borrow_mut().last_mut()
            && message.text.is_empty()
        {
            message.clear_parts();
            let label = message_label();
            label.set_text("(no reply)");
            message.root.append(&label);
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
    #[cfg(any(debug_assertions, feature = "diagnostics"))]
    pub fn texts(&self) -> Vec<[String; 3]> {
        self.messages
            .borrow()
            .iter()
            .map(|Message { role, text, .. }| {
                let role = match role {
                    Role::User => "user",
                    Role::Assistant => "assistant",
                };
                [text.clone(), role.into(), String::new()]
            })
            .collect()
    }
}
