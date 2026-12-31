//! `$XDG_CONFIG_HOME/rn/theme.toml`: the window's colours, font, frame and
//! icons. Every key has a default, so the file holds only what differs; the
//! dotfiles write it from their own theme. The daemon turns it into the
//! stylesheet at start and on `rn reload`.

use serde::Deserialize;

#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Theme {
    pub colors: Colors,
    pub font: Font,
    pub window: Window,
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Colors {
    pub background: Color,
    pub foreground: Color,
    /// The frame around the window.
    pub border: Color,
    /// The view's chip, and the tint of the row under the cursor.
    pub accent: Color,
    /// Text on the accent.
    pub accent_foreground: Color,
    /// Matched characters in the clipboard list and preview.
    pub clipboard_match: Color,
    /// Errors, and the button that goes ahead in a warning.
    pub danger: Color,
}

impl Default for Colors {
    fn default() -> Self {
        Self {
            background: Color(0x1e1e2e),
            foreground: Color(0xcdd6f4),
            border: Color(0x89b4fa),
            accent: Color(0x89b4fa),
            accent_foreground: Color(0x1e1e2e),
            clipboard_match: Color(0xff6b6b),
            danger: Color(0xf38ba8),
        }
    }
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Font {
    pub family: String,
    /// Points, for a row's title; the rest of the text is sized from it.
    pub size: f32,
}

impl Font {
    /// How much larger than the default 12 pt text is drawn.
    pub fn scale(&self) -> f32 {
        self.size.clamp(4.0, 72.0) / 12.0
    }
}

impl Default for Font {
    fn default() -> Self {
        Self {
            family: "JetBrainsMonoNL NF".into(),
            size: 12.0,
        }
    }
}

#[derive(Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Window {
    /// Of the background, 0 to 1; the text stays opaque.
    pub opacity: f32,
    /// Pixels.
    pub border_width: u32,
    /// The window's corners, in pixels.
    pub radius: u32,
    /// A row's corners, in pixels.
    pub radius_item: u32,
    pub icon_theme: String,
}

impl Default for Window {
    fn default() -> Self {
        Self {
            opacity: 1.0,
            border_width: 3,
            radius: 16,
            radius_item: 10,
            icon_theme: "Papirus-Dark".into(),
        }
    }
}

/// `#rrggbb`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Color(pub u32);

impl Color {
    pub fn hex(self) -> String {
        format!("#{:06x}", self.0)
    }

    fn alpha(self, a: f32) -> String {
        let (r, g, b) = (self.0 >> 16, (self.0 >> 8) & 0xff, self.0 & 0xff);
        format!("rgba({r}, {g}, {b}, {a:.2})")
    }
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        text.strip_prefix('#')
            .filter(|h| h.len() == 6)
            .and_then(|h| u32::from_str_radix(h, 16).ok())
            .map(Color)
            .ok_or_else(|| serde::de::Error::custom(format!("{text:?} is not a #rrggbb colour")))
    }
}

impl Theme {
    /// The stylesheet for the window. Every node the window draws is styled
    /// here, since the user's own GTK stylesheet colours entries, lists, rows
    /// and selections for ordinary apps.
    pub fn css(&self) -> String {
        let Colors {
            background,
            foreground: fg,
            border,
            accent,
            accent_foreground,
            danger,
            ..
        } = self.colors;
        let w = &self.window;
        let bg = background.alpha(w.opacity.clamp(0.0, 1.0));
        let (fg_hex, border, accent_hex, on_accent) = (
            fg.hex(),
            border.hex(),
            accent.hex(),
            accent_foreground.hex(),
        );
        let family = self.font.family.replace(['"', '\\'], "");
        // Sizes as they were drawn at 12 pt, scaled to the theme's size.
        let pt = |at12: f32| format!("{:.1}pt", at12 * self.font.scale());
        // Small text in whole pixels: at 13.33 px (10 pt) the tops of round
        // digits fall between rows and look cut, in the clock and the
        // model picker alike.
        let px = |at12: f32| format!("{:.0}px", at12 * self.font.scale() * 96.0 / 72.0);
        // Preview text likewise: at 14.67 px (11 pt) its bottom edge is a
        // faint half row and the line looks cut.
        let (small, preview) = (px(10.0), px(11.0));
        // Half the empty subtitle's line and the space above it.
        let single = format!("{:.0}px", 10.0 * self.font.scale());
        let (base, entry, value, arrow) = (pt(12.0), pt(15.0), pt(17.0), pt(13.0));
        let (bw, radius, item) = (w.border_width, w.radius, w.radius_item);
        let hover = accent.alpha(0.10);
        let selected = accent.alpha(0.25);
        let (thumb, thumb_hover, thumb_held) = (fg.alpha(0.20), fg.alpha(0.35), fg.alpha(0.50));
        format!(
            r#"
window.rn {{ background: transparent; }}
.frame {{
  background: {bg}; color: {fg_hex};
  border: {bw}px solid {border}; border-radius: {radius}px; padding: 10px;
  font-family: "{family}"; font-size: {base};
}}
.frame scrollbar, .frame scrollbar trough {{
  background: transparent; border: none; box-shadow: none;
}}
.frame scrollbar slider {{
  background: {thumb}; border: none; border-radius: 999px;
  min-width: 4px; min-height: 24px; margin: 2px;
}}
.frame scrollbar:hover slider {{ background: {thumb_hover}; min-width: 6px; }}
.frame scrollbar slider:active {{ background: {thumb_held}; }}
.bar entry, .bar entry > text {{
  background: transparent; border: none; box-shadow: none; outline: none;
  color: inherit;
}}
.bar entry {{ font-size: {entry}; min-height: 36px; padding: 4px 8px; }}
.bar entry > text > placeholder {{ color: {placeholder}; }}
.bar .suggestion {{ font-size: {entry}; color: {placeholder}; }}
.bar entry selection {{ background: {entry_selection}; color: inherit; }}
.bar entry.arg {{
  background: {pill}; border-radius: {item}px;
  font-size: {base}; min-height: 28px; margin: 4px 0;
}}
.bar .folder-pill {{
  background: {pill}; border-radius: 999px;
  font-size: {base}; padding: 6px 12px;
}}
.chip {{
  background: {accent_hex}; color: {on_accent}; border-radius: 8px;
  padding: 2px 10px; font-weight: bold;
}}
.search-pill {{ background: {pill}; border-radius: 8px; padding: 2px 10px; }}
.rule {{ min-width: 20px; margin: 6px -10px 0 -10px; box-shadow: inset 0 -1px {line}; }}
.rule {{ color: {accent_hex}; }}
.body {{ margin-top: 8px; }}
scrolledwindow {{ background: transparent; color: inherit; }}
list.rows {{ background: transparent; color: inherit; }}
.single .title {{ transform: translateY({single}); }}
list.rows > row {{
  background: transparent; color: inherit;
  border-radius: {item}px; padding: 6px 10px;
}}
list.rows > row:hover {{ background: {hover}; }}
list.rows > row.selected {{ background: {selected}; }}
.section, .card-heading {{ color: {accent_hex}; font-size: {small}; font-weight: bold; }}
.section {{ padding: 2px 10px 6px 10px; }}
.section.later {{ padding-top: 12px; }}
.subtitle {{ opacity: 0.6; font-size: {small}; }}
list.rows > row.card, list.rows > row.card:hover, list.rows > row.card.selected {{
  background: transparent; padding: 2px 0 8px 0;
}}
.card-heading {{ margin-left: 10px; }}
.calc {{
  background: {card}; border-radius: {card_radius}px;
  min-height: 108px; padding: 12px;
}}
list.rows > row.card:hover .calc {{ background: {hover}; }}
list.rows > row.card.selected .calc {{ background: {selected}; }}
.card-value {{ font-size: {value}; }}
.card-arrow {{ opacity: 0.6; font-size: {arrow}; }}
.calc separator {{ background: {rule}; min-width: 1px; }}
.pill {{
  background: {pill}; border-radius: 6px;
  padding: 1px 8px; font-size: {small}; opacity: 0.8;
}}
.accessory {{ opacity: 0.6; font-size: {small}; margin-left: 8px; }}
.countdown .title, .countdown .accessory {{ color: {accent_hex}; font-weight: 600; }}
.countdown .accessory {{ opacity: 1; font-feature-settings: "tnum"; }}
.glyph {{ font-size: 24px; }}
.accessory .pinned-star {{ transform: translateY(-2px); }}
.preview {{ margin-left: 12px; padding-left: 12px; border-left: 1px solid {line}; }}
.preview separator {{ background: {line}; min-height: 1px; }}
textview, textview text {{ background: transparent; color: inherit; }}
.preview-text {{ font-size: {preview}; }}
.details {{ font-size: {small}; }}
.calendar-panel {{ padding: 2px 10px; }}
.calendar-panel button {{
  background: transparent; color: inherit; box-shadow: none;
  border: 1px solid transparent; border-radius: {item}px; padding: 0;
}}
.calendar-panel button:hover {{ background: {hover}; }}
.calendar-panel separator {{ background: {line}; min-height: 1px; }}
.calendar-selection .calculated {{ color: {accent_hex}; font-weight: 600; }}
.calendar-panel .calendar-today-button {{
  border-color: {line}; min-height: 1.65em; padding: 0 0.65em;
}}
.calendar-header {{ min-height: 1.9em; }}
.calendar-header .calendar-new {{
  min-width: 1.7em; min-height: 1.7em; border-radius: 4px;
  background: {accent_soft}; border-color: {accent_line}; color: {accent_hex};
}}
.calendar-header .calendar-new:hover {{ background: {accent_line}; }}
.calendar-header .calendar-new label {{ font-size: 1.3em; }}
.calendar-heading {{ font-size: {entry}; font-weight: 600; }}
.calendar-weekday {{ opacity: 0.6; font-size: {small}; }}
.calendar-panel .calendar-day {{ min-width: 2.1em; min-height: 2.1em; }}
.calendar-compact .calendar-panel {{ padding-top: 0; padding-bottom: 0; }}
.calendar-compact .calendar-panel .calendar-today-button {{ min-height: 1.35em; }}
.calendar-compact .calendar-header {{ min-height: 0; }}
.calendar-compact .calendar-header .calendar-new {{ min-width: 1.4em; min-height: 1.4em; }}
.calendar-compact .calendar-panel .calendar-day {{ min-width: 1.6em; min-height: 1.6em; }}
.calendar-beside:not(.calendar-large) .calendar-heading {{ font-size: 1em; }}
.calendar-medium .calendar-panel .calendar-day {{ min-height: 2.6em; min-width: 2.4em; }}
.calendar-large .calendar-selection {{ margin-top: 4px; }}
.calendar-large .calendar-selected-date {{ font-size: {entry}; }}
.calendar-large .calendar-panel .calendar-day {{ min-width: 3em; min-height: 3em; }}
.calendar-large .calendar-day label {{ font-size: {entry}; }}
.calendar-day.other-month {{ opacity: 0.38; }}
.calendar-panel .calendar-day.today {{ border-color: {accent_hex}; }}
.calendar-panel .calendar-day.selected {{
  background: {accent_hex}; color: {on_accent}; font-weight: 600;
}}
.calendar-panel .calendar-day.planned {{
  background-image: radial-gradient(circle, {accent_hex} 2px, transparent 2.6px);
  background-size: 6px 6px; background-position: 50% 90%; background-repeat: no-repeat;
}}
.calendar-panel .calendar-day.planned.selected {{
  background-image: radial-gradient(circle, {on_accent} 2px, transparent 2.6px);
}}
.calendar-beside {{ border-right: 1px solid {line}; margin-right: 10px; }}
.item-details {{ padding: 2px 10px 6px; }}
.item-details separator {{ background: {line}; min-height: 1px; }}
.item-when {{ caret-color: {accent_hex}; color: {accent_hex}; }}
.item-find {{
  background: {hover}; border-radius: 4px; padding: 1px 6px;
  caret-color: {accent_hex}; font-size: {small};
}}
.item-find > placeholder {{ color: {placeholder}; }}
.item-found {{ opacity: 0.7; padding: 0 4px; font-size: {small}; }}
.item-details button {{
  min-width: 1.9em; min-height: 1.6em; padding: 0; opacity: 0.7;
  background: none; border: none; box-shadow: none; color: inherit; font-size: {small};
}}
.item-details button:hover {{ background: {hover}; opacity: 1; }}
.item-details textview {{ caret-color: {accent_hex}; }}
.item > image {{ margin-top: 2px; }}
.item .subtitle {{ margin-left: -30px; min-width: 30px; }}
.item .accessory {{ margin-top: 0.3em; min-width: 52px; }}
.row-tools button {{
  background: transparent; border: none; box-shadow: none; color: inherit;
  min-width: 26px; min-height: 24px; padding: 0; border-radius: {item}px; opacity: 0.8;
}}
.row-tools button:hover {{ background: {hover}; color: {accent_hex}; opacity: 1; }}
.row-tools button.delete:hover {{ color: {danger_hex}; }}
.rows-empty {{ opacity: 0.6; padding: 24px 12px; }}
.footer {{
  margin: 8px -10px -10px -10px; padding: 6px 14px;
  border-top: 1px solid {line}; background: {footer}; font-size: {small};
}}
.footer .clock, .footer .weather, .footer .date, .footer .status, .footer .hint-label {{ opacity: 0.6; }}
.footer .hint-main, .footer .hint-label {{ margin-right: 6px; }}
.keycap {{
  background: {pill}; border-radius: 4px; padding: 0 6px; margin-left: 3px;
  min-width: 10px;
}}
.footer separator.footer-divider {{
  background: {footer_divider}; border: none; box-shadow: none;
  min-width: 1px; min-height: 14px;
}}
.footer separator.hint-bar {{ margin: 0 10px; }}
.ask-ai {{ opacity: 0.6; font-size: {small}; margin-right: 4px; }}
.ask-ai label {{ margin-left: 6px; }}
.chat button.flat {{ background: transparent; color: inherit; border: none; box-shadow: none; }}
.chat-header {{ margin: 0 -10px; padding: 0 10px; }}
.chat-title {{ font-weight: bold; }}
.greeting {{ font-size: {value}; font-weight: bold; }}
.greeting-help {{ opacity: 0.6; }}
.messages {{ padding: 12px 6px; }}
.message-user {{ background: {pill}; border-radius: {card_radius}px; padding: 6px 10px; }}
.message-error {{ color: {danger_hex}; }}
@keyframes pulse {{ from {{ opacity: 0.3; }} to {{ opacity: 0.9; }} }}
.pending {{ animation: pulse 0.9s ease-in-out infinite alternate; }}
.code-block {{ background: {card}; border-radius: {item}px; }}
.code-block label.code {{ font-family: monospace; font-size: {preview}; padding: 8px 10px; }}
.chat-input {{
  background: {card}; border: 1px solid {line}; border-radius: {card_radius}px;
  padding: 4px 6px; margin-top: 6px;
}}
.chat-input entry, .chat-input entry > text {{
  background: transparent; border: none; box-shadow: none; outline: none; color: inherit;
  min-height: 32px;
}}
.chat-input entry > text > placeholder {{ color: {placeholder}; }}
.chat-input dropdown > button {{
  background: transparent; border: none; box-shadow: none; color: inherit;
  padding: 2px 8px; border-radius: {item}px; font-size: {small};
}}
.chat-input dropdown > button:hover, .chat-input dropdown > button:focus {{ background: {hover}; }}
.frame popover > contents {{
  font-family: "{family}"; font-size: {small};
  background: {solid}; color: {fg_hex}; border: 1px solid {line};
  border-radius: {item}px; padding: 4px;
}}
.frame popover listview {{ background: transparent; color: inherit; }}
.frame popover listview > row {{ border-radius: {item}px; padding: 4px 8px; }}
.frame popover listview > row:hover {{ background: {hover}; }}
.frame popover listview > row:selected {{ background: {selected}; color: inherit; }}
.frame popover.date-wheel > contents {{ font-size: 1em; }}
.frame popover.date-wheel button {{
  background: transparent; border: none; box-shadow: none; outline: none; color: inherit;
  border-radius: {item}px; min-height: 0; padding: 4px 10px; opacity: 0.55;
}}
.frame popover.date-wheel button:hover {{ background: {hover}; opacity: 1; }}
.frame popover.date-wheel button.selected {{ color: {accent_hex}; font-weight: 600; opacity: 1; }}
.chat-input entry selection, .messages label selection {{ background: {entry_selection}; }}
@keyframes appear {{ from {{ opacity: 0; }} to {{ opacity: 1; }} }}
.dialog-shade {{
  background: {shade}; margin: {bw}px; border-radius: {inner_radius}px;
  animation: appear 120ms ease-out;
}}
.actions {{
  background: {solid}; color: {fg_hex}; font-family: "{family}"; font-size: {base};
  border: 1px solid {line}; border-radius: {card_radius}px; padding: 6px;
  box-shadow: 0 4px 16px rgba(0, 0, 0, 0.35);
}}
.actions-title {{ opacity: 0.6; font-size: {small}; padding: 4px 10px 6px 10px; }}
.actions .keys {{ font-size: {small}; opacity: 0.8; }}
.actions row.danger {{ color: {danger_hex}; }}
.dialog {{
  background: {solid}; color: {fg_hex}; font-family: "{family}"; font-size: {base};
  border: 1px solid {danger_line}; border-radius: {radius}px; padding: 24px;
  box-shadow: 0 8px 28px rgba(0, 0, 0, 0.45);
}}
.dialog-icon {{ background: {danger_soft}; border-radius: 999px; padding: 14px; }}
.dialog-title {{ font-size: {entry}; font-weight: bold; margin-top: 16px; }}
.dialog-text {{ opacity: 0.6; font-size: {small}; margin-top: 6px; }}
.dialog button {{
  background: {pill}; color: inherit; box-shadow: none; outline: none;
  border: 2px solid transparent; border-radius: {item}px;
  min-height: 36px; padding: 0 12px; margin-top: 22px;
}}
.dialog button:hover {{ background: {line}; }}
.dialog button.selected {{ border-color: {accent_hex}; font-weight: bold; }}
.dialog button.dialog-run {{ background: {danger_soft}; color: {danger_hex}; }}
.dialog button.dialog-run:hover {{ background: {danger_line}; }}
.dialog button.dialog-run.selected {{
  background: {danger_hex}; color: {solid}; border-color: {danger_hex};
}}
"#,
            placeholder = fg.alpha(0.5),
            danger_hex = danger.hex(),
            danger_soft = danger.alpha(0.15),
            accent_soft = accent.alpha(0.15),
            accent_line = accent.alpha(0.35),
            danger_line = danger.alpha(0.35),
            shade = background.alpha(0.70),
            inner_radius = radius.saturating_sub(bw),
            solid = background.hex(),
            entry_selection = accent.alpha(0.4),
            card = fg.alpha(0.05),
            card_radius = item + 2,
            rule = fg.alpha(0.25),
            pill = fg.alpha(0.10),
            line = fg.alpha(0.12),
            footer = fg.alpha(0.03),
            footer_divider = fg.alpha(0.50),
        )
    }
}

/// The theme file, or the defaults when it is missing; a file that does not
/// parse is reported and the defaults are used.
pub fn load() -> Theme {
    let path = crate::dirs::config().join("theme.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).unwrap_or_else(|error| {
            eprintln!("rn: {}: {error}; using the default theme", path.display());
            Theme::default()
        }),
        Err(_) => Theme::default(),
    }
}

pub fn parse(text: &str) -> Result<Theme, String> {
    toml::from_str(text).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_file_is_the_default_theme() {
        assert_eq!(parse("").unwrap(), Theme::default());
    }

    #[test]
    fn keys_given_replace_the_defaults() {
        let theme = parse(
            "[colors]\nbackground = \"#2E3440\"\nclipboard_match = \"#FF0022\"\n[font]\nsize = 14\n\
             [window]\nopacity = 0.9\nicon_theme = \"Papirus-Light\"\n",
        )
        .unwrap();
        assert_eq!(theme.colors.background, Color(0x2e3440));
        assert_eq!(theme.colors.clipboard_match, Color(0xff0022));
        assert_eq!(theme.colors.foreground, Colors::default().foreground);
        assert_eq!(theme.font.size, 14.0);
        assert_eq!(theme.window.icon_theme, "Papirus-Light");
        let css = theme.css();
        assert!(css.contains("background: rgba(46, 52, 64, 0.90)"), "{css}");
        assert!(css.contains("font-size: 14.0pt"), "{css}");
        assert!(css.contains("font-size: 17.5pt"), "{css}");
    }

    #[test]
    fn bad_colours_and_unknown_keys_are_refused() {
        for text in [
            "[colors]\naccent = \"blue\"",
            "[colors]\naccent = \"#12345\"",
            "[colors]\naccent = \"#12345g\"",
            "[colours]\naccent = \"#123456\"",
            "[window]\nrounding = 3",
        ] {
            assert!(parse(text).is_err(), "{text}");
        }
    }

    #[test]
    fn a_font_name_cannot_break_out_of_its_quotes() {
        let theme = parse("[font]\nfamily = 'Evil\"; } * { color: red; '").unwrap();
        assert!(
            theme
                .css()
                .contains("font-family: \"Evil; } * { color: red; \";")
        );
    }

    #[test]
    fn the_default_css_parses_in_gtk_terms() {
        // Balanced braces and no stray format placeholders.
        let css = Theme::default().css();
        assert_eq!(css.matches('{').count(), css.matches('}').count());
        assert!(!css.contains("{{") && !css.contains("}}"));
    }
}
