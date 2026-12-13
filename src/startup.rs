//! The Startup apps tab: lists Windows sign-in startup entries via `rf-startup` and lets the user enable or disable
//! supported entries via per-user `HKCU\...\StartupApproved` overrides.

use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::Arc;

use futures::StreamExt as _;
use gpui_kit::component::button::{Button, ButtonVariants as _};
use gpui_kit::component::input::{Input, InputEvent, InputState};
use gpui_kit::component::menu::PopupMenu;
use gpui_kit::component::notification::Notification;
use gpui_kit::component::table::{Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState};
use gpui_kit::component::{ActiveTheme as _, Disableable as _, Icon, IconName, Sizable as _, WindowExt as _, h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rf_startup::{Approval, Presence, Source, StartupEntry};

use crate::icons::IconCache;
use crate::look::Look;
use crate::look::palette::Palette;
use crate::text;

crate::actions!(startup, [ToggleApproval, OpenLocation, SearchOnline, Properties, RefreshStartup]);

pub const CONTEXT: &str = "Startup";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Name,
    Status,
    Source,
    Command,
}

/// A column: its key, its title, its width and what it sorts by.
type ColumnDef = (&'static str, fn() -> &'static str, f32, Key);

const COLUMNS: [ColumnDef; 4] = [
    ("name", text::col_name, 240.0, Key::Name),
    ("status", text::col_status, 110.0, Key::Status),
    ("source", text::col_source, 190.0, Key::Source),
    ("command", text::col_command, 440.0, Key::Command),
];

#[derive(Clone, Debug, PartialEq, Eq)]
struct EntryKey {
    source: Source,
    name: String,
}

impl EntryKey {
    fn of(entry: &StartupEntry) -> Self {
        Self {
            source: entry.source,
            name: entry.name.clone(),
        }
    }
}

struct StartupRow {
    entry: StartupEntry,
    file: Option<Arc<PathBuf>>,
}

pub struct StartupTable {
    all: Vec<StartupEntry>,
    rows: Vec<StartupRow>,
    filter: String,
    sort: (Key, bool),
    /// The selected entry by identity, so it stays selected when the list refreshes.
    selected: Option<EntryKey>,
    icons: Option<IconCache>,
    palette: Palette,
}

/// Resolves an entry's file path strictly from `StartupEntry` fields without touching the filesystem on the UI thread.
fn entry_file_path(entry: &StartupEntry) -> Option<PathBuf> {
    (!entry.program.is_empty() && entry.presence == Presence::Found)
        .then(|| PathBuf::from(&entry.program))
        .or_else(|| entry.file_path.as_ref().map(PathBuf::from))
}

fn status_rank(entry: &StartupEntry) -> u8 {
    if entry.enabled() {
        0
    } else if entry.disabled() {
        1
    } else {
        2
    }
}

fn status_text(entry: &StartupEntry) -> &'static str {
    if entry.enabled() {
        text::enabled()
    } else if entry.disabled() {
        text::disabled()
    } else {
        text::startup_unknown()
    }
}

fn matches_filter(entry: &StartupEntry, filter: &str) -> bool {
    filter.is_empty()
        || entry.name.to_lowercase().contains(filter)
        || entry.command.to_lowercase().contains(filter)
        || entry.expanded.to_lowercase().contains(filter)
        || entry.source.label().to_lowercase().contains(filter)
}

fn compare_entries(a: &StartupEntry, b: &StartupEntry, key: Key, desc: bool) -> Ordering {
    let by_name = || {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.name.cmp(&b.name))
    };
    let primary = match key {
        Key::Name => by_name(),
        Key::Status => status_rank(a).cmp(&status_rank(b)),
        Key::Source => a
            .source
            .label()
            .to_lowercase()
            .cmp(&b.source.label().to_lowercase()),
        Key::Command => a
            .command
            .to_lowercase()
            .cmp(&b.command.to_lowercase())
            .then_with(|| a.command.cmp(&b.command)),
    };
    let primary = if desc { primary.reverse() } else { primary };
    primary
        .then_with(by_name)
        .then_with(|| a.source.cmp(&b.source))
        .then_with(|| a.ordinal.cmp(&b.ordinal))
}

impl StartupTable {
    fn rebuild(&mut self) {
        let filter = &self.filter;
        let mut filtered: Vec<StartupEntry> = self
            .all
            .iter()
            .filter(|e| matches_filter(e, filter))
            .cloned()
            .collect();
        let (key, desc) = self.sort;
        filtered.sort_by(|a, b| compare_entries(a, b, key, desc));
        self.rows = filtered
            .into_iter()
            .map(|entry| {
                let file = entry_file_path(&entry).map(Arc::new);
                StartupRow { entry, file }
            })
            .collect();
    }

    pub fn apply_approval(&mut self, source: Source, name: &str, approval: Approval) -> bool {
        let mut changed = false;
        for entry in &mut self.all {
            if entry.source == source && entry.name == name && entry.approval != approval {
                entry.approval = approval;
                changed = true;
            }
        }
        if changed {
            self.rebuild();
        }
        changed
    }

    fn selected_row(&self) -> Option<&StartupRow> {
        let key = self.selected.as_ref()?;
        self.rows.iter().find(|r| EntryKey::of(&r.entry) == *key)
    }
}

/// Points the table's selection at the selected entry's new position without scrolling.
fn sync_selection(table: &mut TableState<StartupTable>, cx: &mut Context<TableState<StartupTable>>) {
    let d = table.delegate();
    let want = d
        .selected
        .as_ref()
        .and_then(|k| d.rows.iter().position(|r| EntryKey::of(&r.entry) == *k));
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

    fn render_td(&mut self, row_ix: usize, col_ix: usize, _: &mut Window, cx: &mut Context<TableState<Self>>) -> impl IntoElement {
        let Some(row) = self.rows.get(row_ix) else {
            return div().into_any_element();
        };
        let p = &self.palette;
        if col_ix == 0 {
            let icon = self
                .icons
                .as_mut()
                .and_then(|cache| cache.get(row.file.as_ref().unwrap_or(&*crate::icons::GENERIC_EXE)));
            let picture = match icon {
                Some(image) => img(image).size_4().flex_none().into_any_element(),
                None => div()
                    .size_4()
                    .flex_none()
                    .rounded_sm()
                    .bg(cx.theme().muted)
                    .into_any_element(),
            };
            let selected = self.selected.as_ref() == Some(&EntryKey::of(&row.entry));
            let accent = p.accent;
            let content = h_flex()
                .size_full()
                .ml(px(6.))
                .gap_1p5()
                .overflow_hidden()
                .child(picture)
                .child(div().truncate().text_color(p.text).child(row.entry.name.clone()));
            return div()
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
                .into_any_element();
        }
        let e = &row.entry;
        let (value, color) = match COLUMNS[col_ix].3 {
            Key::Name => unreachable!(),
            Key::Status => (
                status_text(e).to_string(),
                if e.disabled() {
                    p.text_tertiary
                } else if e.approval_unknown() {
                    p.text_secondary
                } else {
                    p.text
                },
            ),
            Key::Source => (e.source.label().to_string(), p.text_secondary),
            Key::Command => (e.command.clone(), p.text_secondary),
        };
        div().truncate().text_color(color).child(value).into_any_element()
    }

    fn context_menu(&mut self, row_ix: usize, menu: PopupMenu, _: &mut Window, _: &mut Context<TableState<Self>>) -> PopupMenu {
        let Some(row) = self.rows.get(row_ix) else {
            return menu;
        };
        let entry = &row.entry;
        let can_toggle = entry.source.user_approval_key().is_some();
        let toggle_label = if entry.enabled() {
            text::startup_disable()
        } else {
            text::startup_enable()
        };
        let no_file = row.file.is_none();
        menu.menu_with_disabled(toggle_label, Box::new(ToggleApproval), !can_toggle)
            .separator()
            .menu_with_disabled(text::open_file_location(), Box::new(OpenLocation), no_file)
            .menu(text::search_online(), Box::new(SearchOnline))
            .menu_with_disabled(text::properties(), Box::new(Properties), no_file)
    }
}

pub struct StartupView {
    table: Entity<TableState<StartupTable>>,
    search: Entity<InputState>,
    focus: FocusHandle,
    shown: bool,
    loaded: bool,
    loading: bool,
    pending_refresh: bool,
    toggling: bool,
    _subs: Vec<Subscription>,
}

impl StartupView {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let (icons, mut icon_rx) = IconCache::new();
        let table = cx.new(|cx| {
            TableState::new(
                StartupTable {
                    all: Vec::new(),
                    rows: Vec::new(),
                    filter: String::new(),
                    sort: (Key::Name, false),
                    selected: None,
                    icons: Some(icons),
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
                    let key = t.delegate().rows.get(*ix).map(|r| EntryKey::of(&r.entry));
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

        cx.spawn(async move |this, cx| {
            while let Some((path, icon)) = icon_rx.next().await {
                let alive = this.update(cx, |this, cx| {
                    this.table.update(cx, |t, cx| {
                        if let Some(cache) = &mut t.delegate_mut().icons {
                            cache.insert(path, icon);
                        }
                        cx.notify();
                    })
                });
                if alive.is_err() {
                    break;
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
            loading: false,
            pending_refresh: false,
            toggling: false,
            _subs: subs,
        }
    }

    /// The tab was opened or left.
    pub fn set_shown(&mut self, shown: bool, cx: &mut Context<Self>) {
        self.shown = shown;
        if shown {
            self.refresh(cx);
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

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.loading {
            self.pending_refresh = true;
            return;
        }
        self.loading = true;
        self.pending_refresh = false;
        cx.notify();
        let read = crate::blocking::run("hypertask-startup", rf_startup::list);
        cx.spawn(async move |this, cx| {
            let result = read.await;
            let _ = this.update(cx, |this, cx| {
                this.loading = false;
                if let Some(list) = result {
                    this.loaded = true;
                    this.update_table(cx, move |d| d.all = list);
                } else {
                    cx.notify();
                }
                if this.pending_refresh && this.shown {
                    this.refresh(cx);
                }
            });
        })
        .detach();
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

    fn selected_entry(&self, cx: &App) -> Option<StartupEntry> {
        self.table.read(cx).delegate().selected_row().map(|r| r.entry.clone())
    }

    fn selected_file(&self, cx: &App) -> Option<PathBuf> {
        self.table
            .read(cx)
            .delegate()
            .selected_row()
            .and_then(|r| r.file.as_ref().map(|p| (**p).clone()))
    }

    fn toggle_approval(&mut self, _: &ToggleApproval, window: &mut Window, cx: &mut Context<Self>) {
        if self.toggling {
            return;
        }
        let Some(entry) = self.selected_entry(cx) else {
            return;
        };
        if entry.source.user_approval_key().is_none() {
            return;
        }
        let want_enabled = !entry.enabled();
        let source = entry.source;
        let name = entry.name.clone();
        let display = entry.name.clone();
        self.toggling = true;
        cx.notify();
        let job = crate::blocking::run("hypertask-startup-toggle", move || {
            rf_startup::set_approval(source, &name, want_enabled)
        });
        cx.spawn_in(window, async move |this, cx| {
            let Some(result) = job.await else {
                let _ = this.update(cx, |this, cx| {
                    this.toggling = false;
                    cx.notify();
                });
                return;
            };
            let _ = this.update_in(cx, |this, window, cx| {
                this.toggling = false;
                match result {
                    Ok(new_approval) => {
                        this.update_table(cx, |t| {
                            t.apply_approval(source, &display, new_approval);
                        });
                        this.refresh(cx);
                    }
                    Err(e) => {
                        window.push_notification(Notification::error(text::startup_failed(&display, &e)), cx);
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn refresh_action(&mut self, _: &RefreshStartup, _: &mut Window, cx: &mut Context<Self>) {
        self.refresh(cx);
    }

    fn open_location(&mut self, _: &OpenLocation, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_file(cx) else {
            return;
        };
        let job = crate::blocking::run("hypertask-reveal", move || crate::win::shell::reveal(&path));
        cx.spawn_in(window, async move |_, cx| {
            if let Some(Err(e)) = job.await {
                let _ = cx.update(|window, cx| {
                    window.push_notification(Notification::error(text::explorer_failed(&e.to_string())), cx)
                });
            }
        })
        .detach();
    }

    fn search_online(&mut self, _: &SearchOnline, _: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.selected_entry(cx) else {
            return;
        };
        let file = entry_file_path(&entry)
            .and_then(|p| p.file_name().map(|f| f.to_string_lossy().into_owned()));
        let query = match file {
            Some(f) if f != entry.name => format!("{f} {}", entry.name),
            Some(f) => f,
            None => entry.name,
        };
        drop(crate::blocking::run("hypertask-search", move || crate::win::shell::search_online(&query)));
    }

    fn properties(&mut self, _: &Properties, _: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.selected_file(cx) else {
            return;
        };
        drop(crate::blocking::run("hypertask-properties", move || crate::win::shell::properties(&path)));
    }
}

impl Render for StartupView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.selected_entry(cx);
        let has_file = self.selected_file(cx).is_some();
        let can_toggle = selected
            .as_ref()
            .is_some_and(|e| e.source.user_approval_key().is_some())
            && !self.toggling;
        let toggle_label = match &selected {
            Some(e) if !e.enabled() => text::startup_enable(),
            _ => text::startup_disable(),
        };

        v_flex()
            .id("startup")
            .key_context(CONTEXT)
            .size_full()
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::toggle_approval))
            .on_action(cx.listener(Self::open_location))
            .on_action(cx.listener(Self::search_online))
            .on_action(cx.listener(Self::properties))
            .on_action(cx.listener(Self::refresh_action))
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
                        Button::new("startup-refresh")
                            .label(text::startup_refresh())
                            .small()
                            .ghost()
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, w, cx| this.refresh_action(&RefreshStartup, w, cx))),
                    )
                    .child(
                        Button::new("startup-reveal")
                            .label(text::open_location())
                            .small()
                            .ghost()
                            .disabled(!has_file)
                            .on_click(cx.listener(|this, _, w, cx| this.open_location(&OpenLocation, w, cx))),
                    )
                    .child(
                        Button::new("startup-toggle")
                            .label(toggle_label)
                            .small()
                            .primary()
                            .disabled(!can_toggle)
                            .on_click(cx.listener(|this, _, w, cx| this.toggle_approval(&ToggleApproval, w, cx))),
                    ),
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
    use super::{Approval, Key, Palette, PathBuf, Presence, Source, StartupEntry, StartupTable, entry_file_path};
    use rf_startup::{Running, ShortcutState};

    fn entry(name: &str, command: &str, source: Source, approval: Approval) -> StartupEntry {
        StartupEntry {
            source,
            ordinal: 1,
            name: name.into(),
            command: command.into(),
            expanded: command.into(),
            program: String::new(),
            args: String::new(),
            working_dir: String::new(),
            show: None,
            file_path: None,
            runonce: None,
            shortcut: ShortcutState::NotShortcut,
            run_as_admin: false,
            approval,
            presence: Presence::Unknown,
            running: Running::NotChecked,
        }
    }

    fn table(entries: Vec<StartupEntry>) -> StartupTable {
        let mut t = StartupTable {
            all: entries,
            rows: Vec::new(),
            filter: String::new(),
            sort: (Key::Name, false),
            selected: None,
            icons: None,
            palette: Palette::dark(None),
        };
        t.rebuild();
        t
    }

    fn names(t: &StartupTable) -> Vec<&str> {
        t.rows.iter().map(|r| r.entry.name.as_str()).collect()
    }

    #[test]
    fn filters_by_name_command_and_source() {
        let mut t = table(vec![
            entry("OneDrive", r#""C:\Program Files\Microsoft OneDrive\OneDrive.exe" /background"#, Source::RunUser, Approval::Enabled { changed: None }),
            entry("Steam", r#""C:\Program Files (x86)\Steam\steam.exe" -silent"#, Source::RunMachine32, Approval::Disabled { since: Some(1) }),
            entry("NotesSync", r#"C:\Tools\sync.exe"#, Source::StartupFolderUser, Approval::NoRecord),
        ]);
        assert_eq!(t.rows.len(), 3);

        // by name (case-insensitive)
        t.filter = "onedrive".into();
        t.rebuild();
        assert_eq!(names(&t), ["OneDrive"]);

        // by command
        t.filter = "-silent".into();
        t.rebuild();
        assert_eq!(names(&t), ["Steam"]);

        // by source label
        t.filter = "startup folder".into();
        t.rebuild();
        assert_eq!(names(&t), ["NotesSync"]);

        // clearing filter restores all
        t.filter.clear();
        t.rebuild();
        assert_eq!(t.rows.len(), 3);
    }

    #[test]
    fn deterministic_sorting_by_name_status_and_source() {
        let mut a1 = entry("alpha", r"C:\a.exe", Source::StartupFolderUser, Approval::Disabled { since: Some(1) });
        a1.ordinal = 2;
        let mut b1 = entry("Bravo", r"C:\b.exe", Source::RunMachine, Approval::Enabled { changed: None });
        b1.ordinal = 1;
        let mut c1 = entry("charlie", r"C:\c.exe", Source::RunUser, Approval::Unknown);
        c1.ordinal = 1;
        let mut a2 = entry("alpha", r"C:\a2.exe", Source::RunUser, Approval::NoRecord);
        a2.ordinal = 1;

        let mut t = table(vec![a1, b1, c1, a2]);

        // Name ascending: deterministic tie-break by source/ordinal for equal names
        assert_eq!(names(&t), ["alpha", "alpha", "Bravo", "charlie"]);
        assert_eq!(t.rows[0].entry.source, Source::RunUser);
        assert_eq!(t.rows[1].entry.source, Source::StartupFolderUser);

        // Name descending
        t.sort = (Key::Name, true);
        t.rebuild();
        assert_eq!(names(&t), ["charlie", "Bravo", "alpha", "alpha"]);

        // Status ascending: Enabled (0) -> Disabled (1) -> Unknown (2), tie-broken by name
        t.sort = (Key::Status, false);
        t.rebuild();
        let status_order: Vec<(&str, bool, bool)> = t
            .rows
            .iter()
            .map(|r| (r.entry.name.as_str(), r.entry.enabled(), r.entry.disabled()))
            .collect();
        assert_eq!(
            status_order,
            [
                ("alpha", true, false),
                ("Bravo", true, false),
                ("alpha", false, true),
                ("charlie", false, false),
            ]
        );

        // Status descending: Unknown -> Disabled -> Enabled
        t.sort = (Key::Status, true);
        t.rebuild();
        assert_eq!(t.rows[0].entry.name, "charlie");
        assert!(t.rows[1].entry.disabled());

        // Source ascending: "HKCU Run" < "HKLM Run" < "Startup folder (user)"
        t.sort = (Key::Source, false);
        t.rebuild();
        let sources: Vec<(&str, Source)> = t.rows.iter().map(|r| (r.entry.name.as_str(), r.entry.source)).collect();
        assert_eq!(
            sources,
            [
                ("alpha", Source::RunUser),
                ("charlie", Source::RunUser),
                ("Bravo", Source::RunMachine),
                ("alpha", Source::StartupFolderUser),
            ]
        );
    }

    #[test]
    fn resolves_file_path_from_entry_fields_only() {
        let mut e = entry("App", r"C:\App\app.exe", Source::RunUser, Approval::NoRecord);
        e.program = r"C:\App\app.exe".into();
        e.presence = Presence::Found;
        e.file_path = Some(r"C:\Users\u\Startup\App.lnk".into());
        assert_eq!(entry_file_path(&e), Some(PathBuf::from(r"C:\App\app.exe")));

        // When program is missing, falls back to folder shortcut path if any
        e.presence = Presence::Missing;
        assert_eq!(entry_file_path(&e), Some(PathBuf::from(r"C:\Users\u\Startup\App.lnk")));

        // Without folder file_path and non-Found program, returns None
        e.file_path = None;
        assert_eq!(entry_file_path(&e), None);
    }

    #[test]
    fn toggle_eligibility_and_want_enabled_logic() {
        assert!(Source::RunUser.user_approval_key().is_some());
        assert!(Source::RunMachine.user_approval_key().is_some());
        assert!(Source::RunMachine32.user_approval_key().is_some());
        assert!(Source::StartupFolderUser.user_approval_key().is_some());
        assert!(Source::StartupFolderCommon.user_approval_key().is_some());
        assert!(Source::PolicyRunMachine.user_approval_key().is_none());
        assert!(Source::RunOnceUser.user_approval_key().is_none());

        let disabled = entry("a", "a.exe", Source::RunUser, Approval::Disabled { since: Some(1) });
        let unknown = entry("b", "b.exe", Source::RunUser, Approval::Unknown);
        let enabled = entry("c", "c.exe", Source::RunUser, Approval::Enabled { changed: None });
        let norecord = entry("d", "d.exe", Source::RunUser, Approval::NoRecord);

        assert!(!disabled.enabled());
        assert!(!unknown.enabled());
        assert!(enabled.enabled());
        assert!(norecord.enabled());
    }

    #[test]
    fn selection_preserved_when_entry_updates_on_refresh() {
        use super::EntryKey;

        let initial = entry("MyApp", r"C:\v1\app.exe", Source::RunUser, Approval::Disabled { since: Some(1) });
        let mut t = table(vec![
            entry("Other", r"C:\other.exe", Source::RunMachine, Approval::NoRecord),
            initial.clone(),
        ]);
        t.selected = Some(EntryKey::of(&initial));
        assert_eq!(t.selected_row().map(|r| r.entry.name.as_str()), Some("MyApp"));

        // Approval toggles on refresh: selection must remain on MyApp.
        let mut toggled = initial.clone();
        toggled.approval = Approval::Enabled { changed: None };
        t.all = vec![
            entry("Other", r"C:\other.exe", Source::RunMachine, Approval::NoRecord),
            toggled,
        ];
        t.rebuild();
        assert_eq!(t.selected_row().map(|r| r.entry.name.as_str()), Some("MyApp"));

        // Command updates for the same (Source, name) identity: selection must remain on MyApp.
        let mut updated_cmd = entry("MyApp", r"C:\v2\app.exe", Source::RunUser, Approval::Enabled { changed: None });
        updated_cmd.ordinal = 2;
        t.all = vec![
            entry("Other", r"C:\other.exe", Source::RunMachine, Approval::NoRecord),
            updated_cmd,
        ];
        t.rebuild();
        assert_eq!(t.selected_row().map(|r| r.entry.name.as_str()), Some("MyApp"));
    }

    #[test]
    fn apply_approval_updates_matching_row_immediately() {
        use super::EntryKey;

        let target = entry("MyApp", r"C:\user\app.exe", Source::RunUser, Approval::Disabled { since: Some(1) });
        let same_name_other_source = entry("MyApp", r"C:\machine\app.exe", Source::RunMachine, Approval::Disabled { since: Some(2) });
        let other = entry("Other", r"C:\other.exe", Source::RunUser, Approval::NoRecord);

        let mut t = table(vec![target.clone(), same_name_other_source, other]);
        t.selected = Some(EntryKey::of(&target));

        let new_approval = Approval::Enabled { changed: Some(42) };
        assert!(t.apply_approval(Source::RunUser, "MyApp", new_approval));

        let user_row = t.rows.iter().find(|r| r.entry.source == Source::RunUser && r.entry.name == "MyApp").unwrap();
        assert_eq!(user_row.entry.approval, new_approval);
        assert!(user_row.entry.enabled());

        let machine_row = t.rows.iter().find(|r| r.entry.source == Source::RunMachine && r.entry.name == "MyApp").unwrap();
        assert_eq!(machine_row.entry.approval, Approval::Disabled { since: Some(2) });
        assert!(!machine_row.entry.enabled());

        let other_row = t.rows.iter().find(|r| r.entry.name == "Other").unwrap();
        assert_eq!(other_row.entry.approval, Approval::NoRecord);
        assert!(other_row.entry.enabled());

        assert_eq!(
            t.selected_row().map(|r| (r.entry.source, r.entry.name.as_str())),
            Some((Source::RunUser, "MyApp"))
        );
        assert!(!t.apply_approval(Source::RunUser, "MyApp", new_approval));
        assert!(!t.apply_approval(Source::RunUser, "Missing", new_approval));
    }
}
