//! The keyboard layer: which key does what, and the decisions behind it as plain functions, so they are tested
//! without a window. The window code (`app.rs`, the pages) only carries the decisions out.

use std::time::{Duration, Instant};

use gpui_kit::*;

use crate::app::Page;

actions!(
    hypertask_keys,
    [
        GoPage1, GoPage2, GoPage3, GoPage4, GoPage5, GoPage6, GoPage7, GoPage8, GoPage9, NextPage, PrevPage,
        FocusSearch, Back, OpenPalette,
    ]
);

/// The key context of the window's root: bindings that must not fire while a text field has the keyboard name it.
pub const CONTEXT: &str = "TaskManager";

/// What a binding asks for, before it becomes a GPUI action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key {
    Page(u8),
    NextPage,
    PrevPage,
    FocusSearch,
    Palette,
}

/// Every window-wide binding: the keystroke, the context it works in and what it does. One table, so a test can see
/// that no key is bound twice and that the digits are in page order.
pub const TABLE: &[(&str, Option<&str>, Key)] = &[
    ("ctrl-1", None, Key::Page(1)),
    ("ctrl-2", None, Key::Page(2)),
    ("ctrl-3", None, Key::Page(3)),
    ("ctrl-4", None, Key::Page(4)),
    ("ctrl-5", None, Key::Page(5)),
    ("ctrl-6", None, Key::Page(6)),
    ("ctrl-7", None, Key::Page(7)),
    ("ctrl-8", None, Key::Page(8)),
    ("ctrl-9", None, Key::Page(9)),
    ("ctrl-tab", None, Key::NextPage),
    ("ctrl-shift-tab", None, Key::PrevPage),
    ("ctrl-f", None, Key::FocusSearch),
    ("ctrl-k", None, Key::Palette),
    // "/" is a letter in a text field, so it only works where nothing is being typed
    ("/", Some("TaskManager && !Input"), Key::FocusSearch),
];

/// Ctrl+1..9 as the rail lists the pages. A digit with no page yet (the later pages are not built) does nothing.
pub fn page_for_digit(digit: u8) -> Option<Page> {
    let ix = usize::from(digit).checked_sub(1)?;
    Page::ALL.get(ix).copied()
}

/// Ctrl+Tab and Ctrl+Shift+Tab: the next or previous page, wrapping around.
pub fn cycle(page: Page, forward: bool) -> Page {
    let n = Page::ALL.len();
    let at = Page::ALL.iter().position(|p| *p == page).unwrap_or(0);
    Page::ALL[if forward { (at + 1) % n } else { (at + n - 1) % n }]
}

fn binding(keys: &'static str, context: Option<&'static str>, key: Key) -> KeyBinding {
    match key {
        Key::Page(1) => KeyBinding::new(keys, GoPage1, context),
        Key::Page(2) => KeyBinding::new(keys, GoPage2, context),
        Key::Page(3) => KeyBinding::new(keys, GoPage3, context),
        Key::Page(4) => KeyBinding::new(keys, GoPage4, context),
        Key::Page(5) => KeyBinding::new(keys, GoPage5, context),
        Key::Page(6) => KeyBinding::new(keys, GoPage6, context),
        Key::Page(7) => KeyBinding::new(keys, GoPage7, context),
        Key::Page(8) => KeyBinding::new(keys, GoPage8, context),
        Key::Page(_) => KeyBinding::new(keys, GoPage9, context),
        Key::NextPage => KeyBinding::new(keys, NextPage, context),
        Key::PrevPage => KeyBinding::new(keys, PrevPage, context),
        Key::FocusSearch => KeyBinding::new(keys, FocusSearch, context),
        Key::Palette => KeyBinding::new(keys, OpenPalette, context),
    }
}

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys(TABLE.iter().map(|(keys, context, key)| binding(keys, *context, *key)));
}

/// What one press of Escape does. Each press takes off one layer, the innermost first.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Empty the search box.
    ClearSearch,
    /// The box is empty but has the keyboard: hand it back to the list.
    LeaveSearch,
    ClearSelection,
    /// Close the device panel opened on the Performance page.
    ClosePanel,
    Nothing,
}

/// What is open on a page, from the inside out.
#[derive(Clone, Copy, Debug, Default)]
pub struct Layers {
    pub search_text: bool,
    pub search_focused: bool,
    pub selection: bool,
    pub panel_open: bool,
}

pub fn escape_step(l: Layers) -> Step {
    if l.search_text {
        Step::ClearSearch
    } else if l.search_focused {
        Step::LeaveSearch
    } else if l.selection {
        Step::ClearSelection
    } else if l.panel_open {
        Step::ClosePanel
    } else {
        Step::Nothing
    }
}

/// How long Ctrl is held before the window pauses. A shortcut (Ctrl+1, Ctrl+F, Ctrl+C) is a quick Ctrl and must not
/// freeze the numbers for a moment each time.
pub const HOLD: Duration = Duration::from_millis(300);

/// What the pause should do after Ctrl went down or up.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hold {
    /// Nothing to do.
    Idle,
    /// Ctrl went down: look again after [`HOLD`] and pause if it is still held.
    Wait,
    /// Ctrl went up while paused by it: let the pages follow again.
    Resume,
}

/// Hold Ctrl to read the numbers without them moving: Ctrl held for [`HOLD`] with no other key pressed pauses the
/// pages, and letting go resumes them.
#[derive(Debug, Default)]
pub struct HoldPause {
    /// Since when Ctrl has been down, without a key pressed meanwhile.
    since: Option<Instant>,
    paused: bool,
    /// Ctrl is known to be down: another modifier pressed meanwhile reports control=true again, and that is not a
    /// new press.
    down: bool,
}

impl HoldPause {
    pub fn ctrl_changed(&mut self, down: bool, now: Instant) -> Hold {
        let was_down = std::mem::replace(&mut self.down, down);
        if down && was_down {
            return Hold::Idle;
        }
        match (down, self.since.is_some(), self.paused) {
            (true, false, false) => {
                self.since = Some(now);
                Hold::Wait
            }
            (false, _, true) => {
                self.paused = false;
                self.since = None;
                Hold::Resume
            }
            (false, _, false) => {
                self.since = None;
                Hold::Idle
            }
            _ => Hold::Idle,
        }
    }

    /// A key was pressed with Ctrl down: it is a shortcut, not a hold.
    pub fn key_pressed(&mut self) {
        self.since = None;
    }

    /// The timer started by [`Hold::Wait`] ran out; true when the pages should pause now.
    pub fn due(&mut self, now: Instant) -> bool {
        match self.since {
            Some(t) if now.duration_since(t) >= HOLD && !self.paused => {
                self.paused = true;
                true
            }
            _ => false,
        }
    }

    /// The window lost the keyboard while Ctrl was down, so the release will never be seen: true when the pages
    /// were paused by the hold and should follow again.
    pub fn lost_focus(&mut self) -> bool {
        self.since = None;
        self.down = false;
        std::mem::take(&mut self.paused)
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Hold, HoldPause, Layers, Step, TABLE, HOLD, Key, CONTEXT, cycle, escape_step, page_for_digit};
    use crate::app::Page;
    use std::time::{Duration, Instant};

    #[test]
    fn no_key_is_bound_twice() {
        for (i, (keys, ctx, _)) in TABLE.iter().enumerate() {
            for (other, other_ctx, _) in &TABLE[i + 1..] {
                assert!(!(keys == other && ctx == other_ctx), "{keys} is bound twice");
            }
        }
    }

    #[test]
    fn the_digits_open_the_pages_in_rail_order() {
        for (i, page) in Page::ALL.iter().enumerate() {
            assert_eq!(page_for_digit(i as u8 + 1), Some(*page));
        }
        // digits past the last built page, and zero, do nothing
        assert_eq!(page_for_digit(0), None);
        assert_eq!(page_for_digit(Page::ALL.len() as u8 + 1), None);
        assert_eq!(page_for_digit(9), None);
    }

    #[test]
    fn every_digit_has_a_binding() {
        for d in 1..=9u8 {
            assert!(TABLE.iter().any(|(_, _, k)| *k == Key::Page(d)), "Ctrl+{d}");
        }
    }

    #[test]
    fn ctrl_tab_wraps_around_both_ways() {
        let (first, last) = (Page::ALL[0], Page::ALL[Page::ALL.len() - 1]);
        assert_eq!(cycle(first, true), Page::ALL[1]);
        assert_eq!(cycle(last, true), first);
        assert_eq!(cycle(first, false), last);
        assert_eq!(cycle(Page::ALL[1], false), first);
    }

    #[test]
    fn escape_takes_off_the_innermost_layer_first() {
        let all = Layers { search_text: true, search_focused: true, selection: true, panel_open: true };
        assert_eq!(escape_step(all), Step::ClearSearch);
        assert_eq!(escape_step(Layers { search_text: false, ..all }), Step::LeaveSearch);
        assert_eq!(escape_step(Layers { search_text: false, search_focused: false, ..all }), Step::ClearSelection);
        assert_eq!(
            escape_step(Layers { search_text: false, search_focused: false, selection: false, panel_open: true }),
            Step::ClosePanel
        );
        assert_eq!(escape_step(Layers::default()), Step::Nothing);
    }

    #[test]
    fn a_quick_ctrl_is_a_shortcut_and_does_not_pause() {
        let t0 = Instant::now();
        let mut h = HoldPause::default();
        assert_eq!(h.ctrl_changed(true, t0), Hold::Wait);
        // Ctrl+1 pressed
        h.key_pressed();
        assert!(!h.due(t0 + HOLD * 2));
        assert_eq!(h.ctrl_changed(false, t0 + HOLD * 2), Hold::Idle);
    }

    #[test]
    fn a_held_ctrl_pauses_after_the_delay_and_resumes_on_release() {
        let t0 = Instant::now();
        let mut h = HoldPause::default();
        assert_eq!(h.ctrl_changed(true, t0), Hold::Wait);
        assert!(!h.due(t0 + HOLD - Duration::from_millis(1)), "too early");
        assert!(h.due(t0 + HOLD));
        assert!(!h.due(t0 + HOLD * 3), "pauses once");
        assert_eq!(h.ctrl_changed(true, t0 + HOLD * 3), Hold::Idle, "a repeated Ctrl-down changes nothing");
        assert_eq!(h.ctrl_changed(false, t0 + HOLD * 4), Hold::Resume);
        assert_eq!(h.ctrl_changed(false, t0 + HOLD * 5), Hold::Idle);
    }

    #[test]
    fn another_modifier_with_ctrl_still_down_is_not_a_new_hold() {
        let t0 = Instant::now();
        let mut h = HoldPause::default();
        assert_eq!(h.ctrl_changed(true, t0), Hold::Wait);
        h.key_pressed(); // Ctrl+1
        // Shift goes down: the event still says control=true
        assert_eq!(h.ctrl_changed(true, t0 + HOLD / 2), Hold::Idle);
        assert!(!h.due(t0 + HOLD * 3), "a shortcut chain never pauses");
        assert_eq!(h.ctrl_changed(false, t0 + HOLD * 4), Hold::Idle);
        assert_eq!(h.ctrl_changed(true, t0 + HOLD * 5), Hold::Wait, "a fresh press holds again");
    }

    #[test]
    fn losing_the_keyboard_while_paused_resumes() {
        let t0 = Instant::now();
        let mut h = HoldPause::default();
        h.ctrl_changed(true, t0);
        assert!(h.due(t0 + HOLD));
        assert!(h.lost_focus());
        assert!(!h.lost_focus(), "only once");
        // and a Ctrl pressed and dropped before the delay leaves nothing to resume
        h.ctrl_changed(true, t0);
        assert!(!h.lost_focus());
    }

    #[test]
    fn tab_moves_only_in_the_process_table() {
        let tab = gpui_kit::KeyBindingContextPredicate::parse(crate::procs::view::TAB_CONTEXT).unwrap();
        let matches = |names: &[&str]| {
            let stack: Vec<_> = names.iter().map(|s| super::KeyContext::parse(s).unwrap()).collect();
            tab.depth_of(&stack).is_some()
        };
        assert!(matches(&[CONTEXT, "Processes", "DataTable"]));
        assert!(!matches(&[CONTEXT, "Processes", "DataTable", "Input"]));
        assert!(!matches(&[CONTEXT, "Processes", "DataTable", "Dialog"]));
        assert!(!matches(&[CONTEXT, "Processes", "DataTable", "PopupMenu"]));
        assert!(!matches(&[CONTEXT, "Processes", "Input"]));
        assert!(!matches(&[CONTEXT, "Services", "DataTable"]));
        assert!(!matches(&[CONTEXT, "Dialog"]));
        assert!(!matches(&[CONTEXT, "PopupMenu"]));
    }

    #[test]
    fn slash_and_delete_stay_out_of_text_fields() {
        use super::KeyContext;
        let predicate = |src: &str| gpui_kit::KeyBindingContextPredicate::parse(src).expect("parses");
        let ctx = |src: &str| KeyContext::parse(src).expect("parses");
        // the stack runs from the window's root down to the focused element; GPUI asks `depth_of`
        let slash = predicate(TABLE.iter().find(|(k, _, _)| *k == "/").unwrap().1.unwrap());
        assert!(slash.depth_of(&[ctx(CONTEXT), ctx("Processes")]).is_some());
        assert!(slash.depth_of(&[ctx(CONTEXT), ctx("Processes"), ctx("Input")]).is_none());
        let delete = predicate(crate::procs::view::DELETE_CONTEXT);
        assert!(delete.depth_of(&[ctx(CONTEXT), ctx("Processes")]).is_some());
        assert!(delete.depth_of(&[ctx(CONTEXT), ctx("Processes"), ctx("Input")]).is_none());
    }
}
