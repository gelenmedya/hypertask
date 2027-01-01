//! The Now strip: five tiles above the process table (CPU, memory, disk, network, GPU), each with its figure, a line
//! of what it means, and its last minute flowing behind the text. A click sorts the table by the tile's column; a
//! second click, or the corner arrow, opens that device on the Performance page. The GPU tile's lower half is a
//! widget of its own: a click on it cycles three views (memory bar, load bar, text), a right click lists them. Under ten rows' room the strip folds
//! away, so the table keeps the space.
//!
//! What can be decided without a window (what a click does, when the strip folds, when a tile turns amber) is plain
//! functions, tested below.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::model::{Sort, SortKey};
use crate::app::{Device, TaskManager, devices};
use crate::chart::flow::Drawing;
use crate::chart::sparkline::{PathCache, Shape, sparkline};
use crate::format;
use crate::gpumem::{self, Bar, TileView, Usage};
use crate::history::Reading;
use crate::look::Look;
use crate::look::palette::MetricColors;
use crate::snapshot::Snapshot;
use crate::text;

/// The strip's height when it is open.
pub const HEIGHT: f32 = 84.;
/// Fewer rows than this fit under the strip and it folds away.
pub const MIN_ROWS: usize = 10;
/// What the page spends above the table's rows besides the strip: the title bar, the toolbar, the table's header and
/// the status bar. Close is enough: the rule only needs to fold the strip at about the right height.
const CHROME: f32 = 34. + 48. + 44. + crate::statusbar::HEIGHT;
/// The table's row height (gpui-kit's medium table).
const ROW: f32 = 32.;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tile {
    Cpu,
    Memory,
    Disk,
    Network,
    Gpu,
}

impl Tile {
    pub const ALL: [Tile; 5] = [Tile::Cpu, Tile::Memory, Tile::Disk, Tile::Network, Tile::Gpu];

    /// The table column the tile sorts by. A disk tile is the disk's activity, which the table shows as I/O.
    pub fn sort_key(self) -> SortKey {
        match self {
            Tile::Cpu => SortKey::Cpu,
            Tile::Memory => SortKey::Memory,
            Tile::Disk => SortKey::Io,
            Tile::Network => SortKey::Net,
            Tile::Gpu => SortKey::Gpu,
        }
    }

    /// The device whose panel the tile opens: the first disk for the disk tile.
    pub fn device(self, snap: Option<&Snapshot>) -> Device {
        match self {
            Tile::Cpu => Device::Cpu,
            Tile::Memory => Device::Memory,
            Tile::Network => Device::Network,
            Tile::Gpu => Device::Gpu,
            Tile::Disk => devices(snap).into_iter().find(|d| matches!(d, Device::Disk(_))).unwrap_or(Device::Disk(0)),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Tile::Cpu => text::card_cpu(),
            Tile::Memory => text::card_memory(),
            Tile::Disk => text::tile_disk(),
            Tile::Network => text::card_network(),
            Tile::Gpu => text::card_gpu(),
        }
    }

    fn color(self, m: &MetricColors) -> Hsla {
        match self {
            Tile::Cpu => m.cpu,
            Tile::Memory => m.memory,
            Tile::Disk => m.disk,
            Tile::Network => m.network,
            Tile::Gpu => m.gpu,
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
}

/// What a click on a tile does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Click {
    /// Sort the table by the tile's column, the heaviest first.
    Sort(Sort),
    /// The table already is sorted by it: open the device on the Performance page.
    Open,
}

pub fn click(current: Sort, tile: Tile) -> Click {
    if current.key == tile.sort_key() { Click::Open } else { Click::Sort(Sort { key: tile.sort_key(), desc: true }) }
}

/// Whether the strip is shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum StripMode {
    /// Folds away when fewer than `MIN_ROWS` rows would fit under it.
    #[default]
    Auto,
    Always,
    Hidden,
}

impl StripMode {
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "always" => Some(Self::Always),
            "hidden" | "never" => Some(Self::Hidden),
            _ => None,
        }
    }
}

/// How many table rows fit in a window this tall with the strip open.
pub fn rows_fit(window_height: f32) -> usize {
    ((window_height - CHROME - HEIGHT) / ROW).floor().max(0.0) as usize
}

/// The height the strip should have in a window this tall. Counting the rows with the strip open, not as it stands,
/// keeps it from opening and folding by turns at the edge.
pub fn wanted_height(mode: StripMode, window_height: f32) -> f32 {
    match mode {
        StripMode::Hidden => 0.0,
        StripMode::Always => HEIGHT,
        StripMode::Auto if rows_fit(window_height) >= MIN_ROWS => HEIGHT,
        StripMode::Auto => 0.0,
    }
}

/// A tile turns amber when its load has been 80 % or more for 3 s, and goes back when it falls under 77 %: a few
/// points of room, so a load that hovers at the line does not blink.
#[derive(Clone, Copy, Debug, Default)]
pub struct Hot {
    since: Option<Instant>,
    on: bool,
}

pub const HOT_AT: f32 = 80.0;
pub const HOT_CLEARS_BELOW: f32 = 77.0;
pub const HOT_HOLD: Duration = Duration::from_secs(3);

impl Hot {
    /// A new reading at `now` (`None`: the device has no figure). Returns whether the tile is amber.
    pub fn update(&mut self, value: Option<f32>, now: Instant) -> bool {
        match value {
            None => *self = Self::default(),
            Some(v) if v >= HOT_AT => {
                let since = *self.since.get_or_insert(now);
                if now.saturating_duration_since(since) >= HOT_HOLD {
                    self.on = true;
                }
            }
            Some(v) => {
                self.since = None;
                if v < HOT_CLEARS_BELOW {
                    self.on = false;
                }
            }
        }
        self.on
    }

    pub fn on(&self) -> bool {
        self.on
    }
}

/// A tile's graphics-memory figure, short enough for a narrow tile: "21.4 GB" (a gigabyte with one decimal; below a
/// gigabyte, whole megabytes).
fn compact_bytes(n: u64) -> String {
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    if n as f64 >= GB { format::decimal(format!("{:.1} {}", n as f64 / GB, text::unit_gb())) } else { format::bytes(n) }
}

/// The line under a tile's figure: what the number means.
fn caption(tile: Tile, snap: Option<&Snapshot>, gpu: Option<&Usage>) -> String {
    let Some(s) = snap else { return String::new() };
    let d = &s.devices;
    match tile {
        Tile::Cpu => d.cpu_mhz.map(format::ghz).unwrap_or_else(|| text::processes_count(s.procs.len())),
        Tile::Memory if s.mem_total > 0 => format::used_of_total(s.mem_used, s.mem_total),
        Tile::Memory => String::new(),
        Tile::Disk => text::disk_active_time().into(),
        Tile::Network => match d.net_rx_bps.zip(d.net_tx_bps) {
            Some((rx, tx)) => text::tile_net(&format::bits(rx.saturating_mul(8)), &format::bits(tx.saturating_mul(8))),
            None => String::new(),
        },
        // dedicated in use, then shared in use: what spills out of the card shows here before the page is opened
        Tile::Gpu if !d.gpu_memory.is_empty() => match gpu {
            Some(u) => text::tile_gpu_memory_shared(&compact_bytes(u.dedicated), &compact_bytes(u.shared)),
            None => text::tile_gpu_memory(&format::bytes(d.gpu_memory.iter().map(|m| m.dedicated).sum())),
        },
        Tile::Gpu => String::new(),
    }
}

/// The lines the GPU tile's lower half writes in a view: one for the graphs (under their bar), two for the text.
fn gpu_lines(view: TileView, u: &Usage, load: Option<f32>) -> Vec<String> {
    let load = load.map_or_else(|| text::NO_VALUE.to_string(), format::percent);
    let used = match u.dedicated_total {
        Some(total) => format::used_of_total(u.dedicated, total),
        None => compact_bytes(u.dedicated),
    };
    match view {
        TileView::Memory => vec![used],
        TileView::Load => vec![text::tile_gpu_load(&load)],
        TileView::Text => vec![used, text::tile_gpu_text_second(&compact_bytes(u.shared), &load)],
    }
}

/// What the tooltip of the GPU tile's lower half says: the click, then every figure whatever the view.
fn gpu_tip(u: &Usage, load: Option<f32>) -> String {
    let both = |used: u64, total: Option<u64>| match total {
        Some(t) => format::used_of_total(used, t),
        None => compact_bytes(used),
    };
    let mut tip = format!(
        "{}\n{}: {}\n{}: {}\n{}",
        text::gpu_view_tip(),
        text::dedicated_gpu_memory_usage(),
        both(u.dedicated, u.dedicated_total),
        text::shared_gpu_memory_usage(),
        both(u.shared, u.shared_total),
        text::tile_gpu_load(&load.map_or_else(|| text::NO_VALUE.to_string(), format::percent)),
    );
    if u.spills() {
        tip = format!("{tip}\n{}", text::gpu_memory_spilled());
    }
    tip
}

fn view_name(view: TileView) -> &'static str {
    match view {
        TileView::Memory => text::gpu_view_memory(),
        TileView::Load => text::gpu_view_load(),
        TileView::Text => text::gpu_view_text(),
    }
}

/// A bar in two parts; the parts are shares of its width.
fn bar(b: Bar, main: Hsla, extra: Hsla, track: Hsla) -> Div {
    h_flex()
        .w_full()
        .h(px(5.))
        .flex_none()
        .rounded_full()
        .overflow_hidden()
        .bg(track)
        .child(div().h_full().flex_none().w(relative(b.main)).bg(main))
        .child(div().h_full().flex_none().w(relative(b.extra)).bg(extra))
}

/// The lower half of the GPU tile: a click anywhere on it moves to the next view (the rest of the tile still sorts
/// and opens, as on the other tiles), and a right click lists the views.
fn gpu_widget(s: &StripState, u: &Usage, spills: bool, hot: bool, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let p = &look.palette;
    let gpu = look.metrics.gpu;
    // the shared part is the same colour in a lighter tone; amber when it is the spill
    let shared = if spills { look.metrics.warm } else { gpu.opacity(0.45) };
    let graph = match s.gpu_view {
        TileView::Memory => Some(bar(gpumem::memory_bar(u.dedicated, u.dedicated_total, u.shared), gpu, shared, p.divider)),
        TileView::Load => {
            Some(bar(gpumem::load_bar(s.gpu_load), if hot { look.metrics.warm } else { gpu }, gpu, p.divider))
        }
        TileView::Text => None,
    };
    let lines = gpu_lines(s.gpu_view, u, s.gpu_load);
    let tip = gpu_tip(u, s.gpu_load);
    let current = s.gpu_view;
    let this = cx.entity().downgrade();
    let widget = v_flex()
        .id("gpu-view")
        .w_full()
        .gap(px(3.))
        // not under the corner arrow
        .pr(px(18.))
        .children(graph)
        .children(lines.into_iter().enumerate().map(|(i, line)| {
            h_flex()
                .gap_1()
                .items_center()
                .when(spills && i == 0, |el| el.child(div().flex_none().size(px(6.)).rounded_full().bg(look.metrics.warm)))
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(11.))
                        // tight lines: the text view has two of them in the room of the bar and its caption
                        .line_height(px(12.))
                        .text_color(if spills && i == 0 { look.metrics.warm } else { p.text_secondary })
                        .truncate()
                        .child(line),
                )
        }))
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(|this, _, _, cx| {
            cx.stop_propagation();
            this.cycle_gpu_view(cx);
        }));
    widget
        .context_menu(move |menu, _, _| {
            TileView::ALL.iter().fold(menu, |menu, &view| {
                let this = this.clone();
                menu.item(PopupMenuItem::new(view_name(view)).checked(view == current).on_click(move |_, _, cx| {
                    let _ = this.update(cx, |t, cx| t.set_gpu_view(view, cx));
                }))
            })
        })
        .into_any_element()
}

pub struct StripState<'a> {
    pub snap: Option<&'a Snapshot>,
    pub readings: &'a HashMap<Device, Reading>,
    /// One per tile: the strip's charts are not the Performance panels'.
    pub caches: &'a HashMap<Tile, PathCache>,
    pub drawing: Drawing,
    pub sort: Sort,
    /// The strip's height now: it moves while it folds or opens.
    pub height: f32,
    pub hot: [bool; 5],
    /// The graphics memory in use now, for the GPU tile's line and its warning.
    pub gpu_memory: Option<&'a Usage>,
    /// The GPU tile's view, and how busy the GPU is now (for the load view).
    pub gpu_view: TileView,
    pub gpu_load: Option<f32>,
}

pub fn render(s: StripState, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let tiles = Tile::ALL.iter().map(|&tile| one(&s, tile, look, cx)).collect::<Vec<_>>();
    // the tiles keep their own height while the strip folds: what is under the edge is clipped, not squeezed
    div()
        .h(px(s.height))
        .flex_none()
        .overflow_hidden()
        .child(h_flex().h(px(HEIGHT)).gap_2().px_3().pt_2().pb_1().children(tiles))
        .into_any_element()
}

fn one(s: &StripState, tile: Tile, look: &Look, cx: &mut Context<TaskManager>) -> AnyElement {
    let p = &look.palette;
    let color = tile.color(&look.metrics);
    let device = tile.device(s.snap);
    let reading = s.readings.get(&device);
    let value = reading.map_or_else(|| text::NO_VALUE.to_string(), |r| r.value.clone());
    let series = reading.and_then(|r| r.chart.clone());
    let hot = s.hot[tile.index()];
    let sorted = s.sort.key == tile.sort_key();
    let figure_color = if hot { look.metrics.warm } else if series.is_some() { p.text } else { p.text_tertiary };
    let scale = reading.zip(series.as_ref()).map(|(r, ser)| crate::perf::whole(&(r.fmt)(ser.max)));
    let name = tile.label();
    // the GPU tile's second line turns amber when the card's own memory is full and the shared memory is in use
    let spills = tile == Tile::Gpu && s.gpu_memory.is_some_and(Usage::spills);
    let mut tip = if sorted { text::tile_open_tip(name) } else { text::tile_sort_tip(name) };
    if spills {
        tip = format!("{tip}\n{}", text::gpu_memory_spilled());
    }
    let cache = s.caches.get(&tile).cloned().unwrap_or_default();

    // the GPU tile's lower half is the switchable widget; the other tiles, and a GPU without memory counters, keep
    // their one line
    let lower = match s.gpu_memory.filter(|_| tile == Tile::Gpu) {
        Some(usage) => gpu_widget(s, usage, spills, hot, look, cx),
        None => h_flex()
            .gap_1()
            .items_center()
            // not under the corner arrow; the dot is the warning's sign besides its colour
            .pr(px(18.))
            .when(spills, |el| el.child(div().flex_none().size(px(6.)).rounded_full().bg(look.metrics.warm)))
            .child(
                div()
                    .min_w_0()
                    .text_size(px(11.))
                    .text_color(if spills { look.metrics.warm } else { p.text_secondary })
                    .truncate()
                    .child(caption(tile, s.snap, s.gpu_memory)),
            )
            .into_any_element(),
    };

    div()
        .id(("now-tile", tile.index()))
        .relative()
        .flex_1()
        .min_w_0()
        .h_full()
        .rounded_lg()
        .overflow_hidden()
        .bg(p.tile_bg)
        .border_1()
        .border_color(if sorted { p.selection_border } else { p.border })
        .cursor_pointer()
        .hover(|st| st.bg(p.tile_hover))
        // the curve, behind the text: it fades in from the left, so the figure stays easy to read
        .when_some(series, |el, ser| {
            el.child(
                div()
                    .absolute()
                    .top(px(1.))
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .child(sparkline(ser, color, s.drawing.clone(), cache, Shape::TILE)),
            )
        })
        // the thin rule along the top
        .child(div().absolute().top_0().left(px(8.)).right(px(8.)).h(px(1.)).bg(p.divider))
        .child(
            v_flex()
                .absolute()
                .inset_0()
                .px(px(10.))
                // nothing below: the GPU tile's two-line text view needs the last pixels of the tile
                .pt(px(5.))
                .gap(px(0.))
                // A right-aligned name used to run under the scale. Give each its own space (129).
                .child(
                    h_flex()
                        .w_full()
                        .gap_1()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .text_xs()
                                .text_color(if sorted { p.accent } else { p.text_secondary })
                                .truncate()
                                .child(name),
                        )
                        .when_some(scale, |row, top| {
                            row.child(div().flex_none().max_w(relative(0.5)).text_size(px(10.)).text_color(p.text_tertiary).truncate().child(top))
                        }),
                )
                .child(
                    h_flex()
                        .gap_1p5()
                        .items_center()
                        // a dot besides the colour: amber is never the only sign of a heavy load
                        .when(hot, |el| el.child(div().size(px(7.)).rounded_full().bg(look.metrics.warm)))
                        .child(
                            div()
                                .text_size(px(20.))
                                .line_height(px(24.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(figure_color)
                                .font_features(crate::text::tabular_digits())
                                .child(value),
                        ),
                )
                .child(lower),
        )
        // the corner arrow: straight to the device's page
        .child(
            div()
                .id(("now-tile-open", tile.index()))
                .absolute()
                .bottom(px(5.))
                .right(px(5.))
                .size(px(18.))
                .rounded_md()
                .flex()
                .items_center()
                .justify_center()
                .text_color(p.text_tertiary)
                .hover(|st| st.bg(p.hover).text_color(p.text))
                .tooltip(move |window, cx| Tooltip::new(text::tile_open_tip(name)).build(window, cx))
                .child(Icon::new(IconName::Info).path("icons/arrow-up-right.svg").small())
                .on_click(cx.listener(move |this, _, window, cx| {
                    cx.stop_propagation();
                    this.open_device(device, window, cx);
                })),
        )
        .tooltip(move |window, cx| Tooltip::new(tip.clone()).build(window, cx))
        .on_click(cx.listener(move |this, _, window, cx| this.tile_clicked(tile, window, cx)))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use std::time::{Duration, Instant};

    use super::{Click, HEIGHT, Hot, Sort, SortKey, StripMode, Tile, click, compact_bytes, gpu_lines, rows_fit, wanted_height};
    use crate::gpumem::{TileView, Usage};

    fn at(secs: u64) -> Instant {
        // a fixed base, so the test's times are exact
        static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
        *BASE.get_or_init(Instant::now) + Duration::from_secs(secs)
    }

    #[test]
    fn the_gpu_tile_writes_gigabytes_with_one_decimal_and_small_amounts_as_they_are() {
        let gb = 1024u64 * 1024 * 1024;
        assert_eq!(compact_bytes(21 * gb + gb * 4 / 10), "21.4 GB");
        assert_eq!(compact_bytes(gb), "1.0 GB");
        assert_eq!(compact_bytes(300 * 1024 * 1024), "300.0 MB");
        assert_eq!(compact_bytes(0), "0 B");
    }

    #[test]
    fn a_click_sorts_by_the_tiles_column_and_a_second_one_opens_the_device() {
        let by_name = Sort { key: SortKey::Name, desc: false };
        assert_eq!(click(by_name, Tile::Cpu), Click::Sort(Sort { key: SortKey::Cpu, desc: true }));
        assert_eq!(click(by_name, Tile::Disk), Click::Sort(Sort { key: SortKey::Io, desc: true }));
        assert_eq!(click(Sort { key: SortKey::Cpu, desc: true }, Tile::Cpu), Click::Open);
        // whichever way it was sorted, it is the same column
        assert_eq!(click(Sort { key: SortKey::Net, desc: false }, Tile::Network), Click::Open);
        // another tile's column is a new sort, not an open
        assert!(matches!(click(Sort { key: SortKey::Cpu, desc: true }, Tile::Memory), Click::Sort(_)));
    }

    #[test]
    fn every_tile_has_its_own_column() {
        let mut keys: Vec<_> = Tile::ALL.iter().map(|t| t.sort_key().key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), 5);
        for (i, t) in Tile::ALL.iter().enumerate() {
            assert_eq!(t.index(), i);
        }
    }

    #[test]
    fn the_strip_folds_when_fewer_than_ten_rows_fit_under_it() {
        // chrome 150 + strip 84 + 10 rows of 32 = 554
        assert_eq!(rows_fit(554.0), 10);
        assert_eq!(wanted_height(StripMode::Auto, 554.0), HEIGHT);
        assert_eq!(wanted_height(StripMode::Auto, 553.0), 0.0);
        assert_eq!(wanted_height(StripMode::Auto, 720.0), HEIGHT);
        assert_eq!(wanted_height(StripMode::Auto, 420.0), 0.0);
        assert_eq!(rows_fit(100.0), 0, "a window shorter than the chrome has no rows, and does not wrap round");
    }

    #[test]
    fn the_mode_overrides_the_rule() {
        assert_eq!(wanted_height(StripMode::Always, 300.0), HEIGHT);
        assert_eq!(wanted_height(StripMode::Hidden, 2000.0), 0.0);
        assert_eq!(StripMode::from_name(" Always "), Some(StripMode::Always));
        assert_eq!(StripMode::from_name("never"), Some(StripMode::Hidden));
        assert_eq!(StripMode::from_name("x"), None);
    }

    #[test]
    fn a_tile_turns_amber_after_three_seconds_at_eighty() {
        let mut h = Hot::default();
        assert!(!h.update(Some(85.0), at(0)));
        assert!(!h.update(Some(90.0), at(2)));
        assert!(h.update(Some(90.0), at(3)));
    }

    #[test]
    fn a_dip_under_eighty_starts_the_wait_over() {
        let mut h = Hot::default();
        h.update(Some(85.0), at(0));
        h.update(Some(79.0), at(2));
        assert!(!h.update(Some(85.0), at(4)), "the three seconds count from the second 4");
        assert!(h.update(Some(85.0), at(7)));
    }

    #[test]
    fn amber_stays_until_the_load_falls_under_seventy_seven() {
        let mut h = Hot::default();
        h.update(Some(90.0), at(0));
        assert!(h.update(Some(90.0), at(3)));
        assert!(h.update(Some(78.0), at(4)), "between 77 and 80 it holds");
        assert!(h.update(Some(79.9), at(5)));
        assert!(!h.update(Some(76.9), at(6)));
        // and it takes three seconds at eighty to come back
        assert!(!h.update(Some(80.0), at(7)));
    }

    #[test]
    fn a_device_without_a_figure_is_never_amber() {
        let mut h = Hot::default();
        h.update(Some(90.0), at(0));
        h.update(Some(90.0), at(3));
        assert!(!h.update(None, at(4)));
        assert!(!h.on());
    }

    #[test]
    fn the_gpu_tile_writes_the_same_figures_in_each_view() {
        let gb = 1024u64 * 1024 * 1024;
        let u = Usage {
            adapter: None,
            dedicated: 10 * gb + gb * 8 / 10,
            shared: gb * 7 / 10,
            dedicated_total: Some(15 * gb + gb * 7 / 10),
            shared_total: None,
        };
        assert_eq!(gpu_lines(TileView::Memory, &u, Some(37.0)), ["10.8 / 15.7 GB"]);
        assert_eq!(gpu_lines(TileView::Load, &u, Some(37.0)), ["GPU 37.0%"]);
        assert_eq!(gpu_lines(TileView::Text, &u, Some(37.0)), ["10.8 / 15.7 GB", "716.8 MB shared \u{b7} 37.0%"]);
        // no load figure yet, and no total yet: what is known is written, the rest is a dash
        let bare = Usage { dedicated_total: None, ..u };
        assert_eq!(gpu_lines(TileView::Memory, &bare, None), ["10.8 GB"]);
        assert_eq!(gpu_lines(TileView::Load, &bare, None), ["GPU \u{2014}"]);
    }
}
