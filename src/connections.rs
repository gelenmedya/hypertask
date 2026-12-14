//! The Connections tab: every TCP and UDP endpoint with its owning process, as `netstat -ano` shows it.
//! Read-only for now — closing a connection needs administrator rights. The list is read on a background
//! thread every few seconds, and only while the tab is shown, as the Services tab's is; being shown wakes
//! the reader at once, so the list is not empty until the next timer tick. Process names come
//! from the collector's snapshots, never from a query of our own per row.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::time::Duration;

use futures::channel::mpsc;
use futures::future::FutureExt;
use futures::select;
use futures::StreamExt;

use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{Icon, IconName, Sizable as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::look::Look;
use crate::look::palette::Palette;
use crate::snapshot::Snapshot;
use crate::text;
use crate::win::connections::{Connection, TcpState};

crate::actions!(connections, [SearchConnection]);

pub const CONTEXT: &str = "Connections";
const REFRESH: Duration = Duration::from_secs(3);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Process,
    Pid,
    Protocol,
    Local,
    Remote,
    State,
}

/// A column: its key, its title, its width and what it sorts by.
type ColumnDef = (&'static str, fn() -> &'static str, f32, Key);

const COLUMNS: [ColumnDef; 6] = [
    ("process", text::col_process, 220.0, Key::Process),
    ("pid", text::col_pid, 80.0, Key::Pid),
    ("protocol", text::col_protocol, 90.0, Key::Protocol),
    ("local", text::col_local, 240.0, Key::Local),
    ("remote", text::col_remote, 240.0, Key::Remote),
    ("state", text::col_status, 130.0, Key::State),
];

/// What identifies a connection across refreshes, for the selection to follow.
fn conn_key(c: &Connection) -> String {
    format!(
        "{}|{}|{}|{}",
        c.protocol.name(),
        c.local,
        c.remote.as_deref().unwrap_or_default(),
        c.pid
    )
}

#[derive(Clone)]
struct Row {
    conn: Connection,
    /// The owning program's display name from the latest snapshot; empty when it could not be read.
    process: String,
}

pub struct ConnectionTable {
    all: Vec<Connection>,
    rows: Vec<Row>,
    /// PID → display name, from the collector's snapshots.
    names: HashMap<u32, String>,
    filter: String,
    sort: (Key, bool),
    /// The selected connection by its key, so it stays selected while the list refreshes.
    selected: Option<String>,
    palette: Palette,
}

impl ConnectionTable {
    fn rebuild(&mut self) {
        let f = &self.filter;
        let mut rows: Vec<Row> = self
            .all
            .iter()
            .filter(|c| {
                f.is_empty()
                    || c.local.to_lowercase().contains(f)
                    || c.remote.as_deref().is_some_and(|r| r.to_lowercase().contains(f))
                    || c.pid.to_string().starts_with(f)
                    || self
                        .names
                        .get(&c.pid)
                        .is_some_and(|n| n.to_lowercase().contains(f))
            })
            .map(|c| Row {
                conn: c.clone(),
                process: self.names.get(&c.pid).cloned().unwrap_or_default(),
            })
            .collect();
        let (key, desc) = self.sort;
        rows.sort_by(|a, b| {
            let by_local = || a.conn.local.cmp(&b.conn.local).then(a.conn.pid.cmp(&b.conn.pid));
            let o = match key {
                Key::Process => a.process.to_lowercase().cmp(&b.process.to_lowercase()),
                Key::Pid => a.conn.pid.cmp(&b.conn.pid),
                Key::Protocol => a.conn.protocol.cmp(&b.conn.protocol),
                Key::Local => a.conn.local.cmp(&b.conn.local),
                Key::Remote => a
                    .conn
                    .remote
                    .cmp(&b.conn.remote)
                    .then_with(|| a.conn.local.cmp(&b.conn.local)),
                Key::State => a.conn.state.cmp(&b.conn.state),
            };
            let o = if desc { o.reverse() } else { o };
            if o == Ordering::Equal { by_local() } else { o }
        });
        self.rows = rows;
    }

    fn selected_row_data(&self) -> Option<&Row> {
        let key = self.selected.as_ref()?;
        self.rows.iter().find(|r| conn_key(&r.conn) == *key)
    }
}

/// The selection follows the selected connection to its new row without scrolling, as in the other tables.
fn sync_selection(table: &mut TableState<ConnectionTable>, cx: &mut Context<TableState<ConnectionTable>>) {
    let d = table.delegate();
    let want = d
        .selected
        .as_ref()
        .and_then(|k| d.rows.iter().position(|r| conn_key(&r.conn) == *k));
    match (want, table.selected_row()) {
        (Some(i), Some(j)) if i == j => {}
        (Some(i), _) => {
            table.set_selected_row(i, cx);
            table.vertical_scroll_handle.0.borrow_mut().deferred_scroll_to_item = None;
        }
        (None, Some(_)) => {
            table.delegate_mut().selected = None;
            table.clear_selection(cx);
        }
        (None, None) => {}
    }
}

fn state_text(state: Option<TcpState>) -> &'static str {
    state.map_or(text::NO_VALUE, text::tcp_state_text)
}

impl TableDelegate for ConnectionTable {
    fn columns_count(&self, _: &App) -> usize {
        COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let (key, title, width, k) = COLUMNS[col_ix];
        let mut col = Column::new(key, title()).width(px(width)).sortable();
        if k == Key::Pid {
            col = col.text_right();
        }
        if k == Key::Local {
            col = col.ascending();
        }
        col
    }

    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        let key = COLUMNS[col_ix].3;
        self.sort = match sort {
            ColumnSort::Descending => (key, true),
            ColumnSort::Ascending => (key, false),
            ColumnSort::Default => (Key::Local, false),
        };
        self.rebuild();
        let table = cx.entity();
        cx.defer(move |cx| table.update(cx, sync_selection));
    }

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, _: &mut Context<TableState<Self>>) -> impl IntoElement {
        let Some(r) = self.rows.get(row_ix) else {
            return div();
        };
        let p = &self.palette;
        let (value, color) = match COLUMNS[col_ix].3 {
            Key::Process => (r.process.clone(), p.text),
            Key::Pid => (r.conn.pid.to_string(), p.text),
            Key::Protocol => (r.conn.protocol.name().to_string(), p.text_secondary),
            Key::Local => (r.conn.local.clone(), p.text),
            Key::Remote => (r.conn.remote.clone().unwrap_or_else(|| text::NO_VALUE.to_string()), p.text_secondary),
            // a listener is the common case: muted, so live connections stand out
            Key::State => (
                state_text(r.conn.state).to_string(),
                if r.conn.state == Some(TcpState::Listen) { p.text_tertiary } else { p.text },
            ),
        };
        div().truncate().text_color(color).child(value)
    }

    fn context_menu(&mut self, row_ix: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<TableState<Self>>) -> PopupMenu {
        let Some(r) = self.rows.get(row_ix) else {
            return menu;
        };
        menu.menu_with_disabled(text::search_online(), Box::new(SearchConnection), r.process.is_empty())
    }
}

pub struct ConnectionsView {
    table: Entity<TableState<ConnectionTable>>,
    search: Entity<InputState>,
    focus: FocusHandle,
    /// Refreshing only while the tab is shown: a hidden tab costs nothing.
    shown: bool,
    loaded: bool,
    /// A tab shown wakes the refresh loop at once instead of waiting out the timer (a buffered
    /// channel: a wake sent while the loop is reading is not lost).
    wake: mpsc::Sender<()>,
    _subs: Vec<Subscription>,
}

impl ConnectionsView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(
                ConnectionTable {
                    all: Vec::new(),
                    rows: Vec::new(),
                    names: HashMap::new(),
                    filter: String::new(),
                    sort: (Key::Local, false),
                    selected: None,
                    palette: Palette::dark(None),
                },
                window,
                cx,
            )
            .sortable(true)
            .col_selectable(false)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(text::search_connections()));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let filter = input.read(cx).value().trim().to_lowercase();
                    this.update_table(cx, move |d| d.filter = filter);
                }
            }),
            cx.subscribe(&table, |_, table, ev: &TableEvent, cx| match ev {
                TableEvent::SelectRow(ix) => table.update(cx, |t, _| {
                    let key = t.delegate().rows.get(*ix).map(|r| conn_key(&r.conn));
                    t.delegate_mut().selected = key;
                }),
                TableEvent::RightClickedRow(Some(ix)) => table.update(cx, |t, cx| {
                    if t.selected_row() != Some(*ix) {
                        t.set_selected_row(*ix, cx);
                    }
                }),
                TableEvent::ClearSelection => table.update(cx, |t, _| t.delegate_mut().selected = None),
                _ => {}
            }),
        ];

        // the refresh loop: reads the tables on a thread of its own every few seconds while the tab is shown;
        // being shown wakes it at once rather than leaving the list empty until the timer runs out.
        // The sender is cloned into the entity below, so a wake can be sent from `set_shown`.
        let (wake, wake_rx) = mpsc::channel::<()>(1);
        let wake_tx = wake.clone();
        cx.spawn(async move |this, cx| {
            let mut wake_rx = wake_rx;
            loop {
                let shown = match this.update(cx, |this, _| this.shown) {
                    Ok(shown) => shown,
                    Err(_) => break, // the view is gone
                };
                if shown {
                    let read = crate::blocking::run("hypertask-connections", crate::win::connections::list);
                    if let Some(list) = read.await {
                        let _ = this.update(cx, |this, cx| {
                            this.loaded = true;
                            this.update_table(cx, move |d| d.all = list);
                        });
                    }
                }
                let tick = cx.background_executor().timer(REFRESH).fuse();
                futures::pin_mut!(tick);
                select! {
                    _ = tick => {},
                    // a wake means the tab was shown: read at once instead of waiting out the timer
                    _ = wake_rx.next().fuse() => {
                        // drain anything queued while reading, so the next wait is a real one
                        while wake_rx.try_recv().is_ok() {}
                    }
                }
            }
        })
        .detach();

        Self {
            table,
            search,
            focus: cx.focus_handle(),
            shown: false,
            loaded: false,
            wake: wake_tx,
            _subs: subs,
        }
    }

    /// The tab was opened or left. Opening it wakes the refresh loop, so the list fills at once
    /// instead of staying empty until the timer next runs out.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        let was = self.shown;
        self.shown = shown;
        if shown && !was {
            let _ = self.wake.try_send(());
        }
        cx.notify();
    }

    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        let palette = look.palette;
        self.table.update(cx, |t, cx| {
            t.delegate_mut().palette = palette;
            cx.notify();
        });
    }

    /// Process names from the latest snapshot: the owner name the tables themselves cannot give.
    pub fn set_snapshot_names(&mut self, snap: &Snapshot, cx: &mut Context<Self>) {
        if !self.shown {
            return;
        }
        let names: HashMap<u32, String> = snap
            .procs
            .iter()
            .map(|p| {
                (
                    p.pid,
                    p.description.as_deref().map_or_else(|| p.name.clone(), str::to_string),
                )
            })
            .collect();
        self.update_table(cx, move |d| d.names = names);
    }

    fn update_table(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ConnectionTable)) {
        self.table.update(cx, |t, cx| {
            change(t.delegate_mut());
            t.delegate_mut().rebuild();
            sync_selection(t, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn search_online(&mut self, _: &SearchConnection, _: &mut Window, cx: &mut Context<Self>) {
        let name = self
            .table
            .read(cx)
            .delegate()
            .selected_row_data()
            .map(|r| r.process.clone())
            .unwrap_or_default();
        if !name.is_empty() {
            drop(crate::blocking::run("hypertask-search", move || crate::win::shell::search_online(&name)));
        }
    }
}

impl Render for ConnectionsView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let count = self.table.read(cx).delegate().rows.len();
        let muted = self.table.read(cx).delegate().palette.text_tertiary;
        v_flex()
            .id("connections")
            .key_context(CONTEXT)
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::search_online))
            .child(
                h_flex()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        Input::new(&self.search)
                            .small()
                            .w(px(280.))
                            .prefix(Icon::new(IconName::Search).small())
                            .cleanable(true),
                    )
                    .child(div().flex_1())
                    .child(div().text_xs().text_color(muted).child(text::connections_count(count))),
            )
            .child(div().flex_1().min_h_0().map(|el| {
                if self.loaded {
                    el.child(DataTable::new(&self.table).stripe(true))
                } else {
                    el.flex().items_center().justify_center().child(text::collecting())
                }
            }))
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Connection, ConnectionTable, Key, Palette, TcpState};
    use crate::win::connections::Protocol;
    use std::collections::HashMap;

    fn conn(pid: u32, local: &str, remote: Option<&str>, state: Option<TcpState>) -> Connection {
        Connection {
            protocol: Protocol::Tcp,
            local: local.into(),
            remote: remote.map(Into::into),
            state,
            pid,
        }
    }

    fn table() -> ConnectionTable {
        let mut names = HashMap::new();
        names.insert(42, "myapp.exe".to_string());
        ConnectionTable {
            all: vec![
                conn(42, "127.0.0.1:8080", None, Some(TcpState::Listen)),
                conn(7, "192.168.1.2:51000", Some("93.184.216.34:443"), Some(TcpState::Established)),
                conn(42, "[::1]:9000", None, Some(TcpState::Listen)),
            ],
            rows: Vec::new(),
            names,
            filter: String::new(),
            sort: (Key::Local, false),
            selected: None,
            palette: Palette::dark(None),
        }
    }

    #[test]
    fn searched_by_port_and_sorted_by_local() {
        let mut t = table();
        t.rebuild();
        let locals: Vec<&str> = t.rows.iter().map(|r| r.conn.local.as_str()).collect();
        assert_eq!(locals, ["127.0.0.1:8080", "192.168.1.2:51000", "[::1]:9000"]);
        t.filter = "8080".into();
        t.rebuild();
        assert_eq!(t.rows.len(), 1);
        assert_eq!(t.rows[0].process, "myapp.exe");
    }

    #[test]
    fn sorted_by_pid_puts_the_other_process_last() {
        let mut t = table();
        t.sort = (Key::Pid, false);
        t.rebuild();
        assert_eq!(t.rows.last().unwrap().conn.pid, 42);
        assert_eq!(t.rows[0].conn.pid, 7);
    }
}
