//! Interactive parts that can be put on a page: form fields, buttons and links.

use crate::document::{PageIndex, PageText};
use crate::form::{FormField, FormFieldKind};
use crate::geometry::PageRect;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlAction {
    None,
    Page(PageIndex),
    Web(String),
    Print,
    ClearForm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ControlKind {
    Text {
        multiline: bool,
        /// One box per letter, this many.
        comb: Option<u32>,
    },
    CheckBox,
    Choice {
        options: Vec<String>,
    },
    Button {
        title: String,
        color: [u8; 3],
        action: ControlAction,
    },
    Link {
        action: ControlAction,
    },
    /// Made elsewhere, of a kind that can only be moved and removed.
    Other,
}

impl ControlKind {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Text { .. } => "Text Field",
            Self::CheckBox => "Checkbox",
            Self::Choice { .. } => "Choice",
            Self::Button { .. } => "Button",
            Self::Link { .. } => "Link",
            Self::Other => "Field",
        }
    }

    /// Its size when it is placed with a click.
    pub fn usual_size(&self) -> (f32, f32) {
        match self {
            Self::Text { .. } | Self::Choice { .. } | Self::Other => (180.0, 22.0),
            Self::CheckBox => (14.0, 14.0),
            Self::Button { .. } => (120.0, 30.0),
            Self::Link { .. } => (120.0, 18.0),
        }
    }

    pub fn is_field(&self) -> bool {
        !matches!(self, Self::Link { .. })
    }

    pub fn action(&self) -> Option<&ControlAction> {
        match self {
            Self::Button { action, .. } | Self::Link { action } => Some(action),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Control {
    pub kind: ControlKind,
    pub rect: PageRect,
    /// Of a field. The engine makes it differ from all others.
    pub name: String,
    pub required: bool,
}

/// A control that is on the page.
#[derive(Debug, Clone, PartialEq)]
pub struct PlacedControl {
    pub annot_index: u32,
    pub control: Control,
}

/// Smaller than this cannot be hit any more.
pub const MIN_CONTROL_SIDE: f32 = 8.0;

/// `rect` with one of its corners moved: 0 top left, then clockwise.
pub fn resized_control(rect: PageRect, corner: usize, to: (f32, f32), even: bool) -> PageRect {
    let (left, top) = (matches!(corner, 0 | 3), matches!(corner, 0 | 1));
    let fixed = (if left { rect.right() } else { rect.x }, if top { rect.bottom() } else { rect.y });
    let mut w = (if left { fixed.0 - to.0 } else { to.0 - fixed.0 }).max(MIN_CONTROL_SIDE);
    let mut h = (if top { fixed.1 - to.1 } else { to.1 - fixed.1 }).max(MIN_CONTROL_SIDE);
    if even {
        (w, h) = (w.max(h), w.max(h));
    }
    PageRect::new(if left { fixed.0 - w } else { fixed.0 }, if top { fixed.1 - h } else { fixed.1 }, w, h)
}

/// The address as a PDF needs it, if this is one: `oxie.dev` and `me@oxie.dev` are enough.
pub fn web_address(typed: &str) -> Option<String> {
    let typed = typed.trim();
    if typed.is_empty() || typed.contains(char::is_whitespace) || typed.contains(char::is_control) {
        return None;
    }
    let lower = typed.to_ascii_lowercase();
    for scheme in ["https://", "http://", "mailto:", "tel:"] {
        if let Some(rest) = lower.strip_prefix(scheme) {
            return (!rest.is_empty()).then(|| typed.to_string());
        }
    }
    // Any other scheme could run something.
    if typed.contains("://") {
        return None;
    }
    let host = typed.split(['/', '?', '#']).next().unwrap_or_default();
    let (user, host) = host.split_once('@').map_or((None, host), |(u, h)| (Some(u), h));
    if user == Some("") {
        return None;
    }
    let (name, port) = host.split_once(':').map_or((host, None), |(n, p)| (n, Some(p)));
    let is_host = name.split('.').count() >= 2 && name.split('.').all(|part| !part.is_empty());
    if !is_host || port.is_some_and(|p| p.parse::<u16>().is_err()) {
        return None;
    }
    Some(if user.is_some() { format!("mailto:{typed}") } else { format!("https://{typed}") })
}

/// The words printed before a field, or right above it, to name it after.
pub fn label_beside(text: &PageText, rect: PageRect) -> Option<String> {
    let middle = rect.y + rect.height * 0.5;
    let reach = rect.height.clamp(12.0, 24.0);
    let printed = |c: &&crate::document::TextChar| c.ch != '_' && !c.ch.is_control();
    let before = text.chars.iter().filter(printed).filter(|c| {
        c.rect.y - 2.0 <= middle.min(rect.y + reach) && c.rect.bottom() + 2.0 >= middle.min(rect.y + reach * 0.5)
            && c.rect.right() <= rect.x + 2.0
    });
    let above = text.chars.iter().filter(printed).filter(|c| {
        let gap = rect.y - c.rect.bottom();
        (-2.0..=reach).contains(&gap) && c.rect.right() > rect.x - 2.0 && c.rect.x < rect.right()
    });
    let mut before: Vec<_> = before.collect();
    before.sort_by(|a, b| a.rect.x.total_cmp(&b.rect.x));
    // Only the words next to it: a wide gap means another column.
    let mut start = before.len();
    let mut edge = rect.x;
    for (i, c) in before.iter().enumerate().rev() {
        let gap = if start == before.len() { 90.0 } else { c.font_size.max(8.0) * 1.6 };
        if edge - c.rect.right() > gap {
            break;
        }
        if !c.ch.is_whitespace() {
            start = i;
            edge = c.rect.x;
        }
    }
    let tidy = |letters: &[&crate::document::TextChar]| {
        let words: String = letters.iter().map(|c| c.ch).collect();
        let words = words.split_whitespace().collect::<Vec<_>>().join(" ");
        // The last label counts when a line has several.
        let words = words.trim_end_matches([':', '.', '*', ' ']);
        let words = words.rsplit(": ").next().unwrap_or_default();
        let short: String = words.chars().take(40).collect();
        let short = short.trim();
        short.chars().any(char::is_alphabetic).then(|| short.to_string())
    };
    tidy(&before[start..]).or_else(|| {
        let above: Vec<_> = above.collect();
        // The line nearest to it.
        let nearest = above.iter().map(|c| c.rect.bottom()).fold(f32::MIN, f32::max);
        let line: Vec<_> = above.into_iter().filter(|c| nearest - c.rect.bottom() < c.rect.height * 0.7).collect();
        tidy(&line)
    })
}

/// A real field for a blank that was found on the page.
pub fn control_for_blank(blank: &FormField, text: Option<&PageText>) -> Option<Control> {
    if blank.is_acro() || !blank.kind.current_text().trim().is_empty() {
        return None;
    }
    let kind = match &blank.kind {
        FormFieldKind::CheckBox { .. } | FormFieldKind::RadioButton { .. } => ControlKind::CheckBox,
        FormFieldKind::CombField { cell_rects, .. } => {
            ControlKind::Text { multiline: false, comb: u32::try_from(cell_rects.len()).ok().filter(|n| *n > 1) }
        }
        FormFieldKind::TextField { .. } | FormFieldKind::TableCell { .. } | FormFieldKind::BlankLine { .. } => {
            ControlKind::Text { multiline: blank.rect.height > 40.0, comb: None }
        }
        FormFieldKind::ComboBox { .. } | FormFieldKind::ListBox { .. } => return None,
    };
    let name = text.and_then(|t| label_beside(t, blank.rect)).unwrap_or_default();
    Some(Control { kind, rect: blank.rect, name, required: false })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::document::TextChar;

    #[test]
    fn addresses_are_completed_and_others_refused() {
        for (typed, meant) in [
            ("oxie.dev", Some("https://oxie.dev")),
            (" www.oxie.dev/a?b=c@d ", Some("https://www.oxie.dev/a?b=c@d")),
            ("http://localhost:8080", Some("http://localhost:8080")),
            ("oxie.dev:8080/x", Some("https://oxie.dev:8080/x")),
            ("me@oxie.dev", Some("mailto:me@oxie.dev")),
            ("tel:+31612345678", Some("tel:+31612345678")),
            ("javascript:alert(1)", None),
            ("file:///etc/passwd", None),
            ("hello", None),
            ("two words.nl", None),
            ("https://", None),
            ("@oxie.dev", None),
            ("", None),
        ] {
            assert_eq!(web_address(typed).as_deref(), meant, "{typed}");
        }
    }

    #[test]
    fn corners_move_and_never_cross() {
        let r = PageRect::new(100.0, 100.0, 50.0, 20.0);
        assert_eq!(resized_control(r, 2, (170.0, 130.0), false), PageRect::new(100.0, 100.0, 70.0, 30.0));
        assert_eq!(resized_control(r, 0, (90.0, 95.0), false), PageRect::new(90.0, 95.0, 60.0, 25.0));
        assert_eq!(resized_control(r, 0, (900.0, 900.0), false), PageRect::new(142.0, 112.0, 8.0, 8.0));
        assert_eq!(resized_control(r, 1, (170.0, 110.0), true), PageRect::new(100.0, 50.0, 70.0, 70.0));
    }

    fn line(text: &mut Vec<TextChar>, words: &str, x: f32, y: f32) {
        for (i, ch) in words.chars().enumerate() {
            let rect = PageRect::new(x + i as f32 * 6.0, y, 6.0, 10.0);
            text.push(TextChar {
                ch,
                rect,
                font_size: 10.0,
                font_weight: 400,
                is_hyphen: false,
                is_generated: false,
            });
        }
    }

    #[test]
    fn fields_are_named_after_the_words_beside_them() {
        let mut text = Vec::new();
        line(&mut text, "Other column", 40.0, 100.0);
        line(&mut text, "Full name:", 200.0, 100.0);
        line(&mut text, "Address", 200.0, 140.0);
        line(&mut text, "____________", 270.0, 100.0);
        let text = PageText::from_chars(text);
        let beside = label_beside(&text, PageRect::new(270.0, 96.0, 120.0, 18.0));
        assert_eq!(beside.as_deref(), Some("Full name"));
        let below = label_beside(&text, PageRect::new(200.0, 154.0, 200.0, 20.0));
        assert_eq!(below.as_deref(), Some("Address"));
        assert_eq!(label_beside(&text, PageRect::new(200.0, 400.0, 200.0, 20.0)), None);
    }
}
