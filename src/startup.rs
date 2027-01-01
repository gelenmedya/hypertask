//! The Startup apps page: what Windows starts at sign-in (the Run keys, the Startup folders), with the publisher, where
//! each entry comes from, whether it is switched on, and the command. An entry is switched on or off the way Task
//! Manager does it (a per-user value under StartupApproved), so nothing is deleted and the change is undone by the
//! other button. The list is read on a thread of its own when the tab opens and after each change.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use futures::StreamExt;
use futures::future::{Either, select};
use rf_startup::model::{Presence, Source, SourceKind, StartupEntry};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{Disableable as _, Icon, IconName, Selectable as _, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

use crate::empty::{self, Body, Facts};
use crate::icons::{GENERIC_EXE, IconCache};
use crate::keys::{self, Back, Layers, Step};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;

crate::actions!(startup_apps, [EnableStartup, DisableStartup, RevealStartup, SearchStartup]);

pub const CONTEXT: &str = "Startup";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Back, Some(CONTEXT))]);
}

/// A read that has not answered by now is said to be slow, on the page: a shortcut on a dead share or a hung shell
/// call can keep the thread for as long as Windows does.
const READ_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Name,
    Publisher,
    Location,
    Status,
    Command,
}

type ColumnDef = (&'static str, fn() -> &'static str, f32, Key);

const COLUMNS: [ColumnDef; 5] = [
    ("name", text::col_name, 220.0, Key::Name),
    ("publisher", text::col_publisher, 180.0, Key::Publisher),
    ("location", text::col_location, 170.0, Key::Location),
    ("status", text::col_status, 100.0, Key::Status),
    ("command", text::col_command, 420.0, Key::Command),
];

/// The chips above the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Where {
    All,
    User,
    Machine,
    Folder,
}

impl Where {
    const ALL: [Where; 4] = [Where::All, Where::User, Where::Machine, Where::Folder];

    fn label(self) -> &'static str {
        match self {
            Where::All => text::startup_all(),
            Where::User => text::startup_user(),
            Where::Machine => text::startup_machine(),
            Where::Folder => text::startup_folders(),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Where::All => "startup-chip-all",
            Where::User => "startup-chip-user",
            Where::Machine => "startup-chip-machine",
            Where::Folder => "startup-chip-folder",
        }
    }

    fn matches(self, source: Source) -> bool {
        match self {
            Where::All => true,
            Where::Folder => source.kind() == SourceKind::Folder,
            Where::User => source.kind() != SourceKind::Folder && !source.is_machine_wide(),
            Where::Machine => source.kind() != SourceKind::Folder && source.is_machine_wide(),
        }
    }
}

/// One row: the entry and what is read from its file.
#[derive(Clone, Debug)]
pub struct Row {
    pub entry: StartupEntry,
    pub publisher: String,
    icon_path: Arc<PathBuf>,
}

impl Row {
    fn new(entry: StartupEntry, publisher: String) -> Self {
        // The resolved program also covers shortcuts, without passing a command line to the shell (64).
        let icon_path = if entry.program.is_empty() || entry.presence == Presence::Missing {
            GENERIC_EXE.clone()
        } else {
            Arc::new(PathBuf::from(&entry.program))
        };
        Self { entry, publisher, icon_path }
    }
}

/// The key a row is selected by: the same entry after a refresh is the same row.
fn row_key(e: &StartupEntry) -> (Source, String) {
    (e.source, e.name.clone())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Status {
    Enabled,
    Disabled,
    Unknown,
}

fn status_of(e: &StartupEntry) -> Status {
    if e.disabled() {
        Status::Disabled
    } else if e.approval_unknown() {
        Status::Unknown
    } else {
        Status::Enabled
    }
}

fn status_text(s: Status) -> &'static str {
    match s {
        Status::Enabled => text::startup_enabled(),
        Status::Disabled => text::startup_disabled(),
        Status::Unknown => text::startup_unknown(),
    }
}

/// Where an entry comes from, as a person would say it.
fn location_text(source: Source) -> &'static str {
    match source {
        Source::StartupFolderUser => text::startup_loc_folder_user(),
        Source::StartupFolderCommon => text::startup_loc_folder_all(),
        s if s.kind() == SourceKind::RunOnce => text::startup_loc_runonce(),
        s if s.is_machine_wide() => text::startup_loc_machine(),
        _ => text::startup_loc_user(),
    }
}

pub struct StartupTable {
    all: Vec<Row>,
    rows: Vec<Row>,
    icons: Option<IconCache>,
    filter: String,
    place: Where,
    sort: (Key, bool),
    selected: Option<(Source, String)>,
    palette: Palette,
}

impl StartupTable {
    fn rebuild(&mut self) {
        let f = &self.filter;
        let place = self.place;
        let mut rows: Vec<Row> = self
            .all
            .iter()
            .filter(|r| place.matches(r.entry.source))
            .filter(|r| {
                f.is_empty()
                    || r.entry.name.to_lowercase().contains(f)
                    || r.publisher.to_lowercase().contains(f)
                    || r.entry.command.to_lowercase().contains(f)
            })
            .cloned()
            .collect();
        let (key, desc) = self.sort;
        rows.sort_by(|a, b| {
            let by_name = || a.entry.name.to_lowercase().cmp(&b.entry.name.to_lowercase());
            let o = match key {
                Key::Name => by_name(),
                Key::Publisher => a.publisher.to_lowercase().cmp(&b.publisher.to_lowercase()),
                Key::Location => a.entry.source.cmp(&b.entry.source),
                Key::Status => status_of(&a.entry).cmp(&status_of(&b.entry)),
                Key::Command => a.entry.command.to_lowercase().cmp(&b.entry.command.to_lowercase()),
            };
            let o = if desc { o.reverse() } else { o };
            if o == Ordering::Equal { by_name() } else { o }
        });
        self.rows = rows;
    }

    fn selected_row(&self) -> Option<&Row> {
        let key = self.selected.as_ref()?;
        self.rows.iter().find(|r| &row_key(&r.entry) == key)
    }
}

fn sync_selection(table: &mut TableState<StartupTable>, cx: &mut Context<TableState<StartupTable>>) {
    let d = table.delegate();
    let want = d.selected.as_ref().and_then(|k| d.rows.iter().position(|r| &row_key(&r.entry) == k));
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

impl TableDelegate for StartupTable {
    fn columns_count(&self, _: &App) -> usize {
        COLUMNS.len()
    }

    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }

    fn column(&self, col_ix: usize, _: &App) -> Column {
        let (key, title, width, k) = COLUMNS[col_ix];
        let mut col = Column::new(key, title()).width(px(width)).sortable();
        if k == Key::Name {
            col = col.ascending();
        }
        col
    }

    fn perform_sort(&mut self, col_ix: usize, sort: ColumnSort, _: &mut Window, cx: &mut Context<TableState<Self>>) {
        let key = COLUMNS[col_ix].3;
        self.sort = match sort {
            ColumnSort::Descending => (key, true),
            ColumnSort::Ascending => (key, false),
            ColumnSort::Default => (Key::Name, false),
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
        let e = &r.entry;
        let (value, color) = match COLUMNS[col_ix].3 {
            Key::Name => {
                let image = self.icons.as_mut().and_then(|icons| icons.get(&r.icon_path));
                let picture = match image {
                    Some(image) => img(image).size_4().flex_none().into_any_element(),
                    None => Icon::new(IconName::Info).path("icons/app-window.svg").size_4().text_color(p.text_tertiary).flex_none().into_any_element(),
                };
                return h_flex().gap_1p5().overflow_hidden().child(picture).child(div().truncate().text_color(p.text).child(e.name.clone()));
            }
            Key::Publisher => (r.publisher.clone(), p.text_secondary),
            Key::Location => (location_text(e.source).to_string(), p.text_secondary),
            // a switched-off entry is muted, so the ones that start stand out
            Key::Status => {
                let s = status_of(e);
                (status_text(s).to_string(), if s == Status::Disabled { p.text_tertiary } else { p.text })
            }
            // a program that is not on the disk any more says so, in the colour of a warning
            Key::Command => {
                if e.presence == Presence::Missing {
                    (format!("{}  ({})", e.command, text::startup_file_missing()), p.text_tertiary)
                } else {
                    (e.command.clone(), p.text_secondary)
                }
            }
        };
        div().truncate().text_color(color).child(value)
    }

    fn context_menu(&mut self, row_ix: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<TableState<Self>>) -> PopupMenu {
        let Some(r) = self.rows.get(row_ix) else {
            return menu;
        };
        let can = crate::win::startup::can_switch(&r.entry);
        let s = status_of(&r.entry);
        menu.menu_with_disabled(text::startup_enable(), Box::new(EnableStartup), !can || s == Status::Enabled)
            .menu_with_disabled(text::startup_disable(), Box::new(DisableStartup), !can || s == Status::Disabled)
            .separator()
            .menu_with_disabled(text::startup_reveal(), Box::new(RevealStartup), r.entry.program.is_empty())
            .menu(text::search_online(), Box::new(SearchStartup))
    }
}

#[derive(Default, PartialEq, Eq)]
enum ReadState {
    #[default]
    Idle,
    Reading,
    Slow,
}

#[derive(Default)]
struct Refresh {
    state: ReadState,
    current: u64,
    workers: u8,
    queued: bool,
}

#[derive(Debug, PartialEq, Eq)]
enum Completion {
    Apply,
    Reload,
    Discard,
}

impl Refresh {
    fn timed_out(&mut self, id: u64) -> bool {
        if id != self.current || self.state != ReadState::Reading {
            return false;
        }
        self.state = ReadState::Slow;
        true
    }

    fn request(&mut self) -> bool {
        // Try again can pass one stalled Windows call. Keep counting it until it really returns.
        if self.state == ReadState::Reading || self.workers >= 2 {
            self.queued = true;
            return false;
        }
        self.current += 1;
        self.workers += 1;
        self.state = ReadState::Reading;
        self.queued = false;
        true
    }

    fn finish(&mut self, id: u64) -> Completion {
        self.workers -= 1;
        if id != self.current {
            // The old result is stale, but a slot just opened for a retry of the newer read.
            return if self.queued && self.state == ReadState::Slow { Completion::Reload } else { Completion::Discard };
        }
        self.state = ReadState::Idle;
        if std::mem::take(&mut self.queued) { Completion::Reload } else { Completion::Apply }
    }
}

pub struct StartupView {
    table: Entity<TableState<StartupTable>>,
    search: Entity<InputState>,
    focus: FocusHandle,
    shown: bool,
    loaded: bool,
    refresh: Refresh,
    error: Option<String>,
    waiting_since: Option<Instant>,
    check_armed: bool,
    animate: bool,
    _subs: Vec<Subscription>,
}

impl EventEmitter<crate::search::Requested> for StartupView {}

impl StartupView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(
                StartupTable {
                    all: Vec::new(),
                    rows: Vec::new(),
                    icons: None,
                    filter: String::new(),
                    place: Where::All,
                    sort: (Key::Name, false),
                    selected: None,
                    palette: Palette::dark(None),
                },
                window,
                cx,
            )
            .sortable(true)
            .col_selectable(false)
        });
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(text::search_startup()));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let filter = input.read(cx).value().trim().to_lowercase();
                    this.update_table(cx, move |d| d.filter = filter);
                }
            }),
            cx.subscribe(&table, |_, table, ev: &TableEvent, cx| match ev {
                TableEvent::SelectRow(ix) => table.update(cx, |t, _| {
                    let key = t.delegate().rows.get(*ix).map(|r| row_key(&r.entry));
                    t.delegate_mut().selected = key;
                }),
                TableEvent::RightClickedRow(Some(ix)) => table.update(cx, |t, cx| {
                    if t.selected_row() != Some(*ix) {
                        t.set_selected_row(*ix, cx);
                        // Selecting clears the row the menu needs when it opens, just as on the Processes page.
                        t.set_right_clicked_row(Some(*ix), cx);
                    }
                }),
                TableEvent::ClearSelection => table.update(cx, |t, _| t.delegate_mut().selected = None),
                _ => {}
            }),
        ];
        Self {
            table,
            search,
            focus: cx.focus_handle(),
            shown: false,
            loaded: false,
            refresh: Refresh::default(),
            error: None,
            waiting_since: None,
            check_armed: false,
            animate: true,
            _subs: subs,
        }
    }

    /// The tab was opened or left. Opening it reads the list again: what starts with Windows changes when a program is
    /// installed, so the list is as new as the tab.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown {
            if self.table.read(cx).delegate().icons.is_none() {
                self.start_icons(cx);
            }
            if !self.loaded && self.waiting_since.is_none() {
                self.waiting_since = Some(Instant::now());
            }
            self.reload(cx);
        }
        cx.notify();
    }

    // Start the worker only when this page is used. A late icon belongs to its program even after a sort or refresh.
    fn start_icons(&mut self, cx: &mut Context<Self>) {
        let (icons, mut results) = IconCache::new();
        self.table.update(cx, |t, _| t.delegate_mut().icons = Some(icons));
        let table = self.table.downgrade();
        cx.spawn(async move |_, cx| {
            while let Some((path, image)) = results.next().await {
                if table.update(cx, |t, cx| {
                    if let Some(icons) = &mut t.delegate_mut().icons {
                        icons.insert(path, image);
                        cx.notify();
                    }
                }).is_err() {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn set_motion(&mut self, on: bool) {
        self.animate = on;
    }

    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        let palette = look.palette;
        self.table.update(cx, |t, cx| {
            t.delegate_mut().palette = palette;
            cx.notify();
        });
    }

    /// Changes during a normal read coalesce. Only a timeout opens a second slot.
    fn reload(&mut self, cx: &mut Context<Self>) {
        if !self.refresh.request() {
            return;
        }
        let id = self.refresh.current;
        if self.error.take().is_some() {
            if !self.loaded {
                self.waiting_since = Some(Instant::now());
                self.check_armed = false;
            }
            cx.notify();
        }
        let job = Box::pin(crate::blocking::run("hypertask-startup", || {
            crate::win::startup::list()
                .into_iter()
                .map(|entry| {
                    let publisher = crate::win::startup::publisher(&entry.program);
                    Row::new(entry, publisher)
                })
                .collect::<Vec<_>>()
        }));
        cx.spawn(async move |this, cx| {
            let answer = match select(job, cx.background_executor().timer(READ_TIMEOUT)).await {
                Either::Left((answer, _)) => answer,
                Either::Right((_, job)) => {
                    let slow = this.update(cx, |this, cx| {
                        if this.refresh.timed_out(id) {
                            this.fail(text::startup_slow().into(), cx);
                            if this.shown && this.refresh.queued {
                                this.reload(cx);
                            }
                        }
                    });
                    if slow.is_err() {
                        return;
                    }
                    job.await
                }
            };
            let _ = this.update(cx, |this, cx| {
                match this.refresh.finish(id) {
                    Completion::Discard => return,
                    Completion::Reload => {
                        if this.shown {
                            this.reload(cx);
                        }
                        return;
                    }
                    Completion::Apply => {}
                }
                match answer {
                    Some(rows) => {
                        this.loaded = true;
                        this.error = None;
                        this.update_table(cx, move |d| d.all = rows);
                    }
                    None => this.fail(text::startup_unreadable(text::not_answered_yet()), cx),
                }
            });
        })
        .detach();
    }

    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        if self.error.as_deref() != Some(why.as_str()) {
            self.error = Some(why);
            cx.notify();
        }
    }

    fn try_again(&mut self, cx: &mut Context<Self>) {
        self.reload(cx);
        cx.notify();
    }

    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        self.update_table(cx, |d| d.filter.clear());
        self.focus_search(window, cx);
    }

    fn set_place(&mut self, place: Where, cx: &mut Context<Self>) {
        self.update_table(cx, move |d| d.place = place);
    }

    fn update_table(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut StartupTable)) {
        self.table.update(cx, |t, cx| {
            change(t.delegate_mut());
            t.delegate_mut().rebuild();
            sync_selection(t, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<Row> {
        self.table.read(cx).delegate().selected_row().cloned()
    }

    /// Switches the selected entry on or off, off the window's thread, then reads the list again.
    fn switch(&mut self, enabled: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected(cx) else { return };
        if !crate::win::startup::can_switch(&r.entry) {
            return;
        }
        let name = r.entry.name.clone();
        let entry = r.entry;
        let job = crate::blocking::run("hypertask-startup-switch", move || crate::win::startup::set_enabled(&entry, enabled));
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = job.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    window.push_notification(Notification::error(text::service_failed(&name, &e)), cx);
                }
                this.reload(cx);
            });
        })
        .detach();
    }

    fn enable(&mut self, _: &EnableStartup, window: &mut Window, cx: &mut Context<Self>) {
        self.switch(true, window, cx);
    }

    fn disable(&mut self, _: &DisableStartup, window: &mut Window, cx: &mut Context<Self>) {
        self.switch(false, window, cx);
    }

    fn reveal(&mut self, _: &RevealStartup, _: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected(cx) else { return };
        if r.entry.program.is_empty() {
            return;
        }
        let path = std::path::PathBuf::from(r.entry.program);
        drop(crate::blocking::run("hypertask-startup-reveal", move || crate::win::shell::reveal(&path)));
    }

    fn search_online(&mut self, _: &SearchStartup, _: &mut Window, cx: &mut Context<Self>) {
        let Some(r) = self.selected(cx) else { return };
        let query = format!("{} {}", r.entry.name, r.publisher);
        cx.emit(crate::search::Requested(query));
    }

    pub fn focus_table(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.table.focus_handle(cx);
        window.focus(&handle, cx);
    }

    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    fn back(&mut self, _: &Back, window: &mut Window, cx: &mut Context<Self>) {
        let search = self.search.read(cx);
        let layers = Layers {
            search_text: !search.value().is_empty(),
            search_focused: search.focus_handle(cx).is_focused(window),
            selection: self.table.read(cx).delegate().selected.is_some(),
            panel_open: false,
        };
        match keys::escape_step(layers) {
            Step::ClearSearch => {
                self.search.update(cx, |s, cx| s.set_value("", window, cx));
                self.update_table(cx, |d| d.filter.clear());
            }
            Step::LeaveSearch => self.focus_table(window, cx),
            Step::ClearSelection => self.table.update(cx, |t, cx| {
                t.delegate_mut().selected = None;
                t.clear_selection(cx);
            }),
            Step::ClosePanel | Step::Nothing => {}
        }
    }
}

impl Render for StartupView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected(cx);
        let status = selected.as_ref().map(|r| status_of(&r.entry));
        let switchable = selected.as_ref().is_some_and(|r| crate::win::startup::can_switch(&r.entry));
        let waited = self.waiting_since.map_or(Duration::ZERO, |t| t.elapsed());
        let (rows, query, place) = {
            let d = self.table.read(cx).delegate();
            (d.rows.len(), d.filter.clone(), d.place)
        };
        let shape = empty::layout(&Facts { loaded: self.loaded, waited, error: self.error.as_deref(), rows, query: &query });
        if !self.loaded && !self.check_armed && let Some(wait) = empty::next_change(waited) {
            self.check_armed = true;
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(wait).await;
                let _ = this.update(cx, |this, cx| {
                    this.check_armed = false;
                    cx.notify();
                });
            })
            .detach();
        }
        if empty::needs_frames(&shape.body, self.animate) {
            window.request_animation_frame();
        }
        let p = self.table.read(cx).delegate().palette;
        let this = cx.entity().downgrade();
        let retry = move || -> empty::Handler {
            let this = this.clone();
            Box::new(move |_, _, cx| {
                let _ = this.update(cx, |this, cx| this.try_again(cx));
            })
        };
        let list: AnyElement = match shape.body {
            Body::Data => v_flex()
                .size_full()
                .children(shape.strip.map(|why| empty::error_strip(&p, why, Some((text::try_again().into(), retry())))))
                .child(div().flex_1().min_h_0().child(DataTable::new(&self.table).stripe(true)))
                .into_any_element(),
            Body::Blank => div().size_full().into_any_element(),
            Body::Skeleton => crate::skeleton::rows(&p, 8, crate::skeleton::phase_now(self.animate)),
            Body::Failed(why) => empty::empty_state(&p, "icons/server-off.svg", why, Some((text::try_again().into(), retry()))),
            Body::Stalled => empty::empty_state(&p, "icons/hourglass.svg", text::not_answered_yet().into(), Some((text::try_again().into(), retry()))),
            Body::NoMatch(q) => {
                let this = cx.entity().downgrade();
                empty::empty_state(
                    &p,
                    "icons/search-x.svg",
                    text::no_startup_match(&q),
                    Some((
                        text::clear_search().into(),
                        Box::new(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.clear_search(window, cx));
                        }),
                    )),
                )
            }
            Body::Empty => empty::empty_state(&p, "icons/rocket.svg", text::no_startup().into(), None),
        };
        v_flex()
            .id("startup")
            .key_context(CONTEXT)
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::enable))
            .on_action(cx.listener(Self::disable))
            .on_action(cx.listener(Self::reveal))
            .on_action(cx.listener(Self::search_online))
            .on_action(cx.listener(Self::back))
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
                    .children(Where::ALL.map(|w| {
                        Button::new(w.id())
                            .label(w.label())
                            .small()
                            .ghost()
                            .selected(w == place)
                            .on_click(cx.listener(move |this, _, _, cx| this.set_place(w, cx)))
                    }))
                    .child(div().flex_1())
                    .child(
                        Button::new("startup-disable")
                            .label(text::startup_disable())
                            .small()
                            .outline()
                            .disabled(!switchable || status == Some(Status::Disabled))
                            .on_click(cx.listener(|this, _, w, cx| this.disable(&DisableStartup, w, cx))),
                    )
                    .child(
                        Button::new("startup-enable")
                            .label(text::startup_enable())
                            .small()
                            .primary()
                            .disabled(!switchable || status == Some(Status::Enabled))
                            .on_click(cx.listener(|this, _, w, cx| this.enable(&EnableStartup, w, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(list))
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Completion, Key, Palette, Refresh, Row, Source, StartupTable, Where};
    use rf_startup::model::{Approval, Presence, Running, ShortcutState, StartupEntry};

    fn row(source: Source, name: &str, publisher: &str, approval: Approval) -> Row {
        Row::new(
            StartupEntry {
                source,
                ordinal: 1,
                name: name.into(),
                command: format!(r"C:\x\{name}.exe"),
                expanded: String::new(),
                program: String::new(),
                args: String::new(),
                working_dir: String::new(),
                show: None,
                file_path: None,
                runonce: None,
                shortcut: ShortcutState::NotShortcut,
                run_as_admin: false,
                approval,
                presence: Presence::Found,
                running: Running::NotChecked,
            },
            publisher.into(),
        )
    }

    fn table() -> StartupTable {
        StartupTable {
            all: vec![
                row(Source::RunUser, "Discord", "Discord Inc.", Approval::NoRecord),
                row(Source::RunMachine, "Realtek", "Realtek", Approval::Disabled { since: None }),
                row(Source::StartupFolderUser, "Notes", "Acme", Approval::NoRecord),
            ],
            rows: Vec::new(),
            icons: None,
            filter: String::new(),
            place: Where::All,
            sort: (Key::Name, false),
            selected: None,
            palette: Palette::dark(None),
        }
    }

    #[test]
    fn try_again_can_start_while_the_first_startup_read_is_still_stuck() {
        let mut refresh = Refresh::default();
        assert!(refresh.request());
        let first = refresh.current;
        assert!(refresh.timed_out(first));
        assert!(refresh.request(), "Try again should not wait for the stuck call");
        let retry = refresh.current;
        assert!(!refresh.timed_out(first));
        assert_eq!(refresh.finish(retry), Completion::Apply);
        assert_eq!(refresh.finish(first), Completion::Discard);
        assert!(refresh.request());
    }

    #[test]
    fn retries_are_bounded_and_use_the_first_slot_that_opens() {
        let mut refresh = Refresh::default();
        assert!(refresh.request());
        let first = refresh.current;
        assert!(refresh.timed_out(first));
        assert!(refresh.request());
        let second = refresh.current;
        assert!(refresh.timed_out(second));
        for _ in 0..10 {
            assert!(!refresh.request());
        }
        assert_eq!(refresh.finish(first), Completion::Reload);
        assert!(refresh.request());
        assert_eq!(refresh.finish(second), Completion::Discard);
        assert_eq!(refresh.finish(refresh.current), Completion::Apply);
    }

    #[test]
    fn changes_during_a_startup_read_get_one_fresh_list() {
        let mut refresh = Refresh::default();
        assert!(refresh.request()); // opening the tab
        assert!(!refresh.request()); // a change finished while publishers were being read
        assert!(!refresh.request()); // another change must not start a parallel reader
        assert_eq!(refresh.finish(refresh.current), Completion::Reload, "the pending change needs a fresh list");
        assert!(refresh.request());
        assert_eq!(refresh.finish(refresh.current), Completion::Apply, "one extra read covers both changes");
        assert!(refresh.request()); // a later visit reads normally
    }

    #[test]
    fn startup_icons_follow_the_program_through_a_sort_and_filter() {
        let mut t = table();
        let mut shortcut = t.all[2].entry.clone();
        shortcut.program = r"C:\Program Files\Notes\notes.exe".into();
        shortcut.command = format!(r#""{}" --start"#, shortcut.program);
        t.all[2] = Row::new(shortcut, "Acme".into());
        t.sort = (Key::Name, true);
        t.rebuild();
        assert_eq!(t.rows[1].icon_path.to_str(), Some(r"C:\Program Files\Notes\notes.exe"));
        t.filter = "acme".into();
        t.rebuild();
        assert_eq!(t.rows[0].icon_path, t.all[2].icon_path);
    }

    #[test]
    fn missing_and_unresolved_startup_programs_use_the_generic_icon() {
        let item = row(Source::RunUser, "Example", "", Approval::NoRecord);
        assert_eq!(item.icon_path, *super::GENERIC_EXE);
        let mut entry = item.entry;
        entry.program = r"C:\gone.exe".into();
        entry.presence = Presence::Missing;
        assert_eq!(Row::new(entry, String::new()).icon_path, *super::GENERIC_EXE);
    }

    #[test]
    fn the_chips_narrow_the_list_by_where_it_comes_from() {
        let mut t = table();
        t.rebuild();
        assert_eq!(t.rows.len(), 3);
        t.place = Where::Machine;
        t.rebuild();
        assert_eq!(t.rows.iter().map(|r| r.entry.name.as_str()).collect::<Vec<_>>(), ["Realtek"]);
        t.place = Where::Folder;
        t.rebuild();
        assert_eq!(t.rows.len(), 1);
        t.place = Where::User;
        t.rebuild();
        assert_eq!(t.rows[0].entry.name, "Discord");
    }

    #[test]
    fn the_search_reads_name_publisher_and_command() {
        let mut t = table();
        t.filter = "acme".into();
        t.rebuild();
        assert_eq!(t.rows.len(), 1);
        t.filter = r"x\realtek".into();
        t.rebuild();
        assert_eq!(t.rows.len(), 1);
    }

    #[test]
    fn sorted_by_status_enabled_first() {
        let mut t = table();
        t.sort = (Key::Status, false);
        t.rebuild();
        assert_eq!(t.rows.last().map(|r| r.entry.name.as_str()), Some("Realtek"));
    }
}
