//! The buttons to edit and delete the planner item under the mouse, in place of
//! its time. There is one pair for the whole list, made when it first has an
//! item.

use super::{Action, RowList};
use crate::icons;
use gtk4::prelude::*;
use gtk4::{self as gtk, accessible, gdk};
use std::cell::Cell;
use std::rc::{Rc, Weak};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tool {
    Edit,
    Delete,
}

pub type OnTool = Box<dyn Fn(Tool, usize)>;

pub struct Tools {
    overlay: gtk::Overlay,
    buttons: gtk::Box,
    hovered: Cell<Option<usize>>,
    /// The row they are over.
    row: Cell<Option<usize>>,
}

impl Tools {
    fn new(list: &Weak<RowList>) -> Self {
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 4);
        buttons.add_css_class("row-tools");
        for (tool, icon, name) in [
            (Tool::Edit, "document-edit-symbolic", "Edit (Tab)"),
            (Tool::Delete, "user-trash-symbolic", "Delete (Del)"),
        ] {
            let icon = icons::image(&[icon]);
            icon.set_pixel_size(16);
            let button = gtk::Button::builder().child(&icon).build();
            button.set_focusable(false);
            button.set_tooltip_text(Some(name));
            button.update_property(&[accessible::Property::Label(name)]);
            if tool == Tool::Delete {
                button.add_css_class("delete");
            }
            let list = list.clone();
            button.connect_clicked(move |_| {
                let Some(list) = list.upgrade() else { return };
                let row = list.tools.get().and_then(|tools| tools.row.get());
                if let (Some((_, clicked)), Some(row)) = (list.on_tool.get(), row) {
                    clicked(tool, row);
                }
            });
            buttons.append(&button);
        }
        let overlay = gtk::Overlay::new();
        overlay.add_overlay(&buttons);
        let of = list.clone();
        overlay.connect_get_child_position(move |_, buttons| of.upgrade()?.place(buttons));
        let motion = gtk::EventControllerMotion::new();
        let of = list.clone();
        let hover = move |at: Option<f64>| {
            let Some(list) = of.upgrade() else { return };
            let row = at.and_then(|y| list.list.row_at_y(y as i32));
            let row = row.map(|row| row.index().max(0) as usize);
            let before = list.tools.get().map(|tools| tools.hovered.replace(row));
            if before != Some(row) {
                list.show_tools();
            }
        };
        let hover = Rc::new(hover);
        let leave = hover.clone();
        motion.connect_motion(move |_, _, y| hover(Some(y)));
        motion.connect_leave(move |_| leave(None));
        overlay.add_controller(motion);
        Self {
            overlay,
            buttons,
            hovered: Cell::new(None),
            row: Cell::new(None),
        }
    }
}

impl RowList {
    /// `clicked(tool, row)` on a button of a planner item.
    pub fn connect_tools(self: &Rc<Self>, clicked: impl Fn(Tool, usize) + 'static) {
        let _ = self.on_tool.set((Rc::downgrade(self), Box::new(clicked)));
    }

    /// The keyboard is used, not the mouse.
    pub(super) fn end_hover(&self) {
        if let Some(tools) = self.tools.get() {
            tools.hovered.set(None);
        }
    }

    /// Has the buttons over the row they are for now.
    pub(super) fn show_tools(&self) {
        let Some((me, _)) = self.on_tool.get() else {
            return;
        };
        let rows = self.rows.borrow();
        let is_item = |i: &usize| matches!(rows.get(*i), Some(row) if matches!(row.action, Action::Item { .. }));
        if self.tools.get().is_none() {
            // What is typed can come before the items.
            if !rows.len().checked_sub(1).is_some_and(|last| is_item(&last)) {
                return;
            }
            let tools = Tools::new(me);
            self.scroller.set_child(gtk::Widget::NONE);
            if let Some(parent) = self.list.parent().and_downcast::<gtk::Viewport>() {
                parent.set_child(gtk::Widget::NONE);
            }
            tools.overlay.set_child(Some(&self.list));
            self.scroller.set_child(Some(&tools.overlay));
            let _ = self.tools.set(tools);
        }
        let Some(tools) = self.tools.get() else {
            return;
        };
        let row = tools.hovered.get().filter(is_item);
        let slots = self.slots.borrow();
        let slot = |row: Option<usize>| slots.get(row?);
        if let Some(before) = slot(tools.row.replace(row)) {
            before.accessory.set_opacity(1.0);
        }
        if let Some(slot) = slot(row) {
            slot.accessory.set_opacity(0.0);
        }
        tools.buttons.set_visible(row.is_some());
        if row.is_some() {
            tools.overlay.queue_allocate();
        }
    }

    /// Where the `buttons` go: at the end of the row, level with the title.
    fn place(&self, buttons: &gtk::Widget) -> Option<gdk::Rectangle> {
        let slots = self.slots.borrow();
        let slot = slots.get(self.tools.get()?.row.get()?)?;
        let row = slot.row.compute_bounds(&self.list)?;
        let (_, size) = buttons.preferred_size();
        let end = row.x() + row.width() - 6.0;
        let icon = slot.icon.compute_bounds(&self.list)?;
        let top = icon.y() + (icon.height() - size.height() as f32) / 2.0;
        let left = end as i32 - size.width();
        Some(gdk::Rectangle::new(
            left,
            top as i32,
            size.width(),
            size.height(),
        ))
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::super::{Icon, Row};
    use super::*;

    /// Called by the test of the rows, on the one thread that may use GTK.
    pub fn the_buttons_are_for_the_item_under_the_mouse() {
        let row = |action| Row {
            title: "x".into(),
            subtitle: String::new(),
            icon: Icon::Glyph("x".into()),
            accessory: String::new(),
            action,
            card: None,
        };
        let day = chrono::NaiveDate::default();
        let item = |id| {
            row(Action::Item {
                id,
                day,
                done: false,
            })
        };
        let list = RowList::new();
        let clicked = Rc::new(Cell::new(None));
        let seen = clicked.clone();
        list.connect_tools(move |tool, i| seen.set(Some((tool, i))));
        list.set(vec![row(Action::Nothing)], false);
        assert!(list.tools.get().is_none());

        list.set(vec![row(Action::Nothing), item(1), item(2)], false);
        let tools = list.tools.get().unwrap();
        let shown = || {
            tools
                .buttons
                .get_visible()
                .then(|| tools.row.get().unwrap())
        };
        assert_eq!(shown(), None);
        let times = || {
            let slots = list.slots.borrow();
            [1, 2].map(|i| slots[i].accessory.opacity())
        };
        let hover = |row| {
            tools.hovered.set(Some(row));
            list.show_tools();
        };
        hover(0);
        assert_eq!(shown(), None);
        hover(1);
        assert_eq!((shown(), times()), (Some(1), [0.0, 1.0]));
        hover(2);
        assert_eq!((shown(), times()), (Some(2), [1.0, 0.0]));
        let delete = tools.buttons.last_child().and_downcast::<gtk::Button>();
        delete.unwrap().emit_clicked();
        assert_eq!(clicked.get(), Some((Tool::Delete, 2)));
        // The keyboard brings the time back.
        list.step(1);
        assert_eq!((shown(), times()), (None, [1.0, 1.0]));
        hover(2);
        list.set(vec![row(Action::Nothing)], false);
        assert_eq!((shown(), times()), (None, [1.0, 1.0]));
    }
}
