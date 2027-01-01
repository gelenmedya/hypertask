//! The Services tab, as Windows' Task Manager has it: every service with its process, display name, state and group;
//! Start, Stop and Restart, and a way into the Services console. The list is read on a background thread every few
//! seconds, and only while the tab is shown.

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::channel::mpsc::{UnboundedSender, unbounded};
use futures::future::{Either, select};
use futures::{FutureExt as _, StreamExt as _};

use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::*;

use crate::empty::{self, Body, Facts};
use crate::keys::{self, Back, Layers, Step};
use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;
use crate::win::services::{Action, GroupCache, Service, ServiceError, StartType, State};

crate::actions!(services, [StartService, StopService, RestartService, OpenServices, SearchService, StartAutomatic, StartManual, StartDisabled]);

pub const CONTEXT: &str = "Services";

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([KeyBinding::new("escape", Back, Some(CONTEXT))]);
}
const REFRESH: Duration = Duration::from_secs(3);
/// A read that has not answered by now is said to be slow, on the page: the call may hang for as long as the service
/// manager does, and the page must not look like it is still loading for ever.
const READ_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Name,
    Pid,
    Display,
    State,
    Start,
    Group,
}

/// A column: its key, its title, its width and what it sorts by.
type ColumnDef = (&'static str, fn() -> &'static str, f32, Key);

const COLUMNS: [ColumnDef; 6] = [
    ("name", text::col_name, 200.0, Key::Name),
    ("pid", text::col_pid, 80.0, Key::Pid),
    ("display", text::col_description, 360.0, Key::Display),
    ("state", text::col_status, 110.0, Key::State),
    ("start", text::col_start_type, 110.0, Key::Start),
    ("group", text::col_group, 160.0, Key::Group),
];

pub struct ServiceTable {
    all: Vec<Service>,
    rows: Vec<Service>,
    filter: String,
    sort: (Key, bool),
    /// The selected service by name, so it stays selected while the list refreshes.
    selected: Option<String>,
    palette: Palette,
}

fn state_text(s: State) -> &'static str {
    match s {
        State::Running => text::service_running(),
        State::Starting => text::service_starting(),
        State::Stopping => text::service_stopping(),
        State::Paused => text::service_paused(),
        State::Stopped => text::service_stopped(),
    }
}

fn start_text(s: StartType) -> &'static str {
    match s {
        StartType::Automatic => text::start_automatic(),
        StartType::Manual => text::start_manual(),
        StartType::Disabled => text::start_disabled(),
        StartType::Other => text::start_other(),
    }
}

impl ServiceTable {
    fn rebuild(&mut self) {
        let f = &self.filter;
        let mut rows: Vec<Service> = self
            .all
            .iter()
            .filter(|s| {
                f.is_empty()
                    || s.name.to_lowercase().contains(f)
                    || s.display.to_lowercase().contains(f)
                    || s.pid.is_some_and(|p| p.to_string().starts_with(f))
            })
            .cloned()
            .collect();
        let (key, desc) = self.sort;
        rows.sort_by(|a, b| {
            let by_name = || a.name.to_lowercase().cmp(&b.name.to_lowercase());
            let o = match key {
                Key::Name => by_name(),
                Key::Pid => a.pid.cmp(&b.pid),
                Key::Display => a.display.to_lowercase().cmp(&b.display.to_lowercase()),
                Key::State => a.state.cmp(&b.state),
                Key::Start => a.start.cmp(&b.start),
                Key::Group => a.group.cmp(&b.group),
            };
            let o = if desc { o.reverse() } else { o };
            if o == Ordering::Equal { by_name() } else { o }
        });
        self.rows = rows;
    }

    fn reveal(&mut self, name: &str) -> Option<usize> {
        // The list can refresh while the palette is open. Only a live result may replace the search and selection.
        if !self.all.iter().any(|s| s.name == name) {
            return None;
        }
        self.filter.clear();
        self.selected = Some(name.to_string());
        self.rebuild();
        self.rows.iter().position(|s| s.name == name)
    }

    fn selected_service(&self) -> Option<&Service> {
        let name = self.selected.as_ref()?;
        self.rows.iter().find(|s| &s.name == name)
    }

    fn palette_list(&self) -> Vec<crate::palette::search::ServiceInfo> {
        self.all
            .iter()
            .map(|s| crate::palette::search::ServiceInfo {
                name: s.name.clone(), display: s.display.clone(), state: s.state, start: s.start,
            })
            .collect()
    }
}

/// The selection follows the selected service to its new row without scrolling, as in the process table.
fn sync_selection(table: &mut TableState<ServiceTable>, cx: &mut Context<TableState<ServiceTable>>) {
    let d = table.delegate();
    let want = d.selected.as_ref().and_then(|n| d.rows.iter().position(|s| &s.name == n));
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

impl TableDelegate for ServiceTable {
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
        let Some(s) = self.rows.get(row_ix) else {
            return div();
        };
        let p = &self.palette;
        let (value, color) = match COLUMNS[col_ix].3 {
            Key::Name => (s.name.clone(), p.text),
            Key::Pid => (s.pid.map(|p| p.to_string()).unwrap_or_default(), p.text),
            Key::Display => (s.display.clone(), p.text),
            // a stopped service is the common case: muted, so the running ones stand out
            Key::State => (
                state_text(s.state).to_string(),
                if s.state == State::Stopped { p.text_tertiary } else { p.text },
            ),
            Key::Start => (s.start.map(start_text).unwrap_or_default().to_string(), p.text_secondary),
            Key::Group => (s.group.clone().unwrap_or_default(), p.text_secondary),
        };
        div().truncate().text_color(color).child(value)
    }

    fn context_menu(&mut self, row_ix: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<TableState<Self>>) -> PopupMenu {
        let Some(s) = self.rows.get(row_ix) else {
            return menu;
        };
        let can = |action: Action| action.allowed(s.state, s.start);
        menu.menu_with_disabled(text::service_start(), Box::new(StartService), !can(Action::Start))
            .menu_with_disabled(text::service_stop(), Box::new(StopService), !can(Action::Stop))
            .menu_with_disabled(text::service_restart(), Box::new(RestartService), !can(Action::Restart))
            .separator()
            .menu_with_disabled(text::start_set_automatic(), Box::new(StartAutomatic), s.start.is_none_or(|t| t == StartType::Automatic))
            .menu_with_disabled(text::start_set_manual(), Box::new(StartManual), s.start.is_none_or(|t| t == StartType::Manual))
            .menu_with_disabled(text::start_set_disabled(), Box::new(StartDisabled), s.start.is_none_or(|t| t == StartType::Disabled))
            .separator()
            .menu(text::open_services(), Box::new(OpenServices))
            .menu(text::search_online(), Box::new(SearchService))
    }
}

pub struct ServicesView {
    table: Entity<TableState<ServiceTable>>,
    search: Entity<InputState>,
    focus: FocusHandle,
    elevated: bool,
    /// Refreshing only while the tab is shown: a hidden tab costs nothing.
    shown: bool,
    loaded: bool,
    /// Why the last read failed, until one succeeds. With a list from before it shows as a strip above it.
    error: Option<String>,
    /// Since when the first list has been waited for (from the tab's first showing).
    waiting_since: Option<Instant>,
    /// A redraw for the skeleton's or the stall's moment is waiting on a timer.
    check_armed: bool,
    /// Animations are on (rustyfiles' setting): the skeleton shimmers.
    animate: bool,
    /// Asks the refresh loop to read now instead of at its next turn.
    retry: UnboundedSender<()>,
    groups: Arc<Mutex<GroupCache>>,
    /// The names in the last list, for forgetting the groups of services that are gone.
    alive_names: Vec<String>,
    _subs: Vec<Subscription>,
}

impl EventEmitter<crate::search::Requested> for ServicesView {}

impl ServicesView {
    pub fn new(elevated: bool, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let table = cx.new(|cx| {
            TableState::new(
                ServiceTable {
                    all: Vec::new(),
                    rows: Vec::new(),
                    filter: String::new(),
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
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(text::search_services()));
        let subs = vec![
            cx.subscribe_in(&search, window, |this, input, ev: &InputEvent, _, cx| {
                if matches!(ev, InputEvent::Change) {
                    let filter = input.read(cx).value().trim().to_lowercase();
                    this.update_table(cx, move |d| d.filter = filter);
                }
            }),
            cx.subscribe(&table, |_, table, ev: &TableEvent, cx| match ev {
                TableEvent::SelectRow(ix) => table.update(cx, |t, _| {
                    let name = t.delegate().rows.get(*ix).map(|s| s.name.clone());
                    t.delegate_mut().selected = name;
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

        // the refresh loop: reads the list on a thread of its own every few seconds while the tab is shown
        let (retry, mut retry_rx) = unbounded::<()>();
        cx.spawn(async move |this, cx| {
            loop {
                let job = match this.update(cx, |this, _| this.shown.then(|| this.groups.clone())) {
                    Ok(job) => job,
                    Err(_) => break, // the view is gone
                };
                if let Some(groups) = job {
                    let read = Box::pin(crate::blocking::run("hypertask-services", move || {
                        let g = groups.lock().unwrap_or_else(|e| e.into_inner());
                        crate::win::services::list(&g)
                    }));
                    let answer = match select(read, cx.background_executor().timer(READ_TIMEOUT)).await {
                        Either::Left((answer, _)) => answer,
                        Either::Right((_, read)) => {
                            // no answer yet: the page says so, and this loop keeps waiting for the one read, so a
                            // hung call is never joined by a second one; it recovers by itself when it answers
                            let slow = this.update(cx, |this, cx| this.fail(text::services_slow().into(), cx));
                            if slow.is_err() {
                                break;
                            }
                            read.await
                        }
                    };
                    // the groups of services not seen before are read after the rows are shown, off the window's thread
                    let mut to_resolve = Vec::new();
                    let alive = this.update(cx, |this, cx| match answer {
                        Some(Ok(list)) => {
                            this.loaded = true;
                            this.error = None;
                            let groups = this.groups.lock().unwrap_or_else(|e| e.into_inner());
                            to_resolve = groups.missing(&list);
                            drop(groups);
                            let names: Vec<String> = list.iter().map(|s| s.name.clone()).collect();
                            this.alive_names = names;
                            this.update_table(cx, move |d| d.all = list);
                        }
                        Some(Err(e)) => {
                            log::warn!("reading the services failed: {e}");
                            this.fail(text::services_unreadable(&e.to_string()), cx);
                        }
                        None => this.fail(text::services_unreadable(text::not_answered_yet()), cx),
                    });
                    if alive.is_err() {
                        break;
                    }
                    if !to_resolve.is_empty() {
                        let Ok((groups, alive_names)) = this.update(cx, |this, _| (this.groups.clone(), this.alive_names.clone())) else {
                            break;
                        };
                        let filled = crate::blocking::run("hypertask-service-groups", move || {
                            let mut g = groups.lock().unwrap_or_else(|e| e.into_inner());
                            crate::win::services::resolve_groups(&mut g, &to_resolve, &alive_names);
                            g.known()
                        })
                        .await;
                        if let Some(known) = filled
                            && this
                                .update(cx, |this, cx| {
                                    this.update_table(cx, move |d| {
                                        for s in &mut d.all {
                                            if let Some(Some(c)) = known.get(&s.name) {
                                                s.group = c.group.clone();
                                                s.start = Some(c.start);
                                            }
                                        }
                                    })
                                })
                                .is_err()
                        {
                            break;
                        }
                    }
                }
                // the next turn comes after a pause, or at once when the page's retry button asks
                let pause = cx.background_executor().timer(REFRESH).fuse();
                let asked = retry_rx.next().fuse();
                futures::pin_mut!(pause, asked);
                futures::select! {
                    _ = pause => {}
                    asked = asked => {
                        if asked.is_none() {
                            break; // the view, which holds the sender, is gone
                        }
                    }
                }
            }
        })
        .detach();

        Self {
            table,
            search,
            focus: cx.focus_handle(),
            elevated,
            shown: false,
            loaded: false,
            error: None,
            waiting_since: None,
            check_armed: false,
            animate: true,
            retry,
            groups: Arc::new(Mutex::new(GroupCache::default())),
            alive_names: Vec::new(),
            _subs: subs,
        }
    }

    /// The services read last, for the command palette: none until the tab has been open once, as the list is read
    /// only while it is shown.
    pub fn palette_list(&self, cx: &App) -> Vec<crate::palette::search::ServiceInfo> {
        self.table.read(cx).delegate().palette_list()
    }

    /// The command palette chose a service: it is selected in the list, with the search cleared. False when it is
    /// no longer there.
    pub fn reveal(&mut self, name: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let found = self.table.update(cx, |t, cx| {
            let Some(ix) = t.delegate_mut().reveal(name) else { return false };
            sync_selection(t, cx);
            t.scroll_to_row(ix, cx);
            cx.notify();
            true
        });
        if found {
            self.search.update(cx, |s, cx| s.set_value("", window, cx));
            cx.notify();
        }
        self.focus_table(window, cx);
        found
    }

    /// The tab was opened or left.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown && !self.loaded && self.waiting_since.is_none() {
            self.waiting_since = Some(Instant::now());
        }
        // read now: the loop sleeps between reads, and opening the tab used to wait out the rest of that pause
        // (up to three seconds) before the first rows came
        if shown {
            let _ = self.retry.unbounded_send(());
        }
        cx.notify();
    }

    /// Rustyfiles' Animations setting: without it the skeleton is still.
    pub fn set_motion(&mut self, on: bool) {
        self.animate = on;
    }

    /// The read failed or is slow: the page says why. Nothing else changes, so the list from before stays.
    fn fail(&mut self, why: String, cx: &mut Context<Self>) {
        if self.error.as_deref() != Some(why.as_str()) {
            self.error = Some(why);
            cx.notify();
        }
    }

    /// The retry button: read the list now.
    fn try_again(&mut self, cx: &mut Context<Self>) {
        let _ = self.retry.unbounded_send(());
        cx.notify();
    }

    /// The search box emptied, for the "no match" page's button.
    fn clear_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.set_value("", window, cx));
        // setting the text from the code sends no change event, so the table is told here
        self.update_table(cx, |d| d.filter.clear());
        self.focus_search(window, cx);
    }

    pub fn set_look(&mut self, look: &Look, cx: &mut Context<Self>) {
        let palette = look.palette;
        self.table.update(cx, |t, cx| {
            t.delegate_mut().palette = palette;
            cx.notify();
        });
    }

    fn update_table(&mut self, cx: &mut Context<Self>, change: impl FnOnce(&mut ServiceTable)) {
        self.table.update(cx, |t, cx| {
            change(t.delegate_mut());
            t.delegate_mut().rebuild();
            sync_selection(t, cx);
            cx.notify();
        });
        cx.notify();
    }

    fn selected(&self, cx: &App) -> Option<Service> {
        self.table.read(cx).delegate().selected_service().cloned()
    }

    pub(crate) fn run(&mut self, action: Action, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.selected(cx) else { return };
        if !action.allowed(s.state, s.start) {
            return;
        }
        let (name, display) = (s.name.clone(), s.display.clone());
        let elevated = self.elevated;
        let job = crate::blocking::run("hypertask-service", move || crate::win::services::control(&name, action));
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = job.await else { return };
            let _ = this.update_in(cx, |this, window, cx| {
                if let Err(e) = result {
                    let mut msg = text::service_failed(&display, &e.to_string());
                    if e == ServiceError::AccessDenied && !elevated {
                        msg += " ";
                        msg += text::restart_as_admin_hint();
                    }
                    window.push_notification(Notification::error(msg), cx);
                }
                // the new state shows at the next refresh, within a few seconds
                cx.notify();
                let _ = this;
            });
        })
        .detach();
    }

    /// Changes the selected service's start type, off the window's thread. Most services need administrator rights:
    /// the error says so, as for Start and Stop.
    fn set_start(&mut self, start: StartType, window: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.selected(cx) else { return };
        let (name, display) = (s.name.clone(), s.display.clone());
        let elevated = self.elevated;
        let groups = self.groups.clone();
        let job = crate::blocking::run("hypertask-service-config", {
            let name = name.clone();
            move || crate::win::services::set_start_type(&name, start)
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = job.await else { return };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(()) => {
                    groups.lock().unwrap_or_else(|e| e.into_inner()).set_start(&name, start);
                    this.update_table(cx, move |d| {
                        if let Some(row) = d.all.iter_mut().find(|r| r.name == name) {
                            row.start = Some(start);
                        }
                    });
                }
                Err(e) => {
                    let mut msg = text::service_failed(&display, &e.to_string());
                    if e == ServiceError::AccessDenied && !elevated {
                        msg += " ";
                        msg += text::restart_as_admin_hint();
                    }
                    window.push_notification(Notification::error(msg), cx);
                }
            });
        })
        .detach();
    }

    fn start_automatic(&mut self, _: &StartAutomatic, window: &mut Window, cx: &mut Context<Self>) {
        self.set_start(StartType::Automatic, window, cx);
    }

    fn start_manual(&mut self, _: &StartManual, window: &mut Window, cx: &mut Context<Self>) {
        self.set_start(StartType::Manual, window, cx);
    }

    fn start_disabled(&mut self, _: &StartDisabled, window: &mut Window, cx: &mut Context<Self>) {
        self.set_start(StartType::Disabled, window, cx);
    }

    fn start(&mut self, _: &StartService, window: &mut Window, cx: &mut Context<Self>) {
        self.run(Action::Start, window, cx);
    }

    fn stop(&mut self, _: &StopService, window: &mut Window, cx: &mut Context<Self>) {
        self.run(Action::Stop, window, cx);
    }

    fn restart(&mut self, _: &RestartService, window: &mut Window, cx: &mut Context<Self>) {
        self.run(Action::Restart, window, cx);
    }

    /// The keyboard goes to the table, so the arrows and Esc act on it.
    pub fn focus_table(&self, window: &mut Window, cx: &mut Context<Self>) {
        let handle = self.table.focus_handle(cx);
        window.focus(&handle, cx);
    }

    /// Ctrl+F and "/": the search box takes the keyboard.
    pub fn focus_search(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |s, cx| s.focus(window, cx));
    }

    /// Escape: one layer off, the innermost first (the search text, the search box's hold on the keyboard, the
    /// selection).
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
                // setting the text from the code sends no change event, so the table is told here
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

    fn open_services(&mut self, _: &OpenServices, _: &mut Window, _: &mut Context<Self>) {
        drop(crate::blocking::run("hypertask-services-msc", crate::win::shell::open_services_console));
    }

    fn search_online(&mut self, _: &SearchService, _: &mut Window, cx: &mut Context<Self>) {
        let Some(s) = self.selected(cx) else { return };
        let query = format!("{} {}", s.name, s.display);
        cx.emit(crate::search::Requested(query));
    }
}

impl Render for ServicesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected(cx);
        let can = |action: Action| selected.as_ref().is_some_and(|s| action.allowed(s.state, s.start));
        // what the list area says: the rows, a skeleton while the first read is on its way, or why there are none
        let waited = self.waiting_since.map_or(Duration::ZERO, |t| t.elapsed());
        let (rows, query) = {
            let d = self.table.read(cx).delegate();
            (d.rows.len(), d.filter.clone())
        };
        let shape = empty::layout(&Facts { loaded: self.loaded, waited, error: self.error.as_deref(), rows, query: &query });
        if !self.loaded && !self.check_armed && let Some(wait) = empty::next_change(waited) {
            // one redraw when the skeleton is due, and one when the wait becomes a stall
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
            Body::Skeleton => crate::skeleton::rows(&p, 14, crate::skeleton::phase_now(self.animate)),
            Body::Failed(why) => empty::empty_state(&p, "icons/server-off.svg", why, Some((text::try_again().into(), retry()))),
            Body::Stalled => empty::empty_state(&p, "icons/hourglass.svg", text::not_answered_yet().into(), Some((text::try_again().into(), retry()))),
            Body::NoMatch(q) => {
                let this = cx.entity().downgrade();
                empty::empty_state(
                    &p,
                    "icons/search-x.svg",
                    text::no_services_match(&q),
                    Some((
                        text::clear_search().into(),
                        Box::new(move |_, window, cx| {
                            let _ = this.update(cx, |this, cx| this.clear_search(window, cx));
                        }),
                    )),
                )
            }
            Body::Empty => empty::empty_state(&p, "icons/server-off.svg", text::no_services().into(), None),
        };
        v_flex()
            .id("services")
            .key_context(CONTEXT)
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::start))
            .on_action(cx.listener(Self::stop))
            .on_action(cx.listener(Self::restart))
            .on_action(cx.listener(Self::start_automatic))
            .on_action(cx.listener(Self::start_manual))
            .on_action(cx.listener(Self::start_disabled))
            .on_action(cx.listener(Self::open_services))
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
                    .child(div().flex_1())
                    .child(
                        Button::new("services-console")
                            .label(text::open_services())
                            .small()
                            .ghost()
                            .on_click(cx.listener(|this, _, w, cx| this.open_services(&OpenServices, w, cx))),
                    )
                    .child(
                        Button::new("service-restart")
                            .label(text::service_restart())
                            .small()
                            .outline()
                            .disabled(!can(Action::Restart))
                            .on_click(cx.listener(|this, _, w, cx| this.restart(&RestartService, w, cx))),
                    )
                    .child(
                        Button::new("service-stop")
                            .label(text::service_stop())
                            .small()
                            .outline()
                            .disabled(!can(Action::Stop))
                            .on_click(cx.listener(|this, _, w, cx| this.stop(&StopService, w, cx))),
                    )
                    .child(
                        Button::new("service-start")
                            .label(text::service_start())
                            .small()
                            .primary()
                            .disabled(!can(Action::Start))
                            .on_click(cx.listener(|this, _, w, cx| this.start(&StartService, w, cx))),
                    ),
            )
            .child(div().flex_1().min_h_0().child(list))
    }
}

#[cfg(test)]
mod tests {
    // not `super::*`: gpui's glob brings its own `test` macro, which shadows the built-in one
    use super::{Key, Palette, Service, ServiceTable, State};

    fn svc(name: &str, display: &str, state: State) -> Service {
        Service { name: name.into(), display: display.into(), pid: None, state, group: None, start: None }
    }

    fn table() -> ServiceTable {
        ServiceTable {
            all: vec![
                svc("wuauserv", "Windows Update", State::Stopped),
                svc("EventLog", "Windows Event Log", State::Running),
                svc("Spooler", "Print Spooler", State::Running),
            ],
            rows: Vec::new(),
            filter: String::new(),
            sort: (Key::Name, false),
            selected: None,
            palette: Palette::dark(None),
        }
    }

    #[test]
    fn a_disabled_service_cannot_be_restarted_or_started() {
        use crate::palette::search::{Index, Run, ServiceAction};
        use crate::win::services::StartType;

        let mut t = table();
        let actions = |t: &ServiceTable| {
            let index = Index::build(&[], None, &t.palette_list());
            index.search("spooler")[0].actions().into_iter().map(|(r, _)| r).collect::<Vec<_>>()
        };
        let action = |a| Run::Service("Spooler".into(), a);
        assert!(!actions(&t).contains(&action(ServiceAction::Restart)));
        t.all[2].start = Some(StartType::Automatic);
        assert!(actions(&t).contains(&action(ServiceAction::Restart)));
        t.all[2].start = Some(StartType::Disabled);
        let running = actions(&t);
        assert!(running.contains(&action(ServiceAction::Stop)));
        assert!(!running.contains(&action(ServiceAction::Restart)));
        t.all[2].state = State::Stopped;
        assert!(!actions(&t).contains(&action(ServiceAction::Start)));
        t.all[2].start = Some(StartType::Manual);
        assert!(actions(&t).contains(&action(ServiceAction::Start)));
    }

    #[test]
    fn sorted_by_name_and_searched_by_display_name() {
        let mut t = table();
        t.rebuild();
        let names: Vec<&str> = t.rows.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["EventLog", "Spooler", "wuauserv"]);
        t.filter = "print".into();
        t.rebuild();
        assert_eq!(t.rows.len(), 1);
    }

    #[test]
    fn a_stale_palette_result_keeps_the_service_search_and_selection() {
        let mut t = table();
        t.filter = "print".into();
        t.selected = Some("Spooler".into());
        t.rebuild();
        assert_eq!(t.reveal("Removed"), None);
        assert_eq!(t.filter, "print");
        assert_eq!(t.selected_service().unwrap().name, "Spooler");
        assert_eq!(t.rows.len(), 1);

        assert_eq!(t.reveal("EventLog"), Some(0));
        assert!(t.filter.is_empty());
        assert_eq!(t.selected_service().unwrap().name, "EventLog");
        assert_eq!(t.rows.len(), 3);
    }

    #[test]
    fn sorted_by_state_running_first() {
        let mut t = table();
        t.sort = (Key::State, false);
        t.rebuild();
        assert_eq!(t.rows.last().map(|s| s.name.as_str()), Some("wuauserv"));
    }
}
