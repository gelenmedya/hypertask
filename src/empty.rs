//! What a page says when it has no rows to show: still collecting (a skeleton, after a moment), nothing matches the
//! search, nothing to list, or the source failed (one line with the reason and a way to try again). Which of these it
//! is is decided by `layout`, a plain function of facts about the page, so it is tested without a window; the
//! elements below draw them the same on every page.

use std::time::Duration;

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::palette::Palette;

/// A page that has waited this long for its first data shows a skeleton: a read that answers sooner never shows one,
/// so a fast page does not flash grey blocks.
pub const SKELETON_AFTER: Duration = Duration::from_millis(150);
/// Waiting longer than this for the first data is a stall, not a load: the skeleton stops (it is moving, and a
/// stalled page would otherwise draw it for ever) and the page says so.
pub const GIVE_UP_AFTER: Duration = Duration::from_secs(10);

/// What is known about a page's list.
#[derive(Clone, Copy, Debug)]
pub struct Facts<'a> {
    /// The first data has arrived (it may be old by now).
    pub loaded: bool,
    /// How long the page has been waiting for it.
    pub waited: Duration,
    /// The reason the source last failed, until it answers again.
    pub error: Option<&'a str>,
    /// Rows the list has after the search.
    pub rows: usize,
    /// What is typed in the search box.
    pub query: &'a str,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Body {
    /// Not yet worth showing anything.
    Blank,
    /// Grey blocks where the rows will be.
    Skeleton,
    /// The source failed and there is nothing older to show: the reason, with a retry.
    Failed(String),
    /// The first data has not come and is not coming soon.
    Stalled,
    /// The search matches nothing.
    NoMatch(String),
    /// There is nothing to list at all.
    Empty,
    Data,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Layout {
    pub body: Body,
    /// The source failed but older rows are still shown: the reason goes in a strip above them.
    pub strip: Option<String>,
}

pub fn layout(f: &Facts) -> Layout {
    let error = f.error.map(str::to_string);
    // Only a table draws the error strip. With no visible rows, keep the error and retry in the body.
    if f.loaded && (f.rows > 0 || error.is_none()) {
        let body = match (f.rows, f.query.trim()) {
            (0, "") => Body::Empty,
            (0, q) => Body::NoMatch(q.to_string()),
            _ => Body::Data,
        };
        return Layout { body, strip: error };
    }
    let body = match error {
        Some(e) => Body::Failed(e),
        None if f.waited >= GIVE_UP_AFTER => Body::Stalled,
        None if f.waited >= SKELETON_AFTER => Body::Skeleton,
        None => Body::Blank,
    };
    Layout { body, strip: None }
}

/// When the layout of a page that has no data yet will change by itself, so the page asks for one redraw then and
/// no more: the skeleton after `SKELETON_AFTER`, the stall after `GIVE_UP_AFTER`.
pub fn next_change(waited: Duration) -> Option<Duration> {
    if waited < SKELETON_AFTER {
        Some(SKELETON_AFTER - waited)
    } else if waited < GIVE_UP_AFTER {
        Some(GIVE_UP_AFTER - waited)
    } else {
        None
    }
}

/// Whether a body is drawn with motion that needs frames: only the skeleton's shimmer, and only with animations on.
pub fn needs_frames(body: &Body, animate: bool) -> bool {
    animate && *body == Body::Skeleton
}

pub type Handler = Box<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;

/// An icon, one line and at most one action, centred in the space the list would have had.
pub fn empty_state(p: &Palette, icon: &'static str, line: String, action: Option<(String, Handler)>) -> AnyElement {
    v_flex()
        .size_full()
        .items_center()
        .justify_center()
        .gap_3()
        .px_6()
        .child(Icon::new(IconName::Info).path(icon).size_8().text_color(p.text_tertiary))
        .child(div().text_color(p.text_secondary).text_center().child(line))
        .when_some(action, |el, (label, on_click)| {
            el.child(Button::new("empty-action").label(label).small().outline().on_click(move |e, w, cx| on_click(e, w, cx)))
        })
        .into_any_element()
}

/// One line along the top of a list that is still shown: what failed and why, with a retry.
pub fn error_strip(p: &Palette, message: String, retry: Option<(String, Handler)>) -> AnyElement {
    h_flex()
        .mx_3()
        .mb_1()
        .px_3()
        .py_1p5()
        .gap_2()
        .items_center()
        .rounded_md()
        .border_1()
        .border_color(p.danger.opacity(0.4))
        .bg(p.danger.opacity(0.10))
        .child(Icon::new(IconName::Info).path("icons/triangle-alert.svg").small().text_color(p.danger).flex_none())
        .child(div().flex_1().min_w_0().truncate().text_color(p.text).child(message))
        .when_some(retry, |el, (label, on_click)| {
            el.child(Button::new("strip-retry").label(label).small().ghost().on_click(move |e, w, cx| on_click(e, w, cx)))
        })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use std::time::Duration;

    use super::{Body, Facts, GIVE_UP_AFTER, Layout, SKELETON_AFTER, layout, needs_frames, next_change};

    const fn facts(loaded: bool, ms: u64, rows: usize, query: &'static str) -> Facts<'static> {
        Facts { loaded, waited: Duration::from_millis(ms), error: None, rows, query }
    }

    #[test]
    fn a_page_still_waiting_shows_nothing_at_first_then_a_skeleton_then_owns_up_to_a_stall() {
        assert_eq!(layout(&facts(false, 0, 0, "")).body, Body::Blank);
        assert_eq!(layout(&facts(false, 149, 0, "")).body, Body::Blank, "a fast read never flashes a skeleton");
        assert_eq!(layout(&facts(false, 150, 0, "")).body, Body::Skeleton);
        assert_eq!(layout(&facts(false, 9_999, 0, "")).body, Body::Skeleton);
        assert_eq!(layout(&facts(false, 10_000, 0, "")).body, Body::Stalled);
    }

    #[test]
    fn rows_win_over_everything_but_a_strip_may_say_the_source_is_failing() {
        assert_eq!(layout(&facts(true, 5, 3, "")), Layout { body: Body::Data, strip: None });
        let failing = Facts { error: Some("denied"), ..facts(true, 5, 3, "") };
        assert_eq!(layout(&failing), Layout { body: Body::Data, strip: Some("denied".into()) });
    }

    #[test]
    fn no_rows_is_a_search_that_matched_nothing_or_a_list_that_is_empty() {
        assert_eq!(layout(&facts(true, 5, 0, "  zzz ")).body, Body::NoMatch("zzz".into()));
        assert_eq!(layout(&facts(true, 5, 0, "   ")).body, Body::Empty, "a blank search is no search");
        assert_eq!(layout(&facts(true, 5, 0, "")).body, Body::Empty);
    }

    #[test]
    fn a_failed_refresh_keeps_retry_available_when_no_rows_are_visible() {
        for query in ["", "no match"] {
            let f = Facts { error: Some("denied"), ..facts(true, 5, 0, query) };
            assert_eq!(layout(&f), Layout { body: Body::Failed("denied".into()), strip: None });
        }
    }

    #[test]
    fn a_failure_before_any_data_is_the_whole_body_whatever_the_wait() {
        for ms in [0, 200, 20_000] {
            let f = Facts { error: Some("no access"), ..facts(false, ms, 0, "") };
            assert_eq!(layout(&f), Layout { body: Body::Failed("no access".into()), strip: None });
        }
    }

    #[test]
    fn the_layout_changes_by_itself_only_at_the_two_thresholds() {
        assert_eq!(next_change(Duration::from_millis(50)), Some(Duration::from_millis(100)));
        assert_eq!(next_change(SKELETON_AFTER), Some(GIVE_UP_AFTER - SKELETON_AFTER));
        assert_eq!(next_change(GIVE_UP_AFTER), None);
        assert_eq!(next_change(Duration::from_secs(60)), None, "no timer once it is a stall");
    }

    #[test]
    fn only_a_skeleton_with_animations_on_wants_frames() {
        assert!(needs_frames(&Body::Skeleton, true));
        assert!(!needs_frames(&Body::Skeleton, false), "a still block with animations off");
        for b in [Body::Blank, Body::Stalled, Body::Empty, Body::Data, Body::NoMatch("x".into()), Body::Failed("e".into())] {
            assert!(!needs_frames(&b, true));
        }
    }
}
