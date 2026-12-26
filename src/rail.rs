//! The navigation rail: one entry per page; the button that folds it is in the title bar. It is 176 px wide (more for a
//! language with longer names) with the
//! page names, or 52 px with icons only; a narrow window collapses it on its own and a very narrow one turns it into
//! a bar along the bottom. Every entry is a real focus target (Tab reaches it, Enter or Space opens it).

use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::app::{Page, TaskManager};
use crate::look::Look;

pub const EXPANDED: f32 = 176.;
pub const COLLAPSED: f32 = 52.;
pub const BOTTOM_HEIGHT: f32 = 44.;
/// Under this window width the rail is icons only whatever the user chose, and under `BOTTOM_BELOW` it lies along
/// the bottom.
pub const COLLAPSE_BELOW: f32 = 900.;
pub const BOTTOM_BELOW: f32 = 720.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Expanded,
    Collapsed,
    Bottom,
}

/// The open rail's width with a longest page name of `name` px: 176, and more only where a name would be cut (Russian's
/// "Производительность" was). The rest of a row is the rail's and the row's padding, the borders, the icon and its gap.
pub fn expanded(name: f32) -> f32 {
    (name + 72.).ceil().clamp(EXPANDED, 280.)
}

/// How the rail is drawn in a window of this width. `collapsed` is the user's choice, which only matters while the
/// window is wide enough for either.
pub fn mode(width: f32, collapsed: bool) -> Mode {
    if width < BOTTOM_BELOW {
        Mode::Bottom
    } else if width < COLLAPSE_BELOW || collapsed {
        Mode::Collapsed
    } else {
        Mode::Expanded
    }
}

pub struct RailState<'a> {
    pub page: Page,
    pub mode: Mode,
    /// One per page, in `Page::ALL` order.
    pub focus: &'a [FocusHandle],
    /// The rail's width as drawn, on its way between `COLLAPSED` and `EXPANDED` while it opens or closes.
    pub width: f32,
    /// Where the active page's highlight is, from the rail's top (`pill_top`), sliding as the page changes.
    pub pill_top: f32,
}

/// Each entry's height, and the room the button at the top takes with the gap under it.
const ITEM_H: f32 = 34.;
const GAP: f32 = 2.;
const PAD: f32 = 8.;

/// Where entry `index` starts, from the rail's top edge: the active page's highlight is drawn there.
pub fn pill_top(index: usize) -> f32 {
    PAD + index as f32 * (ITEM_H + GAP)
}

impl RailState<'_> {
    /// How much of the names shows: 0 at the narrow width, 1 at the wide one, in between while the rail moves.
    fn labels(&self) -> f32 {
        if self.mode == Mode::Bottom {
            return 0.;
        }
        ((self.width - COLLAPSED) / (EXPANDED - COLLAPSED)).clamp(0., 1.)
    }
}

/// rustyfiles' selection pill (`theme::selection_pill_joined` there): a short accent bar at the left edge of the
/// selected row, so the active page reads the same way a selected folder does in rustyfiles. In the bottom bar it
/// lies under the icon.
fn pill(look: &Look, bottom: bool) -> Div {
    let d = div().absolute().rounded(px(1.5)).bg(look.palette.accent);
    if bottom {
        d.bottom(px(0.)).left(px(10.)).right(px(10.)).h(px(3.))
    } else {
        d.left(px(0.)).top(px(9.)).bottom(px(9.)).w(px(3.))
    }
}

/// The keyboard focus ring, the same on every focusable entry: 2 px of the accent at 55 %.
fn ring(look: &Look) -> Hsla {
    look.palette.accent.opacity(0.55)
}

fn nav_item(page: Page, number: usize, state: &RailState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let p = &look.palette;
    let active = page == state.page;
    let bottom = state.mode == Mode::Bottom;
    let labels = state.labels();
    let tip = match crate::registry::page_shortcut(page) {
        Some(key) => format!("{} ({key})", page.label()),
        None => page.label().to_string(),
    };
    let ring = ring(look);
    div()
        .id(page.id())
        .relative()
        .h(px(ITEM_H))
        .flex_none()
        .px(px(8.))
        .flex()
        .items_center()
        .gap_3()
        .overflow_hidden()
        .rounded_md()
        .cursor_pointer()
        .border_2()
        .border_color(transparent_black())
        .when(bottom, |el| el.flex_1().justify_center())
        .when_some(state.focus.get(number - 1), |el, f| el.track_focus(f))
        .focus_visible(move |s| s.border_color(ring))
        // beside the rail the highlight and its pill slide on their own (`render`); along the bottom they sit here
        .when(active && bottom, |el| el.bg(p.tab_active).child(pill(look, bottom)))
        .when(!active, |el| el.hover(|s| s.bg(p.hover)))
        .child(
            Icon::new(IconName::Info)
                .path(page.icon())
                .small()
                .text_color(if active { p.text } else { p.text_secondary }),
        )
        .when(labels > 0.01, |el| {
            el.child(div().flex_1().min_w_0().whitespace_nowrap().opacity(labels).child(page.label()))
        })
        // the name and the shortcut, always: an icon alone doesn't say which page it opens
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| this.open(page, window, cx)))
        .into_any_element()
}

/// The rail itself: a column at the window's left, or a bar along its bottom.
pub fn render(state: RailState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let p = &look.palette;
    let items = Page::ALL
        .into_iter()
        .enumerate()
        .map(|(i, page)| nav_item(page, i + 1, &state, look, cx))
        .collect::<Vec<_>>();
    match state.mode {
        Mode::Bottom => h_flex()
            .w_full()
            .h(px(BOTTOM_HEIGHT))
            .flex_none()
            .px_2()
            .gap_0p5()
            .items_center()
            .bg(p.sidebar_bg)
            .border_t_1()
            .border_color(p.divider)
            .children(items)
            .into_any_element(),
        _ => {
            // the active page's highlight and pill, sliding between the entries (inalterm's selection pill)
            let highlight = div()
                .absolute()
                .left(px(PAD))
                .right(px(PAD))
                .top(px(state.pill_top))
                .h(px(ITEM_H))
                .rounded_md()
                .bg(p.tab_active)
                .child(pill(look, false));
            v_flex()
                .relative()
                .w(px(state.width))
                .flex_none()
                .h_full()
                .overflow_hidden()
                .p(px(PAD))
                .gap(px(GAP))
                .child(highlight)
                .bg(p.sidebar_bg)
                .border_r_1()
                .border_color(p.divider)
                .children(items)
                .into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{EXPANDED, Mode, expanded, mode};

    #[test]
    fn the_open_rail_grows_only_for_a_name_that_would_be_cut() {
        assert_eq!(expanded(80.), EXPANDED);
        assert_eq!(expanded(140.), 212.);
        assert_eq!(expanded(2000.), 280.);
    }

    #[test]
    fn a_wide_window_follows_the_users_choice() {
        assert_eq!(mode(1400., false), Mode::Expanded);
        assert_eq!(mode(1400., true), Mode::Collapsed);
        assert_eq!(mode(900., false), Mode::Expanded);
    }

    #[test]
    fn under_900_the_rail_collapses_on_its_own() {
        assert_eq!(mode(899., false), Mode::Collapsed);
        assert_eq!(mode(720., false), Mode::Collapsed);
        assert_eq!(mode(720., true), Mode::Collapsed);
    }

    #[test]
    fn under_720_it_lies_along_the_bottom() {
        assert_eq!(mode(719., false), Mode::Bottom);
        assert_eq!(mode(520., true), Mode::Bottom);
    }
}

#[cfg(test)]
mod pill_tests {
    use super::pill_top;

    #[test]
    fn the_highlight_lands_on_each_entry() {
        assert_eq!(pill_top(0), 8.);
        assert_eq!(pill_top(2), 8. + 2. * 36.);
    }
}
