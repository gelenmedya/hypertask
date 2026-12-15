//! The process table: a `TableDelegate` over the rows built from the latest snapshot.

use std::sync::Arc;

use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::table::{Column, ColumnSort, TableDelegate, TableState};
use gpui_kit::component::tooltip::Tooltip;
use gpui_kit::component::{ActiveTheme as _, Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::heat;
use super::model::{Row, RowKey, Sort, SortKey, ViewState, build_rows, hold_order};
use super::view::{Efficiency, EndTask, EndTree, FileLockers, OpenLocation, Properties, RuleEfficiency, SearchOnline};
use crate::format;
use crate::icons::IconCache;
use crate::look::palette::{MetricColors, Palette, metric_colors};
use crate::rules::{PriorityRule, Rule, SetRulePriority};
use crate::snapshot::Snapshot;
use crate::text;

/// The table's own cell padding at its size (gpui-component's `Size::Medium`), kept inside the filled load cells.
const CELL_PAD: Pixels = px(8.);
const HEAT_COLUMNS_START: usize = 2;

/// CPU, memory, I/O, GPU and network: the columns whose cells are filled by load.
fn is_heat_column(col_ix: usize) -> bool {
    (HEAT_COLUMNS_START..=6).contains(&col_ix)
}

struct ColumnDef {
    key: &'static str,
    title: fn() -> &'static str,
    width: f32,
    sort: Option<SortKey>,
}

const COLUMNS: [ColumnDef; 7] = [
    ColumnDef {
        key: "name",
        title: text::col_name,
        width: 300.0,
        sort: Some(SortKey::Name),
    },
    ColumnDef {
        key: "pid",
        title: text::col_pid,
        width: 80.0,
        sort: Some(SortKey::Pid),
    },
    ColumnDef {
        key: "cpu",
        title: text::col_cpu,
        width: 90.0,
        sort: Some(SortKey::Cpu),
    },
    ColumnDef {
        key: "mem",
        title: text::col_memory,
        width: 110.0,
        sort: Some(SortKey::Memory),
    },
    ColumnDef {
        key: "io",
        title: text::col_io,
        width: 110.0,
        sort: Some(SortKey::Io),
    },
    ColumnDef {
        key: "gpu",
        title: text::col_gpu,
        width: 90.0,
        sort: Some(SortKey::Gpu),
    },
    ColumnDef {
        key: "net",
        title: text::col_network,
        width: 100.0,
        sort: Some(SortKey::Net),
    },
];

pub struct ProcTable {
    pub snap: Option<Arc<Snapshot>>,
    pub view: ViewState,
    pub rows: Vec<Row>,
    /// The selected row by identity, so it stays selected while rows move between refreshes.
    pub selected: Option<RowKey>,
    pub icons: IconCache,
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
            // the view and sort of the last time (issue 18); the first time, Windows 11's default: apps, background
            // processes and Windows' own, each by its program name
            view: {
                let saved = crate::state::loaded().processes;
                ViewState { mode: saved.mode(), sort: saved.sort(), ..ViewState::default() }
            },
            rows: Vec::new(),
            selected: None,
            icons,
            palette: Palette::dark(None),
            metrics: metric_colors(true),
            rules: Vec::new(),
        }
    }

    pub fn rebuild(&mut self) {
        self.rows = match &self.snap {
            Some(s) => build_rows(s, &self.view),
            None => Vec::new(),
        };
    }

    /// As `rebuild`, with the rows kept in their places (Ctrl held, see `hold_order`).
    pub fn rebuild_held(&mut self) {
        let fresh = match &self.snap {
            Some(s) => build_rows(s, &self.view),
            None => Vec::new(),
        };
        self.rows = hold_order(&self.rows, fresh);
    }

    pub fn selected_row(&self) -> Option<&Row> {
        let key = self.selected.as_ref()?;
        self.rows.iter().find(|r| &r.key == key)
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

    /// How much of a load column's fill a row gets, 0..=1 (`heat`); 0 for the other columns.
    fn heat(&self, r: &Row, col_ix: usize) -> f32 {
        let mem_total = self.snap.as_ref().map_or(0, |s| s.mem_total);
        match col_ix {
            2 => heat::cpu(r.cpu),
            3 => heat::memory(r.memory, mem_total),
            4 => heat::io(r.io_bps),
            5 => heat::gpu(r.gpu),
            6 => r.net_bps.map_or(0.0, heat::net),
            _ => 0.0,
        }
    }

    /// The machine's total over a load column, shown above its name as in Windows' Task Manager: "46%" over "CPU".
    fn column_total(&self, col_ix: usize) -> Option<String> {
        let s = self.snap.as_ref()?;
        match col_ix {
            2 => Some(format::percent(s.cpu_total)),
            3 if s.mem_total > 0 => Some(format::percent((s.mem_used as f64 / s.mem_total as f64 * 100.0) as f32)),
            4 => Some(format::rate(if s.disk_per_process {
                s.procs.iter().filter_map(|p| p.disk_bps).sum()
            } else {
                s.procs.iter().map(|p| p.io_bps).sum()
            })),
            5 => s.devices.gpu.map(format::percent),
            // the whole machine's traffic, from the adapters' counters: known even unelevated
            6 => s
                .devices
                .net_rx_bps
                .zip(s.devices.net_tx_bps)
                .map(|(rx, tx)| format::bits((rx + tx) * 8)),
            _ => None,
        }
    }

    fn cell_text(&self, row_ix: usize, col_ix: usize) -> String {
        let Some(r) = self.rows.get(row_ix) else {
            return String::new();
        };
        if let RowKey::Section(kind) = r.key {
            return if col_ix == 0 { text::section(kind, r.members as usize) } else { String::new() };
        }
        match col_ix {
            0 if r.members > 1 => format!("{} ({})", r.name, r.members),
            0 => r.name.clone(),
            1 => r.pid.map(|p| p.to_string()).unwrap_or_default(),
            2 => format::percent(r.cpu),
            3 => format::bytes(r.memory),
            4 => format::rate(r.io_bps),
            5 => format::percent(r.gpu),
            // unelevated Windows doesn't let a process's traffic be counted: "—", and the header says why
            6 => r.net_bps.map_or_else(|| text::NO_VALUE.into(), format::bits),
            _ => text::NO_VALUE.into(),
        }
    }
}

/// Points the table's selection at the selected row's new position after the rows changed,
/// without scrolling: a refresh must never move the view under the user's hands.
pub fn sync_selection(table: &mut TableState<ProcTable>, cx: &mut Context<TableState<ProcTable>>) {
    let d = table.delegate();
    let want = d
        .selected
        .as_ref()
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
            table.delegate_mut().selected = None;
            table.clear_selection(cx);
        }
        (None, None) => {}
    }
}

impl TableDelegate for ProcTable {
    fn columns_count(&self, _: &App) -> usize {
        COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let def = &COLUMNS[col_ix];
        let mut col = Column::new(def.key, (def.title)()).width(px(def.width));
        if col_ix > 0 {
            col = col.text_right();
        }
        // a load cell is filled edge to edge, so it keeps its padding inside (see `render_td`)
        if is_heat_column(col_ix) {
            col = col.p_0();
        }
        if let Some(key) = def.sort {
            col = col.sortable();
            // the header shows the sort the table opens with, the remembered one included
            if key == self.view.sort.key {
                col = if self.view.sort.desc { col.descending() } else { col.ascending() };
            }
        }
        col
    }

    /// As the default header, plus a tooltip on I/O: its counters are not disk-only, and the name alone can't say so.
    fn render_th(
        &mut self,
        col_ix: usize,
        _: &mut Window,
        _: &mut Context<TableState<Self>>,
    ) -> impl IntoElement {
        let def = &COLUMNS[col_ix];
        let total = self.column_total(col_ix);
        let net_counted = self.snap.as_ref().is_some_and(|s| s.net_per_process);
        let disk_counted = self.snap.as_ref().is_some_and(|s| s.disk_per_process);
        let (text, muted) = (self.palette.text, self.palette.text_secondary);
        let title = if def.sort == Some(SortKey::Io) && disk_counted {
            text::col_disk()
        } else {
            (def.title)()
        };
        div()
            .id(def.key)
            .size_full()
            .when(is_heat_column(col_ix), |el| el.pl(CELL_PAD))
            .map(|el| match total {
                Some(total) => el.child(
                    v_flex()
                        .size_full()
                        .justify_center()
                        .items_end()
                        .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).text_color(text).child(total))
                        .child(div().text_xs().text_color(muted).child(title)),
                ),
                None => el.child(title),
            })
            .when(def.sort == Some(SortKey::Io), |el| {
                let tip = if disk_counted {
                    text::col_disk_io_tooltip()
                } else {
                    text::col_io_tooltip()
                };
                el.tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
            })
            .when(def.sort == Some(SortKey::Net) && !net_counted, |el| {
                el.tooltip(|window, cx| Tooltip::new(text::col_network_tooltip()).build(window, cx))
            })
    }

    fn perform_sort(
        &mut self,
        col_ix: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<TableState<Self>>,
    ) {
        self.view.sort = match (COLUMNS[col_ix].sort, sort) {
            (Some(key), ColumnSort::Ascending) => Sort { key, desc: false },
            (Some(key), ColumnSort::Descending) => Sort { key, desc: true },
            _ => Sort::default(),
        };
        crate::state::save_processes(crate::state::Processes::from_model(self.view.mode, self.view.sort));
        self.rebuild();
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
            let t = self.rows.get(row_ix).map_or(0.0, |r| self.heat(r, col_ix));
            let cell = div()
                .text_color(self.palette.text)
                // tabular digits: numbers in a column line up and don't jiggle as they change
                .font_features(FontFeatures(Arc::new(vec![("tnum".into(), 1)])))
                .child(self.cell_text(row_ix, col_ix));
            if !is_heat_column(col_ix) {
                return cell.into_any_element();
            }
            return cell
                .size_full()
                .flex()
                .items_center()
                .justify_end()
                .px(CELL_PAD)
                .when_some(heat::fill(t, self.palette.dark), |el, bg| el.bg(bg))
                .into_any_element();
        }
        let Some(row) = self.rows.get(row_ix).cloned() else {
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

        let selected = self.selected.as_ref() == Some(&row.key);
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
        let mut menu = menu
            .menu(
                if group { text::end_app() } else { text::end_task() },
                Box::new(EndTask),
            )
            .menu(text::end_process_tree(), Box::new(EndTree))
            .menu_with_check(text::efficiency_mode(), row.efficiency, Box::new(Efficiency))
            .separator()
            .menu_with_disabled(
                text::open_file_location(),
                Box::new(OpenLocation),
                row.exe.is_none(),
            )
            .menu(text::search_online(), Box::new(SearchOnline))
            .menu_with_disabled(text::properties(), Box::new(Properties), row.exe.is_none())
            .menu_with_disabled(text::who_is_using(), Box::new(FileLockers), row.exe.is_none());
        // remembered rules are per app: offered only where the program file is known to name it
        if let Some(name) = row.exe.as_ref().and_then(|e| e.file_name()).map(|f| f.to_string_lossy().to_lowercase()) {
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
