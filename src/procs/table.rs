//! The process table: a `TableDelegate` over the rows built from the latest snapshot.

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::anim::{self, Animator, QUICK, REORDER};
use super::columns::{Col, ColumnSet};
use super::heat;
use super::model::{Baseline, Row, RowKey, Sort, SortKey, ViewMode, ViewState, build_rows};
use super::select::Selection;
use super::trend::{Metric, Trends};
use super::view::{
    Efficiency, EndTask, EndTree, FileLockers, OpenLocation, Properties, RestartExplorer, RuleEfficiency, SearchOnline,
};
use crate::win::process::is_explorer_exe;
use crate::chart::sparkline::{Series, columns};
use crate::format;
use crate::icons::IconCache;
use crate::motion::spring::Spring;
use crate::look::palette::{MetricColors, Palette, metric_colors};
use crate::rules::{PriorityRule, Rule, SetRulePriority};
use crate::snapshot::Snapshot;
use crate::text;

/// The table's own cell padding at its size (gpui-component's `Size::Medium`), kept inside the filled load cells.
const CELL_PAD: Pixels = px(8.);
/// The width of a cell's little chart.
const SPARK_W: f32 = 30.;

/// Why the rows are being built again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    /// The view changed (another mode, a search, a branch opened): the rows are replaced, nothing moves.
    Reset,
    /// A new snapshot.
    Snapshot,
    /// The user chose a sort.
    Sort,
}

/// Where the pointer last was over the table.
#[derive(Clone, Copy, Debug)]
struct Pointer {
    in_table: bool,
    /// The row under it, by index at the time.
    row: Option<usize>,
    /// When it last moved (or the wheel turned).
    at: Instant,
}

impl Default for Pointer {
    fn default() -> Self {
        Self { in_table: false, row: None, at: Instant::now() }
    }
}

/// The charts in the cells are on unless HYPERTASK_SPARKLINES says off, until Settings has the choice.
fn sparklines_wanted() -> bool {
    !std::env::var("HYPERTASK_SPARKLINES").is_ok_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "off" | "0" | "no" | "false"))
}

pub struct ProcTable {
    pub snap: Option<Arc<Snapshot>>,
    pub view: ViewState,
    pub rows: Vec<Row>,
    /// The selected rows by identity, so they stay selected while rows move between refreshes. The table's own single
    /// selected row follows the selection's cursor (`sync_selection`).
    pub selection: Selection,
    /// The columns shown, in order (the column picker).
    pub columns: ColumnSet,
    pub icons: IconCache,
    /// Half a minute of every process's CPU and memory, for the charts in the cells.
    trends: Trends,
    /// The charts built for the rows drawn since the last snapshot (CPU, memory): a row is drawn many times per
    /// snapshot (scrolling, a moving row), and its chart is built once.
    sparks: [HashMap<RowKey, Arc<Series>>; 2],
    /// The little charts in the CPU and memory cells.
    pub sparklines: bool,
    /// Which rows slide, fade in or out, and how far each has come.
    pub anim: Animator,
    /// Where the pointer is and since when: a refresh that would reorder the rows waits while it is busy on them.
    pointer: Pointer,
    /// The order of the rows is held (a refresh would have reordered them under the pointer): the numbers update, the
    /// ranks do not.
    pub held: bool,
    /// The user froze the rows' order: every refresh keeps them where they are, as when the pointer is busy on them;
    /// the numbers still change.
    pub order_frozen: bool,
    /// The rows on screen, as the table last told.
    visible: Range<usize>,
    /// Set from the window's look (`ProcessesView::set_look`).
    pub palette: Palette,
    pub metrics: MetricColors,
    /// Per-app rules for the context menu's checkmarks, synced from the view.
    pub rules: Vec<Rule>,
}

impl ProcTable {
    pub fn new(icons: IconCache) -> Self {
        Self {
            snap: None,
            // the first time, Windows 11's default: apps, background processes and Windows' own, each by its program
            // name; the view and sort of the last time (issue 18) are put back by `TaskManager` from `state.json`
            view: ViewState { mode: ViewMode::Types, ..ViewState::default() },
            rows: Vec::new(),
            selection: Selection::default(),
            columns: ColumnSet::default(),
            icons,
            trends: Trends::default(),
            sparks: [HashMap::new(), HashMap::new()],
            sparklines: sparklines_wanted(),
            anim: Animator::default(),
            pointer: Pointer::default(),
            held: false,
            order_frozen: false,
            visible: 0..0,
            palette: Palette::dark(None),
            metrics: metric_colors(true),
            rules: Vec::new(),
        }
    }

    /// A new snapshot: the rows are built from it by `rebuild`.
    pub fn set_snapshot(&mut self, snap: Arc<Snapshot>) {
        self.trends.push(&snap);
        self.sparks.iter_mut().for_each(HashMap::clear);
        self.snap = Some(snap);
    }

    /// The rows again from the snapshot and the view, with no movement: another view, a search, a branch opened.
    pub fn rebuild(&mut self) {
        self.refresh(Cause::Reset);
    }

    /// Compare individual processes, even if their group membership changes (#52). The ordinary
    /// layout is set aside until Clear, including the user's column widths and sort.
    pub fn toggle_baseline(&mut self) {
        if let Some(base) = self.view.baseline.take() {
            self.view.mode = base.mode;
            self.view.sort = base.sort;
            self.columns = base.columns;
        } else if let Some(snap) = self.snap.as_deref() {
            let columns = std::mem::replace(&mut self.columns, ColumnSet::comparison());
            self.view.baseline = Some(Box::new(Baseline::capture(snap, self.view.mode, self.view.sort, columns)));
            self.view.mode = ViewMode::List;
            self.view.sort = Sort { key: SortKey::MemoryChange, desc: true };
        } else {
            return;
        }
        self.rebuild();
    }

    /// The rows again, and what moved is set sliding. `cause` says why: a new snapshot (rows may come, go and, when
    /// the pointer lets them, reorder) or a sort the user chose.
    pub fn refresh(&mut self, cause: Cause) {
        let Some(snap) = self.snap.clone() else {
            self.rows.clear();
            self.anim.reset();
            self.held = false;
            return;
        };
        if cause == Cause::Reset {
            self.rows = build_rows(&snap, &self.view);
            self.anim.reset();
            self.held = false;
            return;
        }
        let now = Instant::now();
        // rows whose fade is over leave now: the rows under them close up by the slide planned below
        self.anim.tick(now);
        let old = self.keys();
        let shown: Vec<RowKey> = old.iter().filter(|k| !self.anim.is_leaving(k)).cloned().collect();
        let mut new = build_rows(&snap, &self.view);
        let mut spring = QUICK;
        self.held = false;
        if cause == Cause::Snapshot {
            let live: Vec<RowKey> = new.iter().map(|r| r.key.clone()).collect();
            if !self.order_frozen && self.reorder_allowed(now) {
                if anim::survivors_reordered(&shown, &live) {
                    spring = REORDER;
                }
            } else if !live.starts_with(&shown) {
                // A new process can push the row under the pointer away even if no two old rows swapped.
                self.view.ranks = Some(anim::ranks(&shown));
                new = build_rows(&snap, &self.view);
                self.view.ranks = None;
                self.held = new.iter().map(|r| &r.key).ne(live.iter());
            }
            // a process that ended stays a moment as a fading row
            let still: std::collections::HashSet<&RowKey> = new.iter().map(|r| &r.key).collect();
            let ended: Vec<RowKey> = shown.iter().filter(|k| !still.contains(k)).cloned().collect();
            for k in ended {
                self.anim.leave(k);
            }
        }
        new = anim::with_ghosts(&self.rows, new, &self.anim.leaving_keys());
        self.rows = new;
        self.flip(&old, spring, cause == Cause::Snapshot && !old.is_empty());
    }

    /// The keys of the rows as shown now, ghosts included.
    fn keys(&self) -> Vec<RowKey> {
        self.rows.iter().map(|r| r.key.clone()).collect()
    }

    /// The pointer lets a refresh reorder the rows (`anim::reorder_allowed`).
    fn reorder_allowed(&self, now: Instant) -> bool {
        let over_selected = self
            .pointer
            .row
            .and_then(|i| self.rows.get(i))
            .is_some_and(|r| self.selection.contains(&r.key));
        anim::reorder_allowed(self.pointer.in_table, now.saturating_duration_since(self.pointer.at), over_selected)
    }

    /// Sets the rows that changed places since `old` sliding, and a row that is new fading in (`enter`). Only rows
    /// that go from one place on screen to another slide; the rest jump.
    fn flip(&mut self, old: &[RowKey], spring: Spring, enter: bool) {
        let p = anim::plan(old, &self.keys());
        let moved: Vec<anim::Moved> =
            p.moved.into_iter().filter(|m| anim::slides(m.from, m.to, &self.visible)).collect();
        self.anim.slide(&moved, spring);
        if enter {
            for k in p.entered {
                self.anim.enter(k);
            }
        }
    }

    /// One frame of the movement: the rows that finished fading out are taken off and the ones under them close up.
    /// Returns whether the rows changed.
    pub fn tick(&mut self, now: Instant) -> bool {
        let gone = self.anim.tick(now);
        if gone.is_empty() {
            return false;
        }
        let old = self.keys();
        self.rows.retain(|r| !gone.contains(&r.key));
        self.flip(&old, QUICK, false);
        true
    }

    /// A click on column `col_ix`'s header: the same column turns its order round; another one starts as Task Manager
    /// does, the name A to Z and the numbers largest first.
    pub fn header_sort(&mut self, col_ix: usize) {
        let key = self.col(col_ix).sort();
        self.view.sort = next_sort(self.view.sort, key);
        self.refresh(Cause::Sort);
    }

    /// The pointer moved over a row of the table.
    pub fn pointer_over(&mut self, row_ix: usize) {
        self.pointer = Pointer { in_table: true, row: Some(row_ix), at: Instant::now() };
    }

    /// The pointer came into the table or left it; a wheel turn counts as the pointer moving.
    pub fn pointer_in(&mut self, inside: bool) {
        self.pointer.in_table = inside;
        self.pointer.at = Instant::now();
        if !inside {
            self.pointer.row = None;
        }
    }

    pub fn pointer_stirred(&mut self) {
        self.pointer.at = Instant::now();
    }

    /// The one selected row, when exactly one is: what Open file location, Search online and Properties act on.
    pub fn selected_row(&self) -> Option<&Row> {
        if self.selection.len() != 1 {
            return None;
        }
        let key = self.selection.cursor()?;
        self.rows.iter().find(|r| &r.key == key)
    }

    /// Every selected row, in the order shown.
    pub fn selected_rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().filter(|r| self.selection.contains(&r.key))
    }

    /// The shown rows' keys, for a Shift range.
    fn order(&self) -> Vec<RowKey> {
        self.rows.iter().map(|r| r.key.clone()).collect()
    }

    /// A click on a row with the keys that were held: Ctrl toggles it, Shift takes the range from the last plain
    /// click (Ctrl+Shift adds it), neither selects it alone.
    fn click(&mut self, row_ix: usize, ctrl: bool, shift: bool) {
        let Some(key) = self.rows.get(row_ix).map(|r| r.key.clone()).filter(|k| !self.anim.is_leaving(k)) else {
            return;
        };
        match (ctrl, shift) {
            (false, false) => self.selection.select_only(&key),
            (true, false) => self.selection.toggle(&key),
            (_, true) => {
                let order = self.order();
                self.selection.range_to(&order, &key, ctrl);
            }
        }
    }

    /// Shift+Up and Shift+Down.
    pub fn extend(&mut self, delta: isize) {
        let order = self.order();
        self.selection.extend_by(&order, delta);
    }

    pub fn select_all(&mut self) {
        let order = self.order();
        self.selection.select_all(&order);
    }

    /// Drops what a refresh, a search or a closed branch took off the list.
    fn prune(&mut self) {
        if self.selection.cursor().is_none() {
            return;
        }
        let present: std::collections::HashSet<&RowKey> = self.rows.iter().map(|r| &r.key).collect();
        self.selection.retain(&present);
    }

    /// Makes a process visible and selects it alone, for the command palette: the search is cleared, and the group or
    /// the parent that hides it is opened. False when the process is no longer in the snapshot, so a result for one
    /// that ended (or whose PID is now another process) selects nothing.
    pub fn reveal(&mut self, key: crate::snapshot::ProcKey) -> bool {
        let Some(snap) = self.snap.clone() else {
            return false;
        };
        let Some(at) = snap.procs.iter().position(|p| p.key() == key) else {
            return false;
        };
        self.view.filter.clear();
        if let Some(base) = &mut self.view.baseline {
            base.new_only = false;
        }
        match self.view.mode {
            ViewMode::List => {}
            ViewMode::Types => {
                self.view.expanded_apps.insert(super::model::app_key(&snap.procs[at]));
            }
            ViewMode::Tree => {
                let parents = super::model::real_parents(&snap.procs);
                let mut cur = at;
                // the walk is bounded: a parent loop would otherwise never end
                for _ in 0..snap.procs.len() {
                    let Some(parent) = parents[cur] else { break };
                    self.view.collapsed.remove(&snap.procs[parent].key());
                    cur = parent;
                }
            }
        }
        self.refresh(Cause::Reset);
        let row = RowKey::Proc(key);
        let shown = self.rows.iter().any(|r| r.key == row);
        if shown {
            self.selection.select_only(&row);
        }
        shown
    }

    pub fn toggle(&mut self, key: &RowKey) {
        match key {
            RowKey::Proc(k) => {
                if !self.view.collapsed.remove(k) {
                    self.view.collapsed.insert(*k);
                }
            }
            RowKey::App(app) => {
                if !self.view.expanded_apps.remove(app) {
                    self.view.expanded_apps.insert(app.clone());
                }
            }
            RowKey::Section(_) => return,
        }
        self.rebuild();
    }

    pub fn sort_from_tile(&mut self, sort: Sort) {
        // A sort needs a visible header for its arrow and to be restored at the next start (18).
        if let Some(col) = Col::ALL.into_iter().find(|c| c.sort() == sort.key)
            && !self.columns.contains(col)
        {
            self.columns = self.columns.toggled(col);
        }
        self.view.sort = sort;
    }

    /// The column at a place in the table.
    fn col(&self, col_ix: usize) -> Col {
        self.columns.cols().get(col_ix).copied().unwrap_or(Col::Name)
    }

    /// The columns the picker chose. A sort by a column that is no longer shown goes back to the name, so the order on
    /// screen is always one the header says.
    pub fn set_columns(&mut self, columns: ColumnSet) {
        self.columns = columns;
        let sorted_by_hidden = !self.columns.cols().iter().any(|c| c.sort() == self.view.sort.key);
        if sorted_by_hidden {
            self.view.sort = Sort::default();
            self.refresh(Cause::Sort);
        }
    }

    /// How much of a load column's fill a row gets, 0..=1 (`heat`); 0 for the other columns.
    fn heat(&self, r: &Row, c: Col) -> f32 {
        let mem_total = self.snap.as_ref().map_or(0, |s| s.mem_total);
        match c {
            Col::Cpu => heat::cpu(r.cpu),
            Col::Memory => heat::memory(r.memory, mem_total),
            Col::Io => heat::io(r.io_bps),
            Col::Gpu => heat::gpu(r.gpu),
            Col::Net => r.net_bps.map_or(0.0, heat::net),
            _ => 0.0,
        }
    }

    /// The machine's total over a load column, shown above its name as in Windows' Task Manager: "46%" over "CPU".
    fn column_total(&self, c: Col) -> Option<String> {
        let s = self.snap.as_ref()?;
        match c {
            Col::Cpu => Some(format::percent(s.cpu_total)),
            Col::Memory if s.mem_total > 0 => Some(format::percent((s.mem_used as f64 / s.mem_total as f64 * 100.0) as f32)),
            Col::Io => Some(format::rate(s.procs.iter().map(|p| p.io_bps).sum())),
            Col::Gpu => s.devices.gpu.map(format::percent),
            // the whole machine's traffic, from the adapters' counters: known even unelevated
            Col::Net => s
                .devices
                .net_rx_bps
                .zip(s.devices.net_tx_bps)
                .map(|(rx, tx)| format::bits((rx + tx) * 8)),
            _ => None,
        }
    }

    /// The chart for a row's CPU or memory cell, built once per snapshot.
    fn spark(&mut self, row_ix: usize, c: Col) -> Option<Arc<Series>> {
        if !self.sparklines {
            return None;
        }
        let (metric, slot) = match c {
            Col::Cpu => (Metric::Cpu, 0),
            Col::Memory => (Metric::Memory, 1),
            _ => return None,
        };
        let key = &self.rows.get(row_ix)?.key;
        if let Some(s) = self.sparks[slot].get(key) {
            return Some(s.clone());
        }
        let series = self.trends.series(key, metric)?;
        self.sparks[slot].insert(key.clone(), series.clone());
        Some(series)
    }

    /// The chart of a row's CPU or memory for the inspector: the one the row's cell shows, built once per snapshot, so
    /// the inspector's drawn paths are kept between frames as well.
    pub fn series(&mut self, key: &RowKey, metric: Metric) -> Option<Arc<Series>> {
        let slot = match metric {
            Metric::Cpu => 0,
            Metric::Memory => 1,
        };
        if let Some(s) = self.sparks[slot].get(key) {
            return Some(s.clone());
        }
        let series = self.trends.series(key, metric)?;
        self.sparks[slot].insert(key.clone(), series.clone());
        Some(series)
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize) -> String {
        let Some(r) = self.rows.get(row_ix) else {
            return String::new();
        };
        let c = self.col(col_ix);
        if let RowKey::Section(kind) = r.key {
            return if c == Col::Name { text::section(kind, r.members as usize) } else { String::new() };
        }
        let e = &r.extra;
        match c {
            Col::Name if r.members > 1 => format!("{} ({})", r.name, r.members),
            Col::Name => r.name.clone(),
            Col::Pid => r.pid.map(|p| p.to_string()).unwrap_or_default(),
            Col::Cpu => format::percent(r.cpu),
            Col::Memory => format::bytes(r.memory),
            Col::MemoryChange | Col::HandlesChange | Col::ThreadsChange => {
                let Some(change) = e.change else {
                    return text::new_process().into();
                };
                if c == Col::MemoryChange {
                    let sign = match change.memory.signum() {
                        1 => "+",
                        -1 => "-",
                        _ => "",
                    };
                    // The difference between two u64 samples fits in u64 in either direction.
                    format!("{sign}{}", format::bytes(change.memory.unsigned_abs() as u64))
                } else {
                    let n = if c == Col::HandlesChange { change.handles } else { change.threads };
                    if n > 0 { format!("+{n}") } else { n.to_string() }
                }
            }
            Col::Io => format::rate(r.io_bps),
            Col::Gpu => format::percent(r.gpu),
            // unelevated Windows doesn't let a process's traffic be counted: "—", and the header says why
            Col::Net => r.net_bps.map_or_else(|| text::NO_VALUE.into(), format::bits),
            Col::Threads => e.threads.to_string(),
            Col::Handles => e.handles.to_string(),
            Col::Commit => format::bytes(e.commit),
            Col::PageFile => format::bytes(e.pagefile),
            Col::PageFaults => e.page_faults.to_string(),
            Col::DiskRead => format::rate(e.read_bps),
            Col::DiskWrite => format::rate(e.write_bps),
            // a group whose processes differ in class has no one to show
            Col::Priority => r.priority.map_or_else(|| text::NO_VALUE.into(), |p| text::priority_name(p).into()),
        }
    }
}

/// Points the table's selection at the selected row's new position after the rows changed,
/// without scrolling: a refresh must never move the view under the user's hands.
pub fn sync_selection(table: &mut TableState<ProcTable>, cx: &mut Context<TableState<ProcTable>>) {
    table.delegate_mut().prune();
    let d = table.delegate();
    let want = d
        .selection
        .cursor()
        .and_then(|k| d.rows.iter().position(|r| &r.key == k));
    match (want, table.selected_row()) {
        (Some(i), Some(j)) if i == j => {}
        (Some(i), _) => {
            table.set_selected_row(i, cx);
            table
                .vertical_scroll_handle
                .0
                .borrow_mut()
                .deferred_scroll_to_item = None;
        }
        (None, Some(_)) => {
            table.delegate_mut().selection.clear();
            table.clear_selection(cx);
        }
        (None, None) => {}
    }
}

/// Points the table's own selected row at the selection's cursor and scrolls it into view: after Shift+arrow and
/// Ctrl+A, where the user moved the cursor and is looking at it (`sync_selection` keeps the view still instead).
pub fn follow_cursor(table: &mut TableState<ProcTable>, cx: &mut Context<TableState<ProcTable>>) {
    let d = table.delegate();
    let at = d.selection.cursor().and_then(|k| d.rows.iter().position(|r| &r.key == k));
    if let Some(ix) = at
        && table.selected_row() != Some(ix)
    {
        table.set_selected_row(ix, cx);
    }
    cx.notify();
}

impl TableDelegate for ProcTable {
    fn columns_count(&self, _: &App) -> usize {
        self.columns.cols().len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let c = self.col(col_ix);
        let mut col = Column::new(c.key(), c.title()).width(px(self.columns.width(c)));
        if col_ix > 0 {
            col = col.text_right();
        }
        // a load cell is filled edge to edge, so it keeps its padding inside (see `render_td`)
        if c.heat() {
            col = col.p_0();
        }
        // the name keeps its place: the table needs it first (`ColumnSet::moved`)
        col = col.movable(!c.pinned());
        let key = c.sort();
        col = col.sortable();
        // the header shows the sort of the last run, or the default one
        if key == self.view.sort.key {
            col = if self.view.sort.desc { col.descending() } else { col.ascending() };
        }
        col
    }

    /// As the default header, plus a tooltip on I/O: its counters are not disk-only, and the name alone can't say so.
    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let c = self.col(col_ix);
        let total = self.column_total(c);
        let net_counted = self.snap.as_ref().is_some_and(|s| s.net_per_process);
        let (text, muted) = (self.palette.text, self.palette.text_secondary);
        div()
            .id(c.key())
            .size_full()
            .cursor_pointer()
            // the whole header sorts, not only the kit's small arrow (the user, 2026-12-18), as in Task Manager
            .on_click(cx.listener(move |table, _, _, cx| {
                table.delegate_mut().header_sort(col_ix);
                // the header's arrow is the table's own column state: read the columns again
                table.refresh(cx);
                let t = cx.entity();
                cx.defer(move |cx| t.update(cx, sync_selection));
            }))
            .when(c.heat(), |el| el.pl(CELL_PAD))
            .map(|el| match total {
                Some(total) => el.child(
                    v_flex()
                        .size_full()
                        .justify_center()
                        .items_end()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(text).child(total))
                        .child(div().text_xs().text_color(muted).child(c.title())),
                ),
                // a one-line title sits in the middle of the header's height, as the two-line ones do
                None => el.flex().items_center().child(c.title()),
            })
            .when(c.sort() == SortKey::Io, |el| {
                el.tooltip(|window, cx| Tooltip::new(text::col_io_tooltip()).build(window, cx))
            })
            .when(c.sort() == SortKey::Net && !net_counted, |el| {
                el.tooltip(|window, cx| Tooltip::new(text::col_network_tooltip()).build(window, cx))
            })
    }

    /// A selected row that is not the table's own current one is washed with the accent, so a set of rows reads as one.
    /// The clicks come here too: the table handles a plain click itself, and a Ctrl or Shift click is left to this.
    fn render_tr(
        &mut self,
        row_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> Stateful<Div> {
        let picked = self
            .rows
            .get(row_ix)
            .is_some_and(|r| self.selection.contains(&r.key) && self.selection.cursor() != Some(&r.key));
        let wash = self.palette.accent.opacity(0.16);
        // a row on its way to its place, or new, or leaving: how far from its place, and how visible
        let key = self.rows.get(row_ix).map(|r| &r.key);
        let off = key.map_or(0.0, |k| self.anim.offset(k));
        let entering = key.and_then(|k| self.anim.entering_look(k));
        let leaving = key.and_then(|k| self.anim.leaving_look(k));
        let accent = self.palette.accent;
        div()
            .id(("row", row_ix))
            .when(picked, |el| el.bg(wash))
            .when(off != 0.0, |el| el.relative().top(px(off)))
            .when_some(entering, |el, (opacity, wash)| {
                el.opacity(opacity).when(wash > 0.0, |el| el.bg(accent.opacity(wash)))
            })
            .when_some(leaving, |el, (opacity, slide)| el.relative().left(px(slide)).opacity(opacity))
            .on_mouse_move(cx.listener(move |table, _: &MouseMoveEvent, _, _| table.delegate_mut().pointer_over(row_ix)))
            .on_click(cx.listener(move |table, e: &ClickEvent, _, cx| {
                let m = e.modifiers();
                table.delegate_mut().click(row_ix, m.secondary(cx), m.shift);
                sync_selection(table, cx);
                cx.notify();
            }))
    }

    /// A header was dragged to another place: the column set follows, and keeps the name first. The table has moved its
    /// own columns already when this returns, so a move the set refuses is put right by reading the columns again.
    fn move_column(&mut self, col_ix: usize, to_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        let next = self.columns.moved(col_ix, to_ix);
        let kept = next != self.columns;
        self.columns = next;
        if !kept {
            let table = cx.entity();
            cx.defer(move |cx| table.update(cx, |t, cx| t.refresh(cx)));
        }
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        let key = self.col(col_ix).sort();
        self.view.sort = match sort {
            ColumnSort::Ascending => Sort { key, desc: false },
            ColumnSort::Descending => Sort { key, desc: true },
            _ => Sort::default(),
        };
        self.refresh(Cause::Sort);
        // The table is mid-update here; fix the selection once it is done.
        let table = cx.entity();
        cx.defer(move |cx| table.update(cx, sync_selection));
    }

    fn render_td(
        &mut self,
        row_ix: usize,
        col_ix: usize,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        if col_ix != 0 {
            let c = self.col(col_ix);
            let t = self.rows.get(row_ix).map_or(0.0, |r| self.heat(r, c));
            let cell = div()
                .text_color(self.palette.text)
                // tabular digits: numbers in a column line up and don't jiggle as they change
                .font_features(crate::text::tabular_digits());
            if !c.heat() {
                return cell.child(self.cell_text(row_ix, col_ix)).into_any_element();
            }
            // the chart at the left of the cell, the number at its right
            let spark = self.spark(row_ix, c);
            let line = self.palette.text.opacity(0.4);
            return cell
                .size_full()
                .flex()
                .items_center()
                .when(spark.is_none(), |el| el.justify_end())
                .when(spark.is_some(), |el| el.justify_between())
                .px(CELL_PAD)
                .when_some(heat::fill(t, self.palette.dark), |el, bg| el.bg(bg))
                .when_some(spark, |el, series| {
                    el.child(div().w(px(SPARK_W)).h(px(18.)).flex_none().child(columns(series, line)))
                })
                .child(self.cell_text(row_ix, col_ix))
                .into_any_element();
        }
        let Some(row) = self.rows.get(row_ix) else {
            return div().into_any_element();
        };
        // a section's heading: its name and how many processes it holds, no icon, nothing to expand
        if matches!(row.key, RowKey::Section(_)) {
            return div()
                .size_full()
                .flex()
                .items_end()
                .pb_1()
                .ml(px(6.))
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(self.palette.text_secondary)
                .child(self.cell_text(row_ix, 0))
                .into_any_element();
        }
        let icon = self
            .icons
            .get(row.exe.as_ref().unwrap_or(&*crate::icons::GENERIC_EXE));
        let muted = cx.theme().muted_foreground;

        let toggle = if row.expandable {
            let key = row.key.clone();
            div()
                .id(("toggle", row_ix))
                .size_4()
                .flex_none()
                .flex()
                .items_center()
                .justify_center()
                .cursor_pointer()
                .child(
                    Icon::new(if row.expanded {
                        IconName::ChevronDown
                    } else {
                        IconName::ChevronRight
                    })
                    .xsmall(),
                )
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |table, _: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        table.delegate_mut().toggle(&key);
                        sync_selection(table, cx);
                        cx.notify();
                    }),
                )
                .into_any_element()
        } else {
            div().size_4().flex_none().into_any_element()
        };
        let picture = match icon {
            Some(image) => img(image).size_4().flex_none().into_any_element(),
            None => div()
                .size_4()
                .flex_none()
                .rounded_sm()
                .bg(cx.theme().muted)
                .into_any_element(),
        };

        let selected = self.selection.contains(&row.key);
        let accent = self.palette.accent;
        let content = h_flex()
            .size_full()
            .ml(px(6.))
            .gap_1p5()
            .pl(px(row.depth as f32 * 16.0))
            .overflow_hidden()
            .child(toggle)
            .child(picture)
            .child(div().truncate().child(row.name.clone()))
            // Task Manager's green leaf: efficiency mode is on
            .when(row.efficiency, |el| {
                el.child(
                    Icon::new(IconName::Info)
                        .path("icons/leaf.svg")
                        .xsmall()
                        .text_color(self.metrics.disk)
                        .flex_none(),
                )
            })
            // The collector suspects this process is leaking: the sign says so, its tooltip says what.
            .when_some(row.leak, |el, kind| {
                el.child(
                    div()
                        .id(format!("leak-{:?}", row.key))
                        .flex_none()
                        .text_color(self.metrics.warm)
                        .child("⚠")
                        .tooltip(move |window, cx| Tooltip::new(text::leak_tooltip(kind)).build(window, cx)),
                )
            })
            .when(row.members > 1, |el| {
                el.child(
                    div()
                        .flex_none()
                        .text_color(muted)
                        .child(format!("({})", row.members)),
                )
            });
        // rustyfiles' selection pill at the left edge of the selected row. It lives outside `content`, whose
        // overflow_hidden would clip it.
        div()
            .relative()
            .size_full()
            .when(selected, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(px(5.))
                        .bottom(px(5.))
                        .w(px(3.))
                        .rounded(px(1.5))
                        .bg(accent),
                )
            })
            .child(content)
            .into_any_element()
    }

    fn visible_rows_changed(&mut self, visible: Range<usize>, _: &mut Window, _: &mut Context<TableState<Self>>) {
        self.visible = visible;
    }

    fn cell_label(&self, row_ix: usize, col_ix: usize, _: &App) -> Option<SharedString> {
        Some(self.cell_text(row_ix, col_ix).into())
    }

    fn context_menu(
        &mut self,
        row_ix: usize,
        menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> PopupMenu {
        let Some(row) = self.rows.get(row_ix) else {
            return menu;
        };
        if matches!(row.key, RowKey::Section(_)) {
            return menu;
        }
        let group = matches!(row.key, RowKey::App(_));
        // a right click inside a set of rows acts on the whole set; the single-program entries then have no one row
        let many = self.selection.is_multi() && self.selection.contains(&row.key);
        let efficient = if many { self.selected_rows().all(|r| r.efficiency) } else { row.efficiency };
        let mut menu = if !many && is_explorer_exe(row.exe.as_deref().map(std::path::PathBuf::as_path)) {
            menu.menu(text::restart(), Box::new(RestartExplorer))
        } else {
            menu
        };
        menu = menu
            .menu(
                if many {
                    text::end_selected()
                } else if group {
                    text::end_app()
                } else {
                    text::end_task()
                },
                Box::new(EndTask),
            )
            .menu(text::end_process_tree(), Box::new(EndTree))
            .menu_with_check(text::efficiency_mode(), efficient, Box::new(Efficiency))
            .separator()
            .menu_with_disabled(
                text::open_file_location(),
                Box::new(OpenLocation),
                many || row.exe.is_none(),
            )
            .menu_with_disabled(text::search_online(), Box::new(SearchOnline), many)
            .menu_with_disabled(text::properties(), Box::new(Properties), many || row.exe.is_none())
            .menu_with_disabled(text::who_is_using(), Box::new(FileLockers), many || row.exe.is_none());
        // remembered rules are per app: offered only for one row whose program file is known to name it
        if !many
            && let Some(name) = row.exe.as_ref().and_then(|e| e.file_name()).map(|f| f.to_string_lossy().to_lowercase())
        {
            let rule = crate::rules::rule_for(&self.rules, &name);
            menu = menu
                .separator()
                .menu_with_check(
                    text::rule_efficiency(),
                    rule.is_some_and(|r| r.efficiency),
                    Box::new(RuleEfficiency),
                )
                .menu_with_check(text::priority_idle(), rule.is_some_and(|r| r.priority == Some(PriorityRule::Idle)), Box::new(SetRulePriority(PriorityRule::Idle)))
                .menu_with_check(text::priority_below_normal(), rule.is_some_and(|r| r.priority == Some(PriorityRule::BelowNormal)), Box::new(SetRulePriority(PriorityRule::BelowNormal)))
                .menu_with_check(text::priority_normal(), rule.is_some_and(|r| r.priority == Some(PriorityRule::Normal)), Box::new(SetRulePriority(PriorityRule::Normal)))
                .menu_with_check(text::priority_above_normal(), rule.is_some_and(|r| r.priority == Some(PriorityRule::AboveNormal)), Box::new(SetRulePriority(PriorityRule::AboveNormal)))
                .menu_with_check(text::priority_high(), rule.is_some_and(|r| r.priority == Some(PriorityRule::High)), Box::new(SetRulePriority(PriorityRule::High)))
                .label(text::rule_removal_note());
        }
        menu
    }
}

/// The sort after a click on `key`'s header while the table is sorted by `now`.
pub fn next_sort(now: Sort, key: SortKey) -> Sort {
    if now.key == key {
        Sort { key, desc: !now.desc }
    } else {
        Sort { key, desc: key != SortKey::Name }
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{Cause, ProcTable};
    use crate::icons::IconCache;
    use crate::procs::anim::POINTER_IDLE;
    use crate::procs::model::{RowKey, Sort, SortKey, ViewMode};
    use crate::snapshot::{ProcInfo, ProcKey, Snapshot};

    fn p(pid: u32, cpu: f32) -> ProcInfo {
        ProcInfo {
            pid,
            parent: None,
            name: format!("p{pid}.exe"),
            exe: Some(Arc::new(PathBuf::from(format!("C:\\Apps\\p{pid}.exe")))),
            description: None,
            efficiency: false,
            has_window: false,
            windows_component: false,
            start_time: pid as u64,
            cpu,
            memory: 0,
            io_bps: 0,
            gpu: 0.0,
            net_bps: None,
            io_read_bps: 0,
            io_write_bps: 0,
            handles: 0,
            page_faults: 0,
            private_bytes: 0,
            pagefile_bytes: 0,
            threads: 1,
            base_priority: 8,
            leak: None,
        }
    }

    fn snap(procs: Vec<ProcInfo>) -> Arc<Snapshot> {
        Arc::new(Snapshot {
            taken: Instant::now(),
            procs,
            threads: 0,
            handles: 0,
            net_per_process: false,
            cpu_total: 0.0,
            mem_used: 0,
            mem_total: 0,
            devices: Default::default(),
            mem_committed: None,
            mem_cached: None,
            uptime_secs: 0,
            collect_ms: 0,
            power: Default::default(),
        })
    }

    fn key(pid: u32) -> RowKey {
        RowKey::Proc(ProcKey { pid, start_time: pid as u64 })
    }

    /// A list view sorted by CPU, heaviest first, with 20 rows on screen and animations on.
    fn table() -> ProcTable {
        let (icons, _rx) = IconCache::new();
        let mut t = ProcTable::new(icons);
        t.view.mode = ViewMode::List;
        t.view.sort = Sort { key: SortKey::Cpu, desc: true };
        t.visible = 0..20;
        t.anim.set_animate(true);
        t
    }

    fn feed(t: &mut ProcTable, procs: Vec<ProcInfo>, cause: Cause) {
        t.set_snapshot(snap(procs));
        t.refresh(cause);
    }

    fn pids(t: &ProcTable) -> Vec<u32> {
        t.rows.iter().map(|r| r.pid.unwrap()).collect()
    }

    #[test]
    fn a_baseline_compares_the_whole_sample_and_sorts_signed_changes() {
        let mut t = table();
        t.toggle_baseline();
        assert!(t.view.baseline.is_none());
        let mut a = p(1, 0.);
        let mut b = p(2, 0.);
        a.memory = 8192;
        a.threads = 4;
        b.handles = 20;
        t.view.filter = "p1".into();
        feed(&mut t, vec![a.clone(), b.clone()], Cause::Reset);
        t.toggle_baseline();
        assert_eq!(t.cell_text(0, 4), "0");
        t.view.filter.clear();
        a.memory -= 1024;
        a.handles += 3;
        a.threads -= 2;
        b.memory += 4096;
        b.handles -= 1;
        b.threads += 2;
        feed(&mut t, vec![a, b, p(3, 0.)], Cause::Reset);
        assert_eq!(pids(&t), [2, 1, 3]);
        assert_eq!(t.cell_text(0, 3), format!("+{}", crate::format::bytes(4096)));
        assert_eq!(t.cell_text(1, 3), format!("-{}", crate::format::bytes(1024)));
        assert_eq!(t.cell_text(1, 4), "+3");
        assert_eq!(t.cell_text(1, 5), "-2");
        assert_eq!(t.cell_text(2, 3), crate::text::new_process());
        t.header_sort(4);
        assert_eq!(pids(&t), [1, 2, 3]);
        t.header_sort(5);
        assert_eq!(pids(&t), [2, 1, 3]);
        t.header_sort(5);
        assert_eq!(pids(&t), [1, 2, 3]);
    }

    #[test]
    fn comparison_tracks_pid_reuse_and_clear_restores_the_previous_layout() {
        use crate::procs::columns::Col;

        let mut t = table();
        t.view.mode = ViewMode::Types;
        t.columns = t.columns.toggled(Col::Threads);
        let saved = (t.view.mode, t.view.sort, t.columns.clone());
        feed(&mut t, vec![p(1, 0.), p(2, 0.)], Cause::Reset);
        t.toggle_baseline();
        assert_eq!(t.view.mode, ViewMode::List);
        t.view.baseline.as_mut().unwrap().new_only = true;
        t.rebuild();
        assert!(t.rows.is_empty());
        let mut other = p(2, 0.);
        other.start_time += 1;
        feed(&mut t, vec![p(1, 0.), other], Cause::Snapshot);
        assert_eq!(pids(&t), [2]);
        assert!(t.reveal(p(1, 0.).key()));
        assert_eq!(pids(&t), [1, 2]);
        t.header_sort(4);
        t.toggle_baseline();
        assert!(t.view.baseline.is_none());
        assert_eq!((t.view.mode, t.view.sort, t.columns.clone()), saved);
        assert!(t.rows.iter().all(|row| row.extra.change.is_none()));
    }

    /// The pointer rests over the table, and has moved just now.
    fn pointer_busy(t: &mut ProcTable) {
        t.pointer_over(1);
    }

    fn pointer_rested(t: &mut ProcTable) {
        t.pointer_over(1);
        t.pointer.at = Instant::now() - POINTER_IDLE - Duration::from_millis(50);
    }

    /// Runs the animator's clock for `ms` milliseconds in 16 ms frames.
    fn run(t: &mut ProcTable, ms: u64) {
        let base = Instant::now();
        for i in 0..=ms / 16 {
            t.tick(base + Duration::from_millis(i * 16));
        }
    }

    #[test]
    fn a_tile_sort_brings_back_the_column_with_its_saved_width() {
        use crate::procs::columns::{Col, ColumnSet};
        let mut t = table();
        let mut columns = ColumnSet::from_keys(["name", "gpu", "cpu", "pid"]);
        columns.resized([310., 90., 125., 85.]);
        t.set_columns(columns.toggled(Col::Cpu));
        let sort = Sort { key: SortKey::Cpu, desc: true };
        t.sort_from_tile(sort);
        assert_eq!(t.columns.cols(), &[Col::Name, Col::Gpu, Col::Pid, Col::Cpu]);
        assert_eq!(t.columns.width(Col::Cpu), 125.);

        let mut reopened = table();
        reopened.view.sort = t.view.sort;
        reopened.set_columns(ColumnSet::from_keys(t.columns.keys()));
        assert_eq!(reopened.view.sort, sort);

        t.sort_from_tile(Sort { key: SortKey::Gpu, desc: true });
        assert_eq!(t.columns.cols(), &[Col::Name, Col::Gpu, Col::Pid, Col::Cpu]);
    }

    #[test]
    fn an_optional_column_shows_its_counter_and_hiding_the_sorted_column_goes_back_to_the_name() {
        use crate::procs::columns::{Col, ColumnSet};
        let mut t = table();
        feed(&mut t, vec![ProcInfo { threads: 7, handles: 123, ..p(1, 1.0) }, p(2, 2.0)], Cause::Reset);
        t.set_columns(ColumnSet::default().toggled(Col::Threads).toggled(Col::Handles));
        let at = |c: Col| t.columns.cols().iter().position(|x| *x == c).unwrap();
        let row_of_1 = t.rows.iter().position(|r| r.pid == Some(1)).unwrap();
        assert_eq!(t.cell_text(row_of_1, at(Col::Threads)), "7");
        assert_eq!(t.cell_text(row_of_1, at(Col::Handles)), "123");
        // sorted by a shown column: kept
        t.view.sort = Sort { key: SortKey::Threads, desc: true };
        t.set_columns(t.columns.clone().toggled(Col::Pid));
        assert_eq!(t.view.sort.key, SortKey::Threads);
        // the sorted column is hidden: the table is sorted by the name again, so the header says what the rows do
        t.set_columns(t.columns.clone().toggled(Col::Threads));
        assert_eq!(t.view.sort, Sort::default());
        assert_eq!(pids(&t), vec![1, 2]);
    }

    #[test]
    fn the_palette_reveals_a_process_by_pid_and_start_time_and_clears_the_search() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        t.view.filter = "p2".into();
        t.refresh(Cause::Reset);
        assert_eq!(pids(&t), vec![2]);
        let k3 = ProcKey { pid: 3, start_time: 3 };
        assert!(t.reveal(k3));
        assert_eq!(pids(&t), vec![1, 2, 3], "the search is gone");
        assert_eq!(t.selection.cursor(), Some(&key(3)));
        assert_eq!(t.selection.len(), 1);
        // PID 3 reused by a newer process: the old result finds nothing and selects nothing
        feed(&mut t, vec![ProcInfo { start_time: 99, ..p(3, 1.0) }], Cause::Reset);
        t.selection.clear();
        assert!(!t.reveal(k3));
        assert!(t.selection.is_empty());
    }

    #[test]
    fn revealing_a_process_inside_a_closed_group_opens_the_group() {
        let mut t = table();
        t.view.mode = ViewMode::Types;
        // two processes of one program: one row for the program, its processes under it
        let a = ProcInfo { exe: Some(Arc::new(PathBuf::from(r"C:\Apps\same.exe"))), ..p(1, 1.0) };
        let b = ProcInfo { exe: Some(Arc::new(PathBuf::from(r"C:\Apps\same.exe"))), ..p(2, 2.0) };
        feed(&mut t, vec![a, b], Cause::Reset);
        assert!(t.rows.iter().all(|r| !matches!(&r.key, RowKey::Proc(_))), "closed: only the program's row");
        assert!(t.reveal(ProcKey { pid: 2, start_time: 2 }));
        assert!(t.rows.iter().any(|r| r.key == key(2)));
        assert_eq!(t.selection.cursor(), Some(&key(2)));
    }

    #[test]
    fn a_reorder_waits_while_the_pointer_is_busy_on_the_rows() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        assert_eq!(pids(&t), vec![1, 2, 3]);
        pointer_busy(&mut t);
        // 3 is now the busiest, but the ranks hold; the numbers are the new ones
        feed(&mut t, vec![p(1, 2.0), p(2, 5.0), p(3, 8.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1, 2, 3]);
        assert!(t.held);
        assert_eq!(t.rows[2].cpu, 8.0);
        // the pointer rests: the next refresh puts them in order
        pointer_rested(&mut t);
        feed(&mut t, vec![p(1, 2.0), p(2, 5.0), p(3, 8.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![3, 2, 1]);
        assert!(!t.held);
    }

    #[test]
    fn a_pointer_resting_on_a_selected_row_holds_the_order() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        t.selection.select_only(&key(2));
        // rested a long time, over row 1 (which is process 2)
        pointer_rested(&mut t);
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1, 2], "held: the pointer is on the selected row");
        assert!(t.held);
    }

    #[test]
    fn a_header_click_turns_its_own_order_round_and_starts_others_as_task_manager() {
        use super::next_sort;
        let by_name = Sort::default();
        assert_eq!(next_sort(by_name, SortKey::Cpu), Sort { key: SortKey::Cpu, desc: true });
        assert_eq!(next_sort(Sort { key: SortKey::Cpu, desc: true }, SortKey::Cpu), Sort { key: SortKey::Cpu, desc: false });
        assert_eq!(next_sort(Sort { key: SortKey::Cpu, desc: true }, SortKey::Name), Sort { key: SortKey::Name, desc: false });
        let mut t = table();
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Reset);
        let cpu = t.columns.cols().iter().position(|c| c.sort() == SortKey::Cpu).unwrap();
        t.view.sort = by_name;
        t.header_sort(cpu);
        assert_eq!(pids(&t), vec![2, 1]);
    }

    #[test]
    fn a_frozen_order_keeps_the_rows_in_place_with_fresh_numbers() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        t.order_frozen = true;
        // the pointer is nowhere near the table, yet nothing moves; the numbers are the new ones
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1, 2]);
        assert_eq!(t.rows[0].cpu, 1.0);
        assert!(t.held);
        // let go: the next refresh sorts them
        t.order_frozen = false;
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![2, 1]);
    }

    #[test]
    fn a_new_busy_process_waits_behind_the_rows_held_in_place() {
        for frozen in [false, true] {
            let mut t = table();
            feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
            if frozen {
                t.order_frozen = true;
            } else {
                pointer_busy(&mut t);
            }
            let sample = || vec![p(1, 8.0), p(2, 5.0), p(3, 12.0)];
            feed(&mut t, sample(), Cause::Snapshot);
            assert_eq!(pids(&t), vec![1, 2, 3]);
            assert_eq!(t.rows[0].cpu, 8.0);
            assert!(t.held);

            t.order_frozen = false;
            pointer_rested(&mut t);
            feed(&mut t, sample(), Cause::Snapshot);
            assert_eq!(pids(&t), vec![3, 1, 2]);
            assert!(!t.held);
        }
    }

    #[test]
    fn a_new_row_already_at_the_end_does_not_report_sorting_held() {
        let mut t = table();
        t.order_frozen = true;
        feed(&mut t, vec![p(1, 9.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1, 2]);
        assert!(!t.held);
    }

    #[test]
    fn with_the_pointer_outside_the_table_rows_reorder_and_slide() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![2, 1]);
        assert!(!t.held);
        // each is drawn from where it was
        assert!((t.anim.offset(&key(2)) - crate::procs::anim::ROW_H).abs() < 1e-3);
        assert!((t.anim.offset(&key(1)) + crate::procs::anim::ROW_H).abs() < 1e-3);
    }

    #[test]
    fn choosing_a_sort_reorders_at_once_whatever_the_pointer_does() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        pointer_busy(&mut t);
        t.view.sort = Sort { key: SortKey::Cpu, desc: false };
        t.refresh(Cause::Sort);
        assert_eq!(pids(&t), vec![3, 2, 1]);
        assert!(!t.held);
        // row 2 stays; the others slide
        assert_eq!(t.anim.offset(&key(2)), 0.0);
        assert!(t.anim.offset(&key(1)) != 0.0);
    }

    #[test]
    fn rows_off_screen_jump_instead_of_sliding() {
        let mut t = table();
        t.visible = 0..1;
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 1.0), p(2, 5.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![2, 1]);
        assert_eq!((t.anim.offset(&key(1)), t.anim.offset(&key(2))), (0.0, 0.0), "row 1 is off screen");
    }

    #[test]
    fn a_view_change_moves_nothing() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        t.view.sort = Sort { key: SortKey::Cpu, desc: false };
        t.refresh(Cause::Reset);
        assert_eq!(pids(&t), vec![2, 1]);
        assert_eq!((t.anim.offset(&key(1)), t.anim.offset(&key(2))), (0.0, 0.0));
    }

    #[test]
    fn a_new_process_enters_and_the_rows_under_it_make_room() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(3, 1.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1, 2, 3]);
        assert!(t.anim.entering_look(&key(2)).is_some());
        assert!(t.anim.entering_look(&key(1)).is_none());
        // 3 came from a row higher
        assert!((t.anim.offset(&key(3)) + crate::procs::anim::ROW_H).abs() < 1e-3);
    }

    #[test]
    fn the_first_rows_are_not_announced_as_new() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Snapshot);
        assert!(t.anim.entering_look(&key(1)).is_none());
    }

    #[test]
    fn a_process_that_ended_fades_out_in_its_place_and_then_the_rows_close_up() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 9.0), p(3, 1.0)], Cause::Snapshot);
        // still in its place, fading, and not to be clicked
        assert_eq!(pids(&t), vec![1, 2, 3]);
        assert!(t.anim.is_leaving(&key(2)));
        t.click(1, false, false);
        assert!(t.selection.is_empty(), "a row that is leaving can't be picked");
        // 140 ms later it is gone, and row 3 comes up from where it was
        run(&mut t, 200);
        assert_eq!(pids(&t), vec![1, 3]);
        assert!(!t.anim.is_leaving(&key(2)));
    }

    #[test]
    fn a_row_that_ended_and_one_that_came_in_one_refresh() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 9.0), p(3, 1.0), p(4, 0.5)], Cause::Snapshot);
        // 2 stays where it was (fading), 4 is new at the end
        assert_eq!(pids(&t), vec![1, 2, 3, 4]);
        run(&mut t, 200);
        assert_eq!(pids(&t), vec![1, 3, 4]);
    }

    #[test]
    fn with_animations_off_a_row_that_ended_is_gone_at_once() {
        let mut t = table();
        t.anim.set_animate(false);
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0)], Cause::Reset);
        feed(&mut t, vec![p(1, 9.0)], Cause::Snapshot);
        assert_eq!(pids(&t), vec![1]);
        assert_eq!(t.anim.offset(&key(1)), 0.0);
    }

    #[test]
    fn a_held_order_still_shows_new_rows_and_drops_ended_ones() {
        let mut t = table();
        feed(&mut t, vec![p(1, 9.0), p(2, 5.0), p(3, 1.0)], Cause::Reset);
        pointer_busy(&mut t);
        // 3 would lead now; 2 has ended; 4 is new
        feed(&mut t, vec![p(1, 2.0), p(3, 8.0), p(4, 0.5)], Cause::Snapshot);
        assert!(t.held);
        // 1 and 3 keep their ranks, the ghost of 2 stays between them, the new one comes after the ranked
        assert_eq!(pids(&t), vec![1, 2, 3, 4]);
        run(&mut t, 200);
        assert_eq!(pids(&t), vec![1, 3, 4]);
    }
}
